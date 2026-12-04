//! `shell` tool sarmalayıcısı — [`NativeBackend`] üzerinde ince bir
//! `hermes_core::Tool` uyarlama katmanı.
//!
//! Şemadaki `command` string'i platforma uygun spawn biçimine çevrilir
//! (Windows: `cmd /C <command>` — ham argümanla, yeniden tırnaklama olmadan;
//! Unix: `bash -c <command>`), `cwd` backend'in çalışma kökü allowlist'i ile
//! sınırlanır, `timeout_ms` ile `ToolExecContext.deadline` birleştirilir ve
//! iptal için `ToolExecContext.cancellation` backend'e taşınır.
//!
//! **Risk sınıfı:** docs/05-tool-engine.md §risk tablosunda `terminal` statik
//! sınıfı **High**'tır (High/Critical çağrılar plan anında onay/gate akışına
//! düşer); sudo/pipe-to-shell/remote-vcs gibi tehlikeli desenler policy motoru
//! tarafından dinamik olarak Critical'a yükseltilir. Statik tanım burada High
//! bildirilir; dinamik yükseltme bu katmanın işi değildir.
//!
//! Not: bu modül `hermes-core` Tool sözleşmesi (ajan #12, phase1/12-core —
//! `definition()/call()` API'si) main'e merge edildiğinde derlenir; Cargo.toml
//! `[features].core-tool` bayrağı o ana dek kapalı tutulur.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use hermes_core::{
    CoreError, RiskClass, Tool, ToolCall, ToolCategory, ToolDefinition, ToolExecContext, ToolOutput,
};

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
/// - Windows: `cmd /C <command>` — `raw_arg` ile yeniden tırnaklama YAPILMAZ
///   (cmd.exe kendi ayrıştırıcısına sahiptir; bkz. `native::is_cmd_program`).
/// - Unix: `bash -c <command>` (macOS'ta /bin/bash, Linux'ta bash mevcuttur; sh'e
///   düşmek Phase 2 config parametresidir).
#[must_use]
pub fn shell_command(command: &str) -> (String, Vec<String>) {
    if cfg!(windows) {
        ("cmd".to_owned(), vec!["/C".to_owned(), command.to_owned()])
    } else {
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
    definition: ToolDefinition,
}

impl ShellTool {
    /// Tool adı (`"shell"`) — definition ve registry eşleşmesi için sabit.
    pub const NAME: &'static str = "shell";

    /// Verilen terminal backend'i üzerinde `shell` tool'u oluşturur.
    ///
    /// # Errors
    /// [`hermes_core::CoreError::SchemaError`] — statik şema her zaman geçerli
    /// bir JSON nesnesi olduğundan pratikte oluşmaz; sözleşme gereği yayılır.
    pub fn new(backend: Arc<dyn TerminalBackend>) -> Result<Self, CoreError> {
        let schema = serde_json::json!({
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
        });
        let definition = ToolDefinition::new(
            Self::NAME,
            "Kabuk komutu çalıştırır ve stdout/stderr/çıkış kodunu döndürür. \
Çalışma dizini workspace köküyle sınırlıdır; uzun süren komutlar zaman aşımıyla sonlandırılır.",
            schema,
        )?
        .with_category(ToolCategory::Terminal)
        .with_risk(RiskClass::High)
        .with_read_only(false)
        .with_default_timeout(Some(DEFAULT_SHELL_TIMEOUT));
        Ok(Self {
            backend,
            definition,
        })
    }
}

#[async_trait]
impl Tool for ShellTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn call(&self, call: &ToolCall, ctx: &ToolExecContext) -> anyhow::Result<ToolOutput> {
        // --- Argüman çözümleme (ham JSON metni) ---
        let args: serde_json::Value = match serde_json::from_str(&call.arguments) {
            Ok(value) => value,
            Err(err) => {
                return Ok(ToolOutput::Err(format!("geçersiz argüman JSON'u: {err}")));
            }
        };
        let Some(command) = args.get("command").and_then(serde_json::Value::as_str) else {
            return Ok(ToolOutput::Err(
                "'command' zorunludur ve string olmalıdır".to_owned(),
            ));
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
            return Ok(ToolOutput::Skipped(
                "görev deadline'ı dolmuş; komut çalıştırılmadı".to_owned(),
            ));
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
            cancel: ctx.cancellation.clone(),
        };

        match self.backend.exec(spec).await {
            Ok(result) => {
                // Sözleşme notu: ToolOutput v0'da Truncated varyantı yoktur;
                // kırpılma bilgisi gövdeye `truncated`/`omitted_bytes` alanları
                // olarak taşınır (docs/10 §5.7 bounded-output bilgisini korur).
                let omitted = result.stdout_dropped + result.stderr_dropped;
                let body = serde_json::json!({
                    "exit_code": result.exit_code,
                    "stdout": result.stdout,
                    "stderr": result.stderr,
                    "duration_ms": result.duration_ms,
                    "timed_out": result.timed_out,
                    "truncated": omitted > 0,
                    "omitted_bytes": omitted,
                });
                if result.timed_out {
                    tracing::info!(duration_ms = result.duration_ms, "shell komutu zaman aşımı");
                }
                if omitted > 0 {
                    tracing::info!(omitted_bytes = omitted, "çıktı sınıra takıldı");
                }
                Ok(ToolOutput::ok_json(body))
            }
            Err(err) => {
                let terminal_err = err.downcast_ref::<TerminalError>();
                match terminal_err {
                    // Politika reddi (cwd allowlist vb.) — retry edilemez, modele neden ile döner.
                    Some(policy_err @ TerminalError::Policy { .. }) => {
                        Ok(ToolOutput::Denied(policy_err.to_string()))
                    }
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
    use std::sync::atomic::{AtomicU32, Ordering};

    static ROOT_SEQ: AtomicU32 = AtomicU32::new(0);

    fn test_root(tag: &str) -> PathBuf {
        let seq = ROOT_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "hermes-term-tool-{}-{}-{tag}",
            std::process::id(),
            seq
        ));
        match std::fs::create_dir_all(&dir) {
            Ok(()) => dir,
            Err(err) => panic!("test kökü oluşturulamadı: {err}"),
        }
    }

    fn test_tool() -> ShellTool {
        let root = test_root("def");
        match crate::native::NativeBackend::new(&root) {
            Ok(backend) => match ShellTool::new(Arc::new(backend)) {
                Ok(tool) => tool,
                Err(err) => panic!("tool oluşturulamadı: {err}"),
            },
            Err(err) => panic!("backend kurulamadı: {err}"),
        }
    }

    /// §5 risk sözleşmesi: statik sınıf High'tır (docs/05-tool-engine.md tablosu:
    /// terminal → High; High/Critical plan anında gated/onay akışına düşer).
    /// Tehlikeli desenlerin dinamik Critical yükseltmesi policy motorunun işidir.
    #[test]
    fn shell_definition_pins_contract() {
        let tool = test_tool();
        let def = tool.definition();
        assert_eq!(def.name, "shell");
        assert!(matches!(def.risk, RiskClass::High));
        assert!(!def.read_only);
        assert!(matches!(def.category, ToolCategory::Terminal));
        assert_eq!(def.default_timeout, Some(DEFAULT_SHELL_TIMEOUT));
    }

    /// Şema: `command` zorunlu alan olarak bildirilir.
    #[test]
    fn shell_schema_requires_command() {
        let tool = test_tool();
        let required = tool
            .definition()
            .parameters
            .get("required")
            .and_then(serde_json::Value::as_array)
            .cloned();
        match required {
            Some(items) => assert!(
                items.iter().any(|v| v == "command"),
                "required listesinde command olmalı"
            ),
            None => panic!("şemada required listesi yok"),
        }
    }

    /// Uçtan uca: shell tool gerçek süreçte echo çalıştırır ve çıktıyı taşır.
    #[tokio::test]
    async fn shell_call_runs_echo() -> anyhow::Result<()> {
        let tool = test_tool();
        let call = ToolCall::new("c1", "shell", r#"{"command": "echo merhaba tool"}"#);
        let out = tool.call(&call, &ToolExecContext::default()).await?;
        match out {
            ToolOutput::Ok(value) => {
                assert_eq!(value["exit_code"], 0);
                assert!(
                    value["stdout"]
                        .as_str()
                        .is_some_and(|s| s.contains("merhaba tool"))
                );
                assert_eq!(value["truncated"], false);
            }
            other => panic!("Ok beklenirdi, gelen: {other:?}"),
        }
        Ok(())
    }

    /// Politika reddi Denied'a eşlenir: kök dışı cwd.
    #[tokio::test]
    async fn shell_call_denies_outside_cwd() -> anyhow::Result<()> {
        let root = test_root("deny");
        let backend = match crate::native::NativeBackend::new(&root) {
            Ok(backend) => backend,
            Err(err) => panic!("backend kurulamadı: {err}"),
        };
        let tool = match ShellTool::new(Arc::new(backend)) {
            Ok(tool) => tool,
            Err(err) => panic!("tool oluşturulamadı: {err}"),
        };
        let call = ToolCall::new("c2", "shell", r#"{"command": "echo x", "cwd": ".."}"#);
        let out = tool.call(&call, &ToolExecContext::default()).await?;
        match out {
            ToolOutput::Denied(reason) => {
                assert!(
                    reason.contains("çalışma kökünün dışında"),
                    "reason: {reason}"
                );
            }
            other => panic!("Denied beklenirdi, gelen: {other:?}"),
        }
        Ok(())
    }
}
