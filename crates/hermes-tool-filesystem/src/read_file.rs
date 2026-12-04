//! `read_file` — allowlist kökü altında dosya okuma (boyut sınırı ile).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use hermes_core::{
    RiskClass, Tool, ToolCall, ToolCategory, ToolDefinition, ToolExecContext, ToolOutput,
};
use hermes_tools::DEFAULT_MAX_RESULT_CHARS;
use serde_json::{Value, json};

use crate::common::{arg_str, arg_u64_capped, display_relative, to_anyhow};
use crate::fs_root::FsRoot;

/// Varsayılan okuma bayt sınırı: 1 MiB.
pub const DEFAULT_MAX_BYTES: u64 = 1_048_576;
/// Okuma üst sınırı: 10 MiB.
pub const HARD_CAP_BYTES: u64 = 10 * 1_048_576;

/// `read_file` tool'u — salt okunur, kök altında.
pub struct ReadFile {
    root: Arc<FsRoot>,
    definition: ToolDefinition,
}

impl ReadFile {
    /// Allowlist köküyle oluştur.
    pub fn new(root: Arc<FsRoot>) -> Self {
        Self {
            root,
            definition: ToolDefinition {
                name: "read_file".to_owned(),
                description: "Allowlist kökü altındaki bir dosyayı metin olarak okur.".to_owned(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Kök göreli dosya yolu"},
                        "max_bytes": {"type": "integer", "description": "Okunacak en fazla bayt (varsayılan 1 MiB, üst sınır 10 MiB)"}
                    },
                    "required": ["path"]
                }),
                category: ToolCategory::Filesystem,
                risk: RiskClass::ReadOnly,
                read_only: true,
                max_result_chars: DEFAULT_MAX_RESULT_CHARS,
                default_timeout: Some(Duration::from_secs(30)),
            },
        }
    }

    /// Tool gövdesi: ham girdi Value'su üzerinde çalışır (`call` sarmalayıcısı).
    pub(crate) async fn execute(
        &self,
        input: Value,
        _ctx: &ToolExecContext,
    ) -> anyhow::Result<ToolOutput> {
        let given = arg_str(&input, "path")?;
        let max_bytes = arg_u64_capped(&input, "max_bytes", DEFAULT_MAX_BYTES, HARD_CAP_BYTES)?;

        let absolute = self.root.resolve(given).map_err(to_anyhow)?;
        let metadata = tokio::fs::metadata(&absolute).await.map_err(to_anyhow)?;
        if !metadata.is_file() {
            anyhow::bail!("yol bir dosya değil: {given}");
        }
        if metadata.len() > max_bytes {
            anyhow::bail!(
                "dosya çok büyük: {given} ({} bayt > {max_bytes} bayt sınırı)",
                metadata.len()
            );
        }

        let bytes = tokio::fs::read(&absolute).await.map_err(to_anyhow)?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let relative = display_relative(&absolute, self.root.path());
        Ok(ToolOutput::ok_json(json!({
            "path": relative,
            "bytes": bytes.len(),
            "content": text,
        })))
    }
}

#[async_trait]
impl Tool for ReadFile {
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
    use super::*;
    use crate::test_support::{TempDir, must};
    use std::fs;

    fn ctx() -> ToolExecContext {
        ToolExecContext::default()
    }

    #[tokio::test]
    async fn reads_file_inside_root() {
        let dir = TempDir::new();
        must(fs::write(dir.path().join("a.txt"), "merhaba"));
        let tool = ReadFile::new(Arc::new(must(FsRoot::new(dir.path()))));

        let output = must(tool.execute(json!({"path": "a.txt"}), &ctx()).await);
        match output {
            ToolOutput::Ok(value) => {
                assert_eq!(value["content"], "merhaba");
                assert_eq!(value["path"], "a.txt");
                assert_eq!(value["bytes"], 7);
            }
            other => panic!("Ok bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn rejects_outside_root_paths() {
        let dir = TempDir::new();
        let tool = ReadFile::new(Arc::new(must(FsRoot::new(dir.path()))));

        for evil in ["../dış.txt", "a/../../x", "C:\\Windows\\win.ini"] {
            let result = tool.execute(json!({"path": evil}), &ctx()).await;
            assert!(result.is_err(), "{evil} reddedilmeliydi");
        }
    }

    #[tokio::test]
    async fn enforces_size_limit() {
        let dir = TempDir::new();
        must(fs::write(dir.path().join("büyük.bin"), vec![b'x'; 64]));
        let tool = ReadFile::new(Arc::new(must(FsRoot::new(dir.path()))));

        let result = tool
            .execute(json!({"path": "büyük.bin", "max_bytes": 10}), &ctx())
            .await;
        let err_text = match result {
            Err(err) => err.to_string(),
            Ok(_) => panic!("boyut sınırı aşımı reddedilmeliydi"),
        };
        assert!(err_text.contains("çok büyük"), "{err_text}");
    }

    #[tokio::test]
    async fn rejects_directories_and_missing_files() {
        let dir = TempDir::new();
        must(fs::create_dir(dir.path().join("klasör")));
        let tool = ReadFile::new(Arc::new(must(FsRoot::new(dir.path()))));

        let dir_err = match tool.execute(json!({"path": "klasör"}), &ctx()).await {
            Err(err) => err,
            Ok(_) => panic!("dizin okuması reddedilmeliydi"),
        };
        assert!(dir_err.to_string().contains("dosya değil"));

        let missing_err = match tool.execute(json!({"path": "yok.txt"}), &ctx()).await {
            Err(err) => err,
            Ok(_) => panic!("yok dosya hatası bekleniyordu"),
        };
        assert!(!missing_err.to_string().is_empty());
    }

    #[test]
    fn definition_pins_wire_contract() {
        let dir = TempDir::new();
        let tool = ReadFile::new(Arc::new(must(FsRoot::new(dir.path()))));
        let def = tool.definition();
        assert_eq!(def.name, "read_file");
        assert!(matches!(def.risk, RiskClass::ReadOnly));
        assert!(def.read_only);
        assert_eq!(def.parameters["required"][0], "path");
        assert_eq!(def.max_result_chars, hermes_tools::DEFAULT_MAX_RESULT_CHARS);
        assert_eq!(def.default_timeout, Some(Duration::from_secs(30)));
    }
}
