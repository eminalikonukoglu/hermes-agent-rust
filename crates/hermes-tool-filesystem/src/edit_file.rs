//! `edit_file` — dosyada tam eşleşmeli metin değişimi (eski → yeni).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use hermes_core::{RiskClass, Tool, ToolDefinition, ToolExecContext, ToolOutput};
use hermes_tools::DEFAULT_MAX_RESULT_CHARS;
use serde_json::{Value, json};

use crate::common::{arg_bool, arg_str, arg_str_required_non_empty, display_relative, to_anyhow};
use crate::fs_root::FsRoot;

/// `edit_file` tool'u — kök altındaki bir dosyada exact replace yapar.
pub struct EditFile {
    root: Arc<FsRoot>,
}

impl EditFile {
    /// Allowlist köküyle oluştur.
    pub fn new(root: Arc<FsRoot>) -> Self {
        Self { root }
    }
}

#[async_trait]
impl Tool for EditFile {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "edit_file".to_owned(),
            description:
                "Allowlist kökü altındaki bir dosyada 'old' metnini 'new' ile değiştirir; \
                 exact eşleşme yoksa hata verir."
                    .to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Kök göreli dosya yolu"},
                    "old": {"type": "string", "description": "Değiştirilecek tam metin (boş olamaz)"},
                    "new": {"type": "string", "description": "Yeni metin (boş olabilir = silme)"},
                    "replace_all": {"type": "boolean", "description": "Tüm eşleşmeleri değiştir (varsayılan: yalnız ilk eşleşme)"}
                },
                "required": ["path", "old", "new"]
            }),
            risk_class: RiskClass::Medium,
            read_only: false,
            timeout: Duration::from_secs(30),
            max_result_chars: DEFAULT_MAX_RESULT_CHARS,
        }
    }

    async fn execute(&self, input: Value, _ctx: ToolExecContext) -> anyhow::Result<ToolOutput> {
        let given = arg_str(&input, "path")?;
        let old = arg_str_required_non_empty(&input, "old")?;
        let new_text = arg_str(&input, "new")?;
        let replace_all = arg_bool(&input, "replace_all", false)?;

        let absolute = self.root.resolve(given).map_err(to_anyhow)?;
        let bytes = tokio::fs::read(&absolute).await.map_err(to_anyhow)?;
        let content = String::from_utf8(bytes)
            .map_err(|_| anyhow::anyhow!("dosya geçerli UTF-8 değil, düzenlenemez: {given}"))?;

        let replacement_count = content.matches(old).count();
        if replacement_count == 0 {
            anyhow::bail!("'old' metni dosyada bulunamadı: {given}");
        }

        let updated = if replace_all {
            content.replace(old, new_text)
        } else {
            content.replacen(old, new_text, 1)
        };

        tokio::fs::write(&absolute, updated.as_bytes())
            .await
            .map_err(to_anyhow)?;
        let applied = if replace_all { replacement_count } else { 1 };

        let relative = display_relative(&absolute, self.root.path());
        Ok(ToolOutput::Inline {
            text: format!(
                "{relative} düzenlendi: {applied} değişiklik, {} bayt",
                updated.len()
            ),
            value: Some(json!({"path": relative, "replacements": applied, "bytes": updated.len()})),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{TempDir, must};
    use std::fs;
    use tokio_util::sync::CancellationToken;

    fn ctx() -> ToolExecContext {
        ToolExecContext {
            tenant_id: "t".to_owned(),
            cancel: CancellationToken::new(),
            deadline: None,
        }
    }

    #[tokio::test]
    async fn replaces_first_occurrence_by_default() {
        let dir = TempDir::new();
        must(fs::write(dir.path().join("k.txt"), "bir iki bir"));
        let tool = EditFile::new(Arc::new(must(FsRoot::new(dir.path()))));

        let output = must(
            tool.execute(json!({"path": "k.txt", "old": "bir", "new": "ÜÇ"}), ctx())
                .await,
        );
        match output {
            ToolOutput::Inline { value, .. } => {
                assert_eq!(
                    value,
                    Some(json!({"path": "k.txt", "replacements": 1, "bytes": 12}))
                );
            }
            other => panic!("Inline bekleniyordu, geldi: {other:?}"),
        }
        assert_eq!(
            must(fs::read_to_string(dir.path().join("k.txt"))),
            "ÜÇ iki bir"
        );
    }

    #[tokio::test]
    async fn replace_all_replaces_every_occurrence() {
        let dir = TempDir::new();
        must(fs::write(dir.path().join("k.txt"), "bir-bir-bir"));
        let tool = EditFile::new(Arc::new(must(FsRoot::new(dir.path()))));

        must(
            tool.execute(
                json!({"path": "k.txt", "old": "bir", "new": "iki", "replace_all": true}),
                ctx(),
            )
            .await,
        );
        assert_eq!(
            must(fs::read_to_string(dir.path().join("k.txt"))),
            "iki-iki-iki"
        );
    }

    #[tokio::test]
    async fn missing_old_text_is_an_error() {
        let dir = TempDir::new();
        must(fs::write(dir.path().join("k.txt"), "mevcut içerik"));
        let tool = EditFile::new(Arc::new(must(FsRoot::new(dir.path()))));

        let result = tool
            .execute(
                json!({"path": "k.txt", "old": "yok böyle", "new": "x"}),
                ctx(),
            )
            .await;
        let err_text = match result {
            Err(err) => err.to_string(),
            Ok(_) => panic!("eşleşmeyen 'old' hata olmalıydı"),
        };
        assert!(err_text.contains("bulunamadı"), "{err_text}");
        assert_eq!(
            must(fs::read_to_string(dir.path().join("k.txt"))),
            "mevcut içerik"
        );
    }

    #[tokio::test]
    async fn empty_old_and_missing_file_are_errors() {
        let dir = TempDir::new();
        let tool = EditFile::new(Arc::new(must(FsRoot::new(dir.path()))));

        let empty_old = tool
            .execute(json!({"path": "k.txt", "old": "", "new": "x"}), ctx())
            .await;
        assert!(empty_old.is_err());

        let missing = tool
            .execute(json!({"path": "yok.txt", "old": "a", "new": "b"}), ctx())
            .await;
        assert!(missing.is_err());
    }
}
