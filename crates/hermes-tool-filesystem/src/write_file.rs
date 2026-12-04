//! `write_file` — allowlist kökü altında dosya yazma (parent mkdir + overwrite
//! koruması).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use hermes_core::{
    RiskClass, Tool, ToolCall, ToolCategory, ToolDefinition, ToolExecContext, ToolOutput,
};
use hermes_tools::DEFAULT_MAX_RESULT_CHARS;
use serde_json::{Value, json};

use crate::common::{arg_bool, arg_str, display_relative, to_anyhow};
use crate::fs_root::FsRoot;

/// `write_file` tool'u — kök altına yazar, ebeveyn dizinleri gerekirse üretir.
pub struct WriteFile {
    root: Arc<FsRoot>,
    definition: ToolDefinition,
}

impl WriteFile {
    /// Allowlist köküyle oluştur.
    pub fn new(root: Arc<FsRoot>) -> Self {
        Self {
            root,
            definition: ToolDefinition {
                name: "write_file".to_owned(),
                description: "Allowlist kökü altına dosya yazar; eksik ebeveyn dizinleri üretir, \
                     var olan dosyayı açıkça `overwrite=true` olmadan ezmez."
                    .to_owned(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Kök göreli hedef yol"},
                        "content": {"type": "string", "description": "Yazılacak içerik (UTF-8)"},
                        "overwrite": {"type": "boolean", "description": "Var olan dosyanın üzerine yaz (varsayılan false)"}
                    },
                    "required": ["path", "content"]
                }),
                category: ToolCategory::Filesystem,
                risk: RiskClass::Medium,
                read_only: false,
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
        let content = arg_str(&input, "content")?;
        let overwrite = arg_bool(&input, "overwrite", false)?;

        let absolute = self.root.resolve(given).map_err(to_anyhow)?;
        if absolute == self.root.path() {
            anyhow::bail!("kök dizinin kendisine yazılamaz: {given}");
        }
        if let Ok(metadata) = tokio::fs::metadata(&absolute).await {
            if metadata.is_dir() {
                anyhow::bail!("hedef bir dizin: {given}");
            }
            if !overwrite {
                anyhow::bail!(
                    "dosya zaten var; üzerine yazmak için overwrite=true gerekli: {given}"
                );
            }
        }

        let parent = absolute
            .parent()
            .ok_or_else(|| anyhow::anyhow!("hedef yolun ebeveyni yok: {given}"))?;
        tokio::fs::create_dir_all(parent).await.map_err(to_anyhow)?;
        tokio::fs::write(&absolute, content.as_bytes())
            .await
            .map_err(to_anyhow)?;

        let relative = display_relative(&absolute, self.root.path());
        Ok(ToolOutput::ok_json(
            json!({"path": relative, "bytes": content.len()}),
        ))
    }
}

#[async_trait]
impl Tool for WriteFile {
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
    async fn writes_new_file_and_creates_parents() {
        let dir = TempDir::new();
        let tool = WriteFile::new(Arc::new(must(FsRoot::new(dir.path()))));

        let output = must(
            tool.execute(json!({"path": "a/b/c.txt", "content": "merhaba"}), &ctx())
                .await,
        );
        match output {
            ToolOutput::Ok(value) => {
                assert_eq!(value["path"], "a/b/c.txt");
                assert_eq!(value["bytes"], 7);
            }
            other => panic!("Ok bekleniyordu, geldi: {other:?}"),
        }
        assert_eq!(
            must(fs::read_to_string(dir.path().join("a/b/c.txt"))),
            "merhaba"
        );
    }

    #[tokio::test]
    async fn overwrite_requires_explicit_flag() {
        let dir = TempDir::new();
        must(fs::write(dir.path().join("var.txt"), "eski"));
        let tool = WriteFile::new(Arc::new(must(FsRoot::new(dir.path()))));

        let blocked = tool
            .execute(json!({"path": "var.txt", "content": "yeni"}), &ctx())
            .await;
        let err_text = match blocked {
            Err(err) => err.to_string(),
            Ok(_) => panic!("overwrite koruması devreye girmeliydi"),
        };
        assert!(err_text.contains("overwrite=true"), "{err_text}");
        assert_eq!(must(fs::read_to_string(dir.path().join("var.txt"))), "eski");

        // Flag ile ezilir.
        must(
            tool.execute(
                json!({"path": "var.txt", "content": "yeni", "overwrite": true}),
                &ctx(),
            )
            .await,
        );
        assert_eq!(must(fs::read_to_string(dir.path().join("var.txt"))), "yeni");
    }

    #[tokio::test]
    async fn rejects_traversal_and_directory_targets() {
        let dir = TempDir::new();
        must(fs::create_dir(dir.path().join("dizin")));
        let tool = WriteFile::new(Arc::new(must(FsRoot::new(dir.path()))));

        let escape = tool
            .execute(json!({"path": "../kaçış.txt", "content": "x"}), &ctx())
            .await;
        assert!(escape.is_err());

        let to_dir = tool
            .execute(json!({"path": "dizin", "content": "x"}), &ctx())
            .await;
        assert!(to_dir.is_err());

        let to_root = tool
            .execute(json!({"path": ".", "content": "x"}), &ctx())
            .await;
        assert!(to_root.is_err());
    }
}
