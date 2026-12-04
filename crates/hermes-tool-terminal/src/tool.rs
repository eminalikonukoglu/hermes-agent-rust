//! `shell` tool sarmalayıcısı — [`NativeBackend`] üzerinde ince bir
//! `hermes_core::Tool` uyarlama katmanı.
//!
//! `run_command`/`shell` tool'unun backend karşılığı: şemadaki `command` string'i
//! platforma uygun spawn biçimine çevrilir (Windows: `cmd /C <command>` — ham
//! argümanla, yeniden tırnaklama olmadan; Unix: `bash -c <command>`), `cwd`
//! backend'in çalışma kökü allowlist'i ile sınırlanır, `timeout_ms` ve
//! `ToolExecContext.deadline`/`cancel` bağlamıyla birleşir.
//!
//! **Risk sınıfı:** shell komutları herhangi bir dosyaya yazabilir, ağa çıkabilir
//! ve süreç başlatabilir → docs/10-adapters.md §5 tablosunda `Critical`.
//! Onay (approval) kararı tool motoruna (§5) aittir; bu modül sınıfı doğru
//! bildirmekle yükümlüdür ve bunu test ile sabitler.
//!
//! Not: bu modül `hermes-core` Tool sözleşmesi (paralel ajan #2, phase1/12-core)
//! main'e merge edildiğinde derlenir; sözleşmenin tam imzaları buradaki
//! kullanımın birebir öncülüdür (ToolDefinition/ToolExecContext/ToolOutput/RiskClass).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use hermes_core::{RiskClass, Tool, ToolDefinition, ToolExecContext, ToolOutput};

use crate::backend::{ExecSpec, TerminalBackend, TerminalError};
use crate::stream::MAX_STREAM_BYTES;

/// `shell` tool'unun varsayılan zaman aşımı (`timeout_ms` verilmemişse).
const DEFAULT_SHELL_TIMEOUT: Duration = Duration::from_secs(30);

/// `timeout_ms` için üst sınır (15 dakika) — yanlışlıkla sınırsız beklemeye karşı.
const MAX_SHELL_TIMEOUT: Duration = Duration::from_secs(900);

/// `timeout_ms` için alt sınır — anlamsız derecede kısa beklemelere karşı.
const MIN_SHELL_TIMEOUT: Duration = Duration::from_millis(100);

/// Komut satırını platforma uygun program + argümanlarına çevirir.
///
/// - Windows: `cmd /C <command>` — tokio `raw_arg` ile yeniden tırnaklama YAPILMAZ
///   (cmd.exe kendi ayrıştırıcısına sahiptir; bkz. `native::is_cmd_program`).
/// - Unix: `bash -c <command>` (macOS'ta /bin/bash, Linux'ta bash mevcuttur; sh'e
///   düşmek Phase 2 config parametresidir).
#[must_use]
pub fn shell_command(command: &str) -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        ("cmd".to_owned(), vec!["/C".to_owned(), command.to_owned()])
    }
    #[cfg(not(windows))]
    {
        ("bash".to_owned(), vec!["-c".to_owned(), command.to_owned()])
    }
}

/// `ToolExecContext.deadline` ile istenen zaman aşımını birleştirir.
///
/// Deadline yoksa istenen değer döner; varsa ikisinin küçüğü alınır. Deadline
/// çoktan dolmuşsa `None` döner (çağrı reddedilir).
fn effective_timeout(
    requested: Duration,
    deadline: Option<std::time::Instant>,
) -> Option<Duration> {
    let Some(deadline) = deadline else {
        return Some(requested);
    };
    deadline
        .checked_duration_since(std::time::Instant::now())
        .map(|remaining| requested.min(remaining))
}

/// `shell` tool'u ([`NativeBackend`]-tabanlı; `run_command` sarmalayıcısı).
///
/// Bileşen grafiği: `ShellTool --NativeBackend--> tokio::process`. Tool katmanı
/// şema doğrulama, risk sınıfı bildirimi ve çıktı normalizasyonu yapar; süreç
/// yönetimi ve güvenlik mekaniği (cwd allowlist, env scrub, bounded output)
/// backend'dedir — sorumluluk bölünmesi docs/10 §5'in istediği katmanlamadır.
pub struct ShellTool {
    backend: Arc<dyn TerminalBackend>,
}

impl ShellTool {
    /// Verilen terminal backend'i üzerinde `shell` tool'u oluşturur.
    #[must_use]
    pub fn new(backend: Arc<dyn TerminalBackend>) -> Self {
        Self { backend }
    }

    /// Tool adı (`"shell"`) — definition ve registry eşleşmesi için sabit.
    pub const NAME: &'static str = "shell";
}

impl Tool for ShellTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: Self::NAME.to_owned(),
            description: "Kabuk komutu çalıştırır ve stdout/stderr/çıkış kodunu döndürür. \
Çalışma dizini workspace köküyle sınırlıdır; uzun süren komutlar zaman aşımıyla sonlandırılır."
                .to_owned(),
            risk_class: RiskClass::Critical,
            read_only: false,
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "Çalıştırılacak kabuk komutu (Windows'ta cmd, diğerlerinde bash)."
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Çalışma dizini; workspace köküne göre göreli veya mutlak. \
            Kök dışına çıkma reddedilir. Verilmezse workspace kökü kullanılır."
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "minimum": 100,
                        "maximum": 900_000,
                        "description": "Zaman aşımı (milisaniye); varsayılan 30_000, üst sınır 900_000."
                    }
                },
                "required": ["command"],
                "additionalProperties": false
            }),
        }
    }

    async fn execute(
        &self,
        ctx: &ToolExecContext,
        args: serde_json::Value,
    ) -> anyhow::Result<ToolOutput> {
        // --- Şema doğrulama (motorun serde_json doğrulamasına ek hızlı yol) ---
        let Some(command) = args.get("command").and_then(serde_json::Value::as_str) else {
            return Ok(ToolOutput::Rejected {
                reason: "'command' zorunludur ve string olmalıdır".to_owned(),
            });
        };
        let cwd = args
            .get("cwd")
            .and_then(serde_json::Value::as_str)
            .map(PathBuf::from);
        let timeout_ms = args.get("timeout_ms").and_then(serde_json::Value::as_u64);
        let requested = timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_SHELL_TIMEOUT)
            .clamp(MIN_SHELL_TIMEOUT, MAX_SHELL_TIMEOUT);
        let Some(timeout) = effective_timeout(requested, ctx.deadline) else {
            return Ok(ToolOutput::Rejected {
                reason: "görev deadline'ı dolmuş; komut çalıştırılmadı".to_owned(),
            });
        };

        let (program, shell_args) = shell_command(command);
        let spec = ExecSpec {
            program,
            args: shell_args,
            cwd,
            env_allow: Vec::new(),
            timeout,
            stdout_limit: MAX_STREAM_BYTES,
            stderr_limit: MAX_STREAM_BYTES,
            cancel: ctx.cancel.clone(),
        };

        match self.backend.exec(spec).await {
            Ok(result) => {
                let value = serde_json::json!({
                    "exit_code": result.exit_code,
                    "stdout": result.stdout,
                    "stderr": result.stderr,
                    "duration_ms": result.duration_ms,
                    "timed_out": result.timed_out,
                });
                let mut text = String::new();
                if !result.stdout.is_empty() {
                    text.push_str(&result.stdout);
                }
                if !result.stderr.is_empty() {
                    if !text.is_empty() {
                        text.push_str("\n--- stderr ---\n");
                    }
                    text.push_str(&result.stderr);
                }
                match result.exit_code {
                    Some(0) => {}
                    Some(code) => text.push_str(&format!("\n[çıkış kodu: {code}]")),
                    None if result.timed_out => {
                        text.push_str(&format!(
                            "\n[zaman aşımı: {} ms sonra süreç sonlandırıldı]",
                            result.duration_ms
                        ));
                    }
                    None => text.push_str("\n[süreç sonlandırıldı (iptal/sinyal)]"),
                }
                let omitted = result.stdout_dropped + result.stderr_dropped;
                if omitted > 0 {
                    tracing::info!(omitted_bytes = omitted, "çıktı sınıra takıldı");
                    Ok(ToolOutput::Truncated {
                        text,
                        omitted_bytes: omitted,
                    })
                } else {
                    Ok(ToolOutput::Inline {
                        text,
                        value: Some(value),
                    })
                }
            }
            Err(err) => {
                let terminal_err = err.downcast_ref::<TerminalError>();
                match terminal_err {
                    // Politika reddi (cwd allowlist vb.) — retry edilemez, modele neden ile döner.
                    Some(policy_err @ TerminalError::Policy { .. }) => Ok(ToolOutput::Rejected {
                        reason: policy_err.to_string(),
                    }),
                    // İptal: çağıranın niyeti — hata olarak yukarı taşınır.
                    Some(TerminalError::Cancelled) => Err(err),
                    _ => Err(err),
                }
            }
        }
    }
}

#[cfg(all(test, feature = "core-tool"))]
mod tests {
    use super::*;

    fn test_backend() -> Arc<dyn TerminalBackend> {
        match crate::native::NativeBackend::new(std::env::temp_dir()) {
            Ok(backend) => Arc::new(backend),
            Err(err) => panic!("backend kurulamadı: {err}"),
        }
    }

    /// §5 risk sınıfı sözleşmesi: shell tool'u Critical bildirir → policy motoru
    /// onay (approval) akışına düşürür. Bu test, Tool Engine policy testlerinin
    /// dayandığı sabiti kilitler.
    #[test]
    fn shell_tool_is_critical_and_not_read_only() {
        let tool = ShellTool::new(test_backend());
        let def = tool.definition();
        assert_eq!(def.name, "shell");
        assert!(matches!(def.risk_class, RiskClass::Critical));
        assert!(!def.read_only);
    }

    /// Şema: `command` zorunlu alan olarak bildirilir.
    #[test]
    fn shell_schema_requires_command() {
        let tool = ShellTool::new(test_backend());
        let schema = tool.definition().input_schema;
        let required = schema
            .get("required")
            .and_then(serde_json::Value::as_array)
            .map(Vec::clone);
        match required {
            Some(items) => assert!(
                items.iter().any(|v| v == "command"),
                "required listesinde command olmalı"
            ),
            None => panic!("şemada required listesi yok"),
        }
    }
}
