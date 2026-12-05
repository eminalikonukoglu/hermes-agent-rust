//! `execute_code` tool'u — dil kayıt defteri + terminal backend'i.
//!
//! Bileşen grafiği: `CodeExecTool --TerminalBackend--> tokio::process`
//! (ya da docker/ssh backend'leri). Tool katmanı yalnızca şemayı, dil
//! şablonlarını ve kaynak limitlerini uygular; süreç yönetimi (timeout,
//! bounded output, cwd allowlist, temiz env) backend'in işidir
//! (docs/05 §9.2 katmanlaması).
//!
//! Güvenlik:
//! - **High risk** sınıfı (docs/05 §7.3 tablosu: `execute_code` → High);
//!   High çağrılar plan anında onay/gate akışına düşer.
//! - Çalışma dizini izolasyonu: her çağrı `root` altında tek-kullanımlık
//!   geçici dizin alır ve çağrı sonunda silinir.
//! - Kaynak limitleri: `timeout_ms` (100 ms–15 dk) ve `max_output_bytes`
//!   (1 KiB–8 MiB); backend ring-buffer'ı zaten sınırlıdır.
//! - Egress notu: aşama 2'de kodun ağ erişimi policy katmanıyla Critical'a
//!   yükseltilebilir (docs/05 §7.3 dinamik yükseltme satırı) — bu crate
//!   yalnızca statik High bildirir.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use hermes_core::{
    RiskClass, Tool, ToolCall, ToolCategory, ToolDefinition, ToolExecContext, ToolOutput,
};
use hermes_tool_terminal::backend::{ExecSpec, TerminalBackend, TerminalError};
use serde_json::{Value, json};

use crate::language::{Language, create_workdir};

/// Varsayılan yürütme zaman aşımı.
pub const DEFAULT_CODE_TIMEOUT: Duration = Duration::from_secs(30);

/// `timeout_ms` üst sınırı (15 dakika) — shell tool'uyla aynı tavan.
pub const MAX_CODE_TIMEOUT: Duration = Duration::from_secs(900);

/// `timeout_ms` alt sınırı — anlamsız kısa beklemelere karşı.
pub const MIN_CODE_TIMEOUT: Duration = Duration::from_millis(100);

/// Varsayılan çıktı bayt sınırı (terminal akış sınırıyla aynı).
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = hermes_tool_terminal::stream::MAX_STREAM_BYTES;

/// `max_output_bytes` üst sınırı: 8 MiB.
pub const MAX_OUTPUT_BYTES_CAP: usize = 8 * 1024 * 1024;

/// `execute_code` tool'u.
pub struct CodeExecTool {
    backend: Arc<dyn TerminalBackend>,
    /// Geçici çalışma dizinlerinin kökü; backend'in allowlist köküyle
    /// aynı (ya da altında) olmalıdır, aksi hâlde policy reddi alır.
    root: PathBuf,
    languages: Vec<Language>,
    default_max_output_bytes: usize,
    definition: ToolDefinition,
}

impl CodeExecTool {
    /// Tool adı (`execute_code`).
    pub const NAME: &'static str = "execute_code";

    /// Verilen backend + çalışma kökü + dil listesiyle tool kurar.
    ///
    /// Dil listesi [`crate::language::detect_languages`] ile ya da testlerde
    /// elle kurulabilir.
    ///
    /// # Errors
    /// Şema üretimi başarısızsa (pratikte oluşmaz; sözleşme gereği).
    pub fn new(
        backend: Arc<dyn TerminalBackend>,
        root: PathBuf,
        languages: Vec<Language>,
    ) -> Result<Self, hermes_core::CoreError> {
        Self::with_output_limit(backend, root, languages, DEFAULT_MAX_OUTPUT_BYTES)
    }

    /// Özelleştirilmiş varsayılan çıktı sınırıyla tool kurar.
    ///
    /// # Errors
    /// Şema üretimi başarısızsa.
    pub fn with_output_limit(
        backend: Arc<dyn TerminalBackend>,
        root: PathBuf,
        languages: Vec<Language>,
        default_max_output_bytes: usize,
    ) -> Result<Self, hermes_core::CoreError> {
        let language_list = languages
            .iter()
            .map(|l| l.id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let definition = ToolDefinition::new(
            Self::NAME,
            "Kaynak dilde kısa bir kod/komut parçasını izole geçici dizinde \
çalıştırır; çıkış kodu ve stdout/stderr döndürür.",
            json!({
                "type": "object",
                "properties": {
                    "language": {
                        "type": "string",
                        "description": format!("Çalıştırma dili. Kullanılabilir: {language_list}")
                    },
                    "code": {
                        "type": "string",
                        "description": "Çalıştırılacak kod/komut metni (dilin ham sözdizimi)."
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "description": "Zaman aşımı (milisaniye); varsayılan 30000, üst sınır 900000."
                    },
                    "max_output_bytes": {
                        "type": "integer",
                        "description": "stdout/stderr için toplam akış sınırı bayt; varsayılan 1048576, üst sınır 8388608."
                    }
                },
                "required": ["language", "code"],
                "additionalProperties": false
            }),
        )?
        .with_category(ToolCategory::Code)
        .with_risk(RiskClass::High)
        .with_read_only(false)
        .with_default_timeout(Some(DEFAULT_CODE_TIMEOUT));
        Ok(Self {
            backend,
            root,
            languages,
            default_max_output_bytes: default_max_output_bytes.clamp(1024, MAX_OUTPUT_BYTES_CAP),
            definition,
        })
    }

    /// Kayıtlı dil kimlikleri (hata mesajları ve testler için).
    #[must_use]
    pub fn language_ids(&self) -> Vec<&str> {
        self.languages.iter().map(|l| l.id.as_str()).collect()
    }

    pub(crate) async fn execute(
        &self,
        input: Value,
        ctx: &ToolExecContext,
    ) -> anyhow::Result<ToolOutput> {
        let Some(language_id) = input.get("language").and_then(Value::as_str) else {
            return Ok(ToolOutput::Err(
                "'language' alanı string olarak zorunludur".into(),
            ));
        };
        let Some(code) = input.get("code").and_then(Value::as_str) else {
            return Ok(ToolOutput::Err(
                "'code' alanı string olarak zorunludur".into(),
            ));
        };
        let Some(language) = self.languages.iter().find(|l| l.id == language_id) else {
            return Ok(ToolOutput::Err(format!(
                "bilinmeyen dil '{language_id}'; kullanılabilir: {}",
                self.language_ids().join(", ")
            )));
        };

        let timeout_ms = input.get("timeout_ms").and_then(Value::as_u64);
        let requested_timeout = timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_CODE_TIMEOUT)
            .clamp(MIN_CODE_TIMEOUT, MAX_CODE_TIMEOUT);
        let Some(timeout) = effective_timeout(requested_timeout, ctx.deadline) else {
            return Ok(ToolOutput::Skipped(
                "görev deadline'ı dolmuş; kod çalıştırılmadı".into(),
            ));
        };
        let max_output = input
            .get("max_output_bytes")
            .and_then(Value::as_u64)
            .map_or(self.default_max_output_bytes, |v| {
                (v as usize).clamp(1024, MAX_OUTPUT_BYTES_CAP)
            });

        // Çalışma dizini izolasyonu: kök altında tek-kullanımlık dizin.
        let workdir = match create_workdir(&self.root) {
            Ok(dir) => dir,
            Err(err) => {
                return Ok(ToolOutput::Err(format!(
                    "geçici çalışma dizini oluşturulamadı: {err}"
                )));
            }
        };
        let result = self
            .run_in(&workdir, language, code, timeout, max_output, ctx)
            .await;
        // Temizlik: en iyi çabayla — süreç sonrası kalan dosyalar silinir.
        let _ = tokio::fs::remove_dir_all(&workdir).await;
        result
    }

    /// Şablonu kurar, backend'e gönderir ve sonucu [`ToolOutput`]'a eşler.
    async fn run_in(
        &self,
        workdir: &std::path::Path,
        language: &Language,
        code: &str,
        timeout: Duration,
        max_output: usize,
        ctx: &ToolExecContext,
    ) -> anyhow::Result<ToolOutput> {
        let (program, args) = language.build_command(code);
        let spec = ExecSpec {
            program,
            args,
            cwd: Some(workdir.to_path_buf()),
            env_allow: Vec::new(),
            timeout,
            stdout_limit: max_output,
            stderr_limit: max_output,
            cancel: ctx.cancellation.clone(),
        };

        match self.backend.exec(spec).await {
            Ok(result) => {
                let omitted = result.stdout_dropped + result.stderr_dropped;
                let body = json!({
                    "language": language.id,
                    "exit_code": result.exit_code,
                    "stdout": result.stdout,
                    "stderr": result.stderr,
                    "duration_ms": result.duration_ms,
                    "timed_out": result.timed_out,
                    "truncated": omitted > 0,
                    "omitted_bytes": omitted,
                });
                if result.timed_out {
                    tracing::info!(language = %language.id, "kod yürütme zaman aşımı");
                }
                Ok(ToolOutput::ok_json(body))
            }
            Err(err) => match err.downcast_ref::<TerminalError>() {
                Some(policy_err @ TerminalError::Policy { .. }) => {
                    Ok(ToolOutput::Denied(policy_err.to_string()))
                }
                // İptal motor katmanına bırakılır (görev durdurma akışı);
                // diğer tüm arızalar modelin görebileceği Err gövdesine iner.
                Some(TerminalError::Cancelled) => Err(err),
                Some(other) => Ok(ToolOutput::Err(format!(
                    "kod yürütme arızası ({}): {other}",
                    crate::language::terminal_error_class(other)
                ))),
                None => Ok(ToolOutput::Err(format!("kod yürütme arızası: {err:#}"))),
            },
        }
    }
}

/// İstenen zaman aşımını `ToolExecContext.deadline` ile birleştirir
/// (deadline yoksa istenen; varsa küçük olan; deadline dolmuşsa `None`).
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

#[async_trait]
impl Tool for CodeExecTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn call(&self, call: &ToolCall, ctx: &ToolExecContext) -> anyhow::Result<ToolOutput> {
        let input = match call.parse_arguments() {
            Ok(value) => value,
            Err(err) => return Ok(ToolOutput::Err(format!("geçersiz argüman JSON'u: {err}"))),
        };
        self.execute(input, ctx).await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::language::builtin_languages;
    use hermes_tool_terminal::backend::{ExecResult, Health};
    use std::collections::VecDeque;
    use std::sync::Mutex;

    fn exec_result(exit_code: Option<i32>) -> ExecResult {
        ExecResult {
            exit_code,
            stdout: "mock-stdout".into(),
            stderr: String::new(),
            duration_ms: 5,
            timed_out: false,
            stdout_dropped: 0,
            stderr_dropped: 0,
        }
    }

    /// Senaryolu sahte backend: sıradaki sonucu döndürür, bittiğinde varsayılan
    /// başarı döner; aldığı program adlarını kaydeder (şablon doğrulaması).
    struct MockBackend {
        program_log: Mutex<Vec<String>>,
        results: Mutex<VecDeque<Result<ExecResult, anyhow::Error>>>,
    }

    impl MockBackend {
        /// Tüm çağrılar aynı sonucu döndürür.
        fn always(program: &str, exit_code: Option<i32>) -> Self {
            Self {
                program_log: Mutex::new(vec![program.to_owned()]),
                results: Mutex::new((0..64).map(|_| Ok(exec_result(exit_code))).collect()),
            }
        }

        /// Belirlenen sonuç sırasını döndürür; sıra bitince varsayılan success.
        fn with_results(results: Vec<Result<ExecResult, anyhow::Error>>) -> Self {
            Self {
                program_log: Mutex::new(Vec::new()),
                results: Mutex::new(results.into()),
            }
        }

        fn programs(&self) -> Vec<String> {
            self.program_log.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl TerminalBackend for MockBackend {
        fn id(&self) -> &str {
            "mock"
        }

        async fn exec(&self, spec: ExecSpec) -> anyhow::Result<ExecResult> {
            self.program_log.lock().unwrap().push(spec.program.clone());
            match self.results.lock().unwrap().pop_front() {
                Some(result) => result,
                None => Ok(exec_result(Some(0))),
            }
        }

        async fn health(&self) -> Health {
            Health::Ready
        }

        async fn shutdown(&self) {}
    }

    fn ctx() -> ToolExecContext {
        ToolExecContext::default()
    }

    fn tool_with_mock(backend: Arc<MockBackend>, root: PathBuf) -> CodeExecTool {
        CodeExecTool::new(backend, root, builtin_languages()).unwrap()
    }

    #[test]
    fn definition_pins_high_risk_and_code_category() {
        let backend = Arc::new(MockBackend::always("mock", Some(0)));
        let tool = tool_with_mock(backend, std::env::temp_dir());
        let def = tool.definition();
        assert_eq!(def.name, "execute_code");
        assert!(matches!(def.risk, RiskClass::High));
        assert!(!def.read_only);
        assert!(matches!(def.category, ToolCategory::Code));
        assert_eq!(def.default_timeout, Some(DEFAULT_CODE_TIMEOUT));
        let required = def.parameters["required"].as_array().unwrap();
        assert!(required.contains(&json!("language")));
        assert!(required.contains(&json!("code")));
    }

    #[tokio::test]
    async fn unknown_language_lists_available_ones() -> anyhow::Result<()> {
        let backend = Arc::new(MockBackend::always("mock", Some(0)));
        let tool = tool_with_mock(backend, std::env::temp_dir());
        let out = tool
            .call(
                &ToolCall::new(
                    "c1",
                    "execute_code",
                    r#"{"language":"ruby","code":"puts 1"}"#,
                ),
                &ctx(),
            )
            .await?;
        match out {
            ToolOutput::Err(reason) => {
                assert!(reason.contains("ruby"));
                assert!(reason.contains("shell"));
            }
            other => panic!("Err bekleniyordu, geldi: {other:?}"),
        }
        Ok(())
    }

    #[tokio::test]
    async fn template_builds_command_and_mock_returns_result() -> anyhow::Result<()> {
        let backend = Arc::new(MockBackend::always("cmd", Some(0)));
        let tool = tool_with_mock(backend.clone(), std::env::temp_dir());
        let out = tool
            .call(
                &ToolCall::new(
                    "c2",
                    "execute_code",
                    r#"{"language":"shell","code":"echo hi"}"#,
                ),
                &ctx(),
            )
            .await?;
        match out {
            ToolOutput::Ok(value) => {
                assert_eq!(value["language"], "shell");
                assert_eq!(value["exit_code"], 0);
                assert_eq!(value["stdout"], "mock-stdout");
                assert_eq!(value["truncated"], false);
            }
            other => panic!("Ok bekleniyordu, geldi: {other:?}"),
        }
        // Şablon: shell dili cmd (windows) / bash (unix) seçmiş olmalı.
        let logged = backend.programs();
        let expected = if cfg!(windows) { "cmd" } else { "bash" };
        assert!(
            logged.iter().any(|p| p == expected),
            "şablon programı beklenmedi: {logged:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn policy_error_maps_to_denied() -> anyhow::Result<()> {
        let backend = Arc::new(MockBackend::with_results(vec![Err(
            TerminalError::Policy {
                rule: "cwd-allowlist",
                detail: "kök dışı dizin".into(),
            }
            .into(),
        )]));
        let tool = tool_with_mock(backend, std::env::temp_dir());
        let out = tool
            .call(
                &ToolCall::new("c3", "execute_code", r#"{"language":"shell","code":"x"}"#),
                &ctx(),
            )
            .await?;
        match out {
            ToolOutput::Denied(reason) => assert!(reason.contains("politika reddi")),
            other => panic!("Denied bekleniyordu, geldi: {other:?}"),
        }
        Ok(())
    }

    #[tokio::test]
    async fn backend_failure_maps_to_err() -> anyhow::Result<()> {
        let backend = Arc::new(MockBackend::with_results(vec![Err(anyhow::anyhow!(
            "spawn başarısız"
        ))]));
        let tool = tool_with_mock(backend, std::env::temp_dir());
        let out = tool
            .call(
                &ToolCall::new("c4", "execute_code", r#"{"language":"shell","code":"x"}"#),
                &ctx(),
            )
            .await?;
        match out {
            ToolOutput::Err(reason) => assert!(reason.contains("kod yürütme arızası")),
            other => panic!("Err bekleniyordu, geldi: {other:?}"),
        }
        Ok(())
    }

    #[tokio::test]
    async fn malformed_arguments_yield_err() -> anyhow::Result<()> {
        let backend = Arc::new(MockBackend::always("mock", Some(0)));
        let tool = tool_with_mock(backend, std::env::temp_dir());
        let out = tool
            .call(&ToolCall::new("c5", "execute_code", "{bozuk"), &ctx())
            .await?;
        assert!(matches!(out, ToolOutput::Err(_)));
        let out = tool
            .call(
                &ToolCall::new("c6", "execute_code", r#"{"language":"shell"}"#),
                &ctx(),
            )
            .await?;
        assert!(matches!(out, ToolOutput::Err(_)));
        Ok(())
    }

    #[tokio::test]
    async fn workdir_is_created_under_root_and_cleaned_up() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let backend = Arc::new(MockBackend::always("cmd", Some(0)));
        let tool = CodeExecTool::new(backend, root.path().to_path_buf(), builtin_languages())?;
        // Çağrı öncesi kök boş.
        assert_eq!(std::fs::read_dir(root.path())?.count(), 0);
        let out = tool
            .call(
                &ToolCall::new(
                    "c7",
                    "execute_code",
                    r#"{"language":"shell","code":"echo x"}"#,
                ),
                &ctx(),
            )
            .await?;
        assert!(matches!(out, ToolOutput::Ok(_)));
        // Çağrı sonrası geçici dizin temizlenmiş olmalı.
        assert_eq!(std::fs::read_dir(root.path())?.count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn deadline_exhausted_skips_execution() -> anyhow::Result<()> {
        let backend = Arc::new(MockBackend::always("mock", Some(0)));
        let tool = tool_with_mock(backend, std::env::temp_dir());
        let mut context = ctx();
        context.deadline = Some(std::time::Instant::now() - Duration::from_secs(1));
        let out = tool
            .call(
                &ToolCall::new("c8", "execute_code", r#"{"language":"shell","code":"x"}"#),
                &context,
            )
            .await?;
        match out {
            ToolOutput::Skipped(reason) => assert!(reason.contains("deadline")),
            other => panic!("Skipped bekleniyordu, geldi: {other:?}"),
        }
        Ok(())
    }

    /// Gerçek süreç testi (platform yerleşik kabuk): echo çıktısı taşınır.
    #[tokio::test]
    async fn real_shell_echo_runs() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let backend = Arc::new(hermes_tool_terminal::native::NativeBackend::new(
            root.path(),
        )?);
        let tool = CodeExecTool::new(backend, root.path().to_path_buf(), builtin_languages())?;
        let out = tool
            .call(
                &ToolCall::new(
                    "c9",
                    "execute_code",
                    r#"{"language":"shell","code":"echo merhaba-kod"}"#,
                ),
                &ctx(),
            )
            .await?;
        match out {
            ToolOutput::Ok(value) => {
                assert_eq!(value["exit_code"], 0);
                assert!(
                    value["stdout"].as_str().unwrap().contains("merhaba-kod"),
                    "stdout: {:?}",
                    value["stdout"]
                );
            }
            other => panic!("Ok bekleniyordu, geldi: {other:?}"),
        }
        Ok(())
    }

    /// Kaynak limiti: küçük timeout gerçek süreçte `timed_out` işaretler.
    #[tokio::test]
    async fn real_timeout_marks_timed_out() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let backend = Arc::new(hermes_tool_terminal::native::NativeBackend::new(
            root.path(),
        )?);
        let tool = CodeExecTool::new(backend, root.path().to_path_buf(), builtin_languages())?;
        // Platforma uygun ~2 sn'lik uyku komutu.
        let (sleep_cmd, sleep_ms) = if cfg!(windows) {
            ("ping -n 2 127.0.0.1 > nul", 250u64)
        } else {
            ("sleep 2", 250u64)
        };
        let args = serde_json::json!({
            "language": "shell",
            "code": sleep_cmd,
            "timeout_ms": sleep_ms,
        });
        let out = tool
            .call(
                &ToolCall::new("c10", "execute_code", args.to_string()),
                &ctx(),
            )
            .await?;
        match out {
            ToolOutput::Ok(value) => {
                assert_eq!(value["timed_out"], true, "zaman aşımı işaretlenmeli");
                assert_eq!(value["exit_code"], serde_json::Value::Null);
            }
            other => panic!("Ok bekleniyordu, geldi: {other:?}"),
        }
        Ok(())
    }

    /// Gerçek Python yürütme testi: ortam bağımlıdır (Windows'ta Store
    /// `python.exe` alias'ı probe'u bloklayabilir) ve görev sözleşmesi
    /// deterministik offline test ister. Bu nedenle yalnızca
    /// `HERMES_TEST_REAL_PYTHON=1` iken koşar; aksi hâlde sessiz geçer.
    #[tokio::test]
    async fn real_python_if_available() -> anyhow::Result<()> {
        if std::env::var("HERMES_TEST_REAL_PYTHON").as_deref() != Ok("1") {
            eprintln!("real_python_if_available: atlandı (HERMES_TEST_REAL_PYTHON=1 gerekir)");
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        let backend = Arc::new(hermes_tool_terminal::native::NativeBackend::new(
            root.path(),
        )?);
        let languages = crate::language::detect_languages(backend.as_ref(), root.path()).await?;
        let Some(python) = languages
            .iter()
            .find(|l| l.id == crate::language::LANG_PYTHON)
        else {
            return Ok(()); // python yok: test ortamında sessiz geçiş
        };
        let tool = CodeExecTool::new(backend, root.path().to_path_buf(), languages.clone())?;
        let out = tool
            .call(
                &ToolCall::new(
                    "c11",
                    "execute_code",
                    r#"{"language":"python","code":"print('py-merhaba')"}"#,
                ),
                &ctx(),
            )
            .await?;
        match out {
            ToolOutput::Ok(value) => {
                assert_eq!(value["exit_code"], 0);
                assert!(value["stdout"].as_str().unwrap().contains("py-merhaba"));
            }
            other => panic!("Ok bekleniyordu, geldi: {other:?}"),
        }
        std::hint::black_box(python);
        Ok(())
    }
}
