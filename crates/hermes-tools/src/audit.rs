//! Audit olay şeması ve sink'ler (docs/05 §8.6'nın Phase 1 alt kümesi).
//!
//! Olaylar JSONL olarak append-only yazılır ve `tracing` ile log'lanır.
//! Girdi özeti **her zaman** redaction katmanından geçer; ham girdi asla
//! audit kaydına girmez. Kalıcı/immutability garantisi ve merkezi depo
//! `hermes-observability` crate'ine aittir.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde::Serialize;
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

use crate::executor::{ExecOutcome, summarize};
use crate::policy::Decision;

/// Tek bir tool çalıştırma denetim kaydı.
#[derive(Debug, Clone, Serialize)]
pub struct AuditEvent {
    /// Olay zamanı: Unix epoch milisaniye.
    pub timestamp_ms: u64,
    /// Kiracı kimliği.
    pub tenant: String,
    /// Tool adı.
    pub tool_name: String,
    /// `"allow" | "require_approval" | "deny"`.
    pub decision: String,
    /// Çağrı ret olmadan tamamladı mı?
    pub ok: bool,
    /// Uçtan uca süre (milisaniye).
    pub duration_ms: u64,
    /// Maskelenmiş girdi özeti (ham girdi yazılmaz).
    pub redacted_input_summary: String,
}

impl AuditEvent {
    /// Şimdiki zamanı epoch milisaniye olarak döndürür.
    pub fn now_ms() -> u64 {
        let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH);
        u64::try_from(since_epoch.map_or(0, |d| d.as_millis())).unwrap_or(0)
    }

    /// `ExecOutcome`'dan audit olayı üretir.
    pub fn from_outcome(outcome: &ExecOutcome, tenant: &str) -> Self {
        let decision = match &outcome.decision {
            Decision::Allow => "allow",
            Decision::RequireApproval => "require_approval",
            Decision::Deny { .. } => "deny",
        };
        let ok = outcome.output.is_success();
        Self {
            timestamp_ms: Self::now_ms(),
            tenant: tenant.to_owned(),
            tool_name: outcome.tool.clone(),
            decision: decision.to_owned(),
            ok,
            duration_ms: u64::try_from(outcome.duration.as_millis()).unwrap_or(u64::MAX),
            redacted_input_summary: summarize(&outcome.input),
        }
    }
}

/// Audit kayıt noktası sözleşmesi.
#[async_trait]
pub trait AuditSink: Send + Sync {
    /// Olayı kaydeder; hata akışı bozmamalıdır (fail-open, yüksek sesle log).
    async fn record(&self, event: AuditEvent);
}

/// Append-only JSONL audit sink (yerel kullanım ve testler için).
pub struct JsonlAuditSink {
    path: PathBuf,
    file: Mutex<Option<fs::File>>,
}

impl JsonlAuditSink {
    /// Verilen yola append modunda yazacak sink (dosya ilk yazıda açılır).
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            file: Mutex::new(None),
        }
    }
}

#[async_trait]
impl AuditSink for JsonlAuditSink {
    async fn record(&self, event: AuditEvent) {
        let line = match serde_json::to_string(&event) {
            Ok(line) => line,
            Err(err) => {
                tracing::warn!(error = %err, "audit olayı serileştirilemedi");
                return;
            }
        };

        let mut guard = self.file.lock().await;
        if guard.is_none() {
            let opened = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .await;
            match opened {
                Ok(file) => *guard = Some(file),
                Err(err) => {
                    tracing::warn!(error = %err, path = %self.path.display(), "audit dosyası açılamadı");
                    return;
                }
            }
        }
        let Some(file) = guard.as_mut() else { return };

        let mut wrote = file.write_all(line.as_bytes()).await.is_ok();
        if wrote {
            wrote = file.write_all(b"\n").await.is_ok();
        }
        if wrote {
            if let Err(err) = file.flush().await {
                tracing::warn!(error = %err, "audit flush başarısız");
            }
        } else {
            tracing::warn!(path = %self.path.display(), "audit yazımı başarısız");
        }

        tracing::info!(
            target: "audit",
            tool = %event.tool_name,
            decision = %event.decision,
            ok = event.ok,
            "tool audit kaydı"
        );
    }
}

/// Bellekte olay biriktiren sink (test ve inceleme için).
#[derive(Debug, Default)]
pub struct MemoryAuditSink {
    events: Mutex<Vec<AuditEvent>>,
}

impl MemoryAuditSink {
    /// Boş sink.
    pub fn new() -> Self {
        Self::default()
    }

    /// Toplanan olayların kopyası.
    pub async fn events(&self) -> Vec<AuditEvent> {
        self.events.lock().await.clone()
    }
}

#[async_trait]
impl AuditSink for MemoryAuditSink {
    async fn record(&self, event: AuditEvent) {
        self.events.lock().await.push(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redaction;
    use crate::test_support::must;
    use hermes_core::ToolOutput;
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn from_outcome_maps_fields_and_redacts_input() {
        let outcome = ExecOutcome {
            tool: "leaky".to_owned(),
            input: json!({"key": "sk-proj-abcdefghij1234567890"}),
            decision: Decision::Allow,
            output: ToolOutput::ok_text("tamam"),
            text: "tamam".to_owned(),
            truncated: false,
            omitted_bytes: 0,
            duration: Duration::from_millis(42),
        };
        let event = AuditEvent::from_outcome(&outcome, "t1");
        assert_eq!(event.tool_name, "leaky");
        assert_eq!(event.tenant, "t1");
        assert_eq!(event.decision, "allow");
        assert!(event.ok);
        assert_eq!(event.duration_ms, 42);
        assert!(event.redacted_input_summary.contains(redaction::MASK));
        assert!(
            !event
                .redacted_input_summary
                .contains("abcdefghij1234567890")
        );
        assert!(event.timestamp_ms > 0);
    }

    #[test]
    fn denied_output_marks_not_ok() {
        let outcome = ExecOutcome {
            tool: "x".to_owned(),
            input: json!({}),
            decision: Decision::Deny {
                reason: "y".to_owned(),
            },
            output: ToolOutput::Denied("y".to_owned()),
            text: "y".to_owned(),
            truncated: false,
            omitted_bytes: 0,
            duration: Duration::from_millis(1),
        };
        let event = AuditEvent::from_outcome(&outcome, "t1");
        assert_eq!(event.decision, "deny");
        assert!(!event.ok);
    }

    #[tokio::test]
    async fn memory_sink_collects_events() {
        let sink = MemoryAuditSink::new();
        let outcome = ExecOutcome {
            tool: "a".to_owned(),
            input: json!({}),
            decision: Decision::Allow,
            output: ToolOutput::ok_text("ok"),
            text: "ok".to_owned(),
            truncated: false,
            omitted_bytes: 0,
            duration: Duration::from_millis(2),
        };
        sink.record(AuditEvent::from_outcome(&outcome, "t")).await;
        sink.record(AuditEvent::from_outcome(&outcome, "t")).await;
        assert_eq!(sink.events().await.len(), 2);
    }

    #[tokio::test]
    async fn jsonl_sink_writes_parseable_lines() {
        let dir = crate::test_support::TempDir::new();
        let path = dir.path().join("audit.jsonl");
        let sink = JsonlAuditSink::new(&path);

        let outcome = ExecOutcome {
            tool: "write_file".to_owned(),
            input: json!({"path": "x.txt"}),
            decision: Decision::Allow,
            output: ToolOutput::ok_text("yazıldı"),
            text: "yazıldı".to_owned(),
            truncated: false,
            omitted_bytes: 0,
            duration: Duration::from_millis(5),
        };
        sink.record(AuditEvent::from_outcome(&outcome, "t1")).await;
        sink.record(AuditEvent::from_outcome(&outcome, "t1")).await;

        let content = must(fs::read_to_string(&path).await);
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2, "her olay tek satır olmalı: {content}");
        for line in lines {
            let parsed: serde_json::Value = must(serde_json::from_str(line));
            assert!(parsed.get("tool_name").is_some());
            assert!(parsed.get("timestamp_ms").is_some());
            assert!(parsed.get("decision").is_some());
            assert!(parsed.get("redacted_input_summary").is_some());
        }
    }
}
