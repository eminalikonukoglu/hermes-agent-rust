//! `list_dir` — allowlist kökü altında dizin listeleme (deterministik sıralı).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use hermes_core::{RiskClass, Tool, ToolDefinition, ToolExecContext, ToolOutput};
use hermes_tools::DEFAULT_MAX_RESULT_CHARS;
use serde_json::{Value, json};

use crate::common::{arg_bool, arg_u64_capped, display_relative, to_anyhow};
use crate::fs_root::FsRoot;

/// Varsayılan girdi sayısı sınırı.
pub const DEFAULT_ENTRY_LIMIT: u64 = 200;
/// Girdi sayısı üst sınırı.
pub const ENTRY_LIMIT_CAP: u64 = 2_000;

/// `list_dir` tool'u — salt okunur; symlink'leri takip etmez.
pub struct ListDir {
    root: Arc<FsRoot>,
}

impl ListDir {
    /// Allowlist köküyle oluştur.
    pub fn new(root: Arc<FsRoot>) -> Self {
        Self { root }
    }
}

#[async_trait]
impl Tool for ListDir {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "list_dir".to_owned(),
            description: "Allowlist kökü altındaki bir dizini listeler; isme göre sıralı, \
                 symlink'leri takip etmez."
                .to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Kök göreli dizin (varsayılan '.')"},
                    "recursive": {"type": "boolean", "description": "Alt dizinlere in (varsayılan false)"},
                    "limit": {"type": "integer", "description": "En fazla girdi sayısı (varsayılan 200, üst sınır 2000)"}
                }
            }),
            risk_class: RiskClass::ReadOnly,
            read_only: true,
            timeout: Duration::from_secs(30),
            max_result_chars: DEFAULT_MAX_RESULT_CHARS,
        }
    }

    async fn execute(&self, input: Value, ctx: ToolExecContext) -> anyhow::Result<ToolOutput> {
        let given = match input.get("path") {
            None | Some(Value::Null) => ".".to_owned(),
            Some(Value::String(value)) => value.clone(),
            Some(other) => anyhow::bail!("'path' alanı string olmalı, {other} geldi"),
        };
        let recursive = arg_bool(&input, "recursive", false)?;
        let limit = arg_u64_capped(&input, "limit", DEFAULT_ENTRY_LIMIT, ENTRY_LIMIT_CAP)?;

        let absolute = self.root.resolve(&given).map_err(to_anyhow)?;
        let metadata = tokio::fs::metadata(&absolute).await.map_err(to_anyhow)?;
        if !metadata.is_dir() {
            anyhow::bail!("yol bir dizin değil: {given}");
        }

        let mut entries: Vec<(String, String)> = Vec::new();
        let mut limit_reached = false;
        if recursive {
            for discovered in walk_dirs(&absolute, &ctx)? {
                if entries.len() as u64 >= limit {
                    limit_reached = true;
                    break;
                }
                entries.push(entry_tuple(
                    &discovered.path,
                    &discovered.file_type,
                    self.root.path(),
                ));
            }
        } else {
            let mut reader = tokio::fs::read_dir(&absolute).await.map_err(to_anyhow)?;
            while let Some(entry) = reader.next_entry().await.map_err(to_anyhow)? {
                if ctx.cancel.is_cancelled() {
                    anyhow::bail!("çalıştırma iptal edildi");
                }
                if entries.len() as u64 >= limit {
                    limit_reached = true;
                    break;
                }
                let path = entry.path();
                let file_type = entry.file_type().await.map_err(to_anyhow)?;
                entries.push(entry_tuple(&path, &file_type, self.root.path()));
            }
        }

        // Deterministik çıktı: göreli ada göre sırala (büyük/küçük harf duyarsız).
        entries.sort_by_key(|entry| entry.0.to_lowercase());

        let names: Vec<String> = entries.into_iter().map(|(_, line)| line).collect();
        let mut text = if names.is_empty() {
            "(boş dizin)".to_owned()
        } else {
            names.join("\n")
        };
        if limit_reached {
            text.push_str(&format!("\n… (limit {limit}'e ulaşıldı, liste kısaltıldı)"));
        }

        let relative = display_relative(&absolute, self.root.path());
        Ok(ToolOutput::Inline {
            text,
            value: Some(json!({
                "path": relative,
                "limit_reached": limit_reached,
                "recursive": recursive
            })),
        })
    }
}

/// Gezinme sırasında keşfedilen girdi.
struct Discovered {
    path: PathBuf,
    file_type: std::fs::FileType,
}

/// Dizin ağacını genişlik-öncelikli gezinir; symlink'leri takip etmez.
/// (`walkdir` yerine std::fs: yerel link ortamı windows-sys zinciri istemediğinden.)
fn walk_dirs(start: &Path, ctx: &ToolExecContext) -> anyhow::Result<Vec<Discovered>> {
    let mut queue: Vec<PathBuf> = vec![start.to_path_buf()];
    let mut found: Vec<Discovered> = Vec::new();

    while let Some(dir) = queue.pop() {
        if ctx.cancel.is_cancelled() {
            anyhow::bail!("çalıştırma iptal edildi");
        }
        let mut reader = std::fs::read_dir(&dir).map_err(to_anyhow)?;
        while let Some(entry) = reader.next().transpose().map_err(to_anyhow)? {
            if ctx.cancel.is_cancelled() {
                anyhow::bail!("çalıştırma iptal edildi");
            }
            let path = entry.path();
            let file_type = entry.file_type().map_err(to_anyhow)?;
            if file_type.is_dir() {
                // Dizin hem kayda girer hem gezilir (walkdir min_depth=1 eşleniği).
                found.push(Discovered {
                    path: path.clone(),
                    file_type,
                });
                queue.push(path);
            } else {
                found.push(Discovered { path, file_type });
            }
        }
    }
    Ok(found)
}

/// Tek bir dizin girdisinin `(sıralama_adı, gösterim_satırı)` çifti.
fn entry_tuple(path: &Path, file_type: &std::fs::FileType, root: &Path) -> (String, String) {
    let relative = display_relative(path, root);
    let line = if file_type.is_dir() {
        format!("d {relative}/")
    } else if file_type.is_symlink() {
        format!("l {relative} (symlink)")
    } else {
        let size = std::fs::symlink_metadata(path).map_or(0, |m| m.len());
        format!("f {relative} ({size} bayt)")
    };
    (relative, line)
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
    async fn lists_sorted_entries_non_recursive() {
        let dir = TempDir::new();
        must(fs::write(dir.path().join("b.txt"), "xx"));
        must(fs::create_dir(dir.path().join("a-dir")));
        must(fs::write(dir.path().join("a-dir/iç.txt"), "y"));
        let tool = ListDir::new(Arc::new(must(FsRoot::new(dir.path()))));

        let output = must(tool.execute(json!({}), ctx()).await);
        match output {
            ToolOutput::Inline { text, value } => {
                assert_eq!(text, "d a-dir/\nf b.txt (2 bayt)");
                assert_eq!(
                    value,
                    Some(json!({"path": ".", "limit_reached": false, "recursive": false}))
                );
            }
            other => panic!("Inline bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn recursive_lists_descendants_and_limits() {
        let dir = TempDir::new();
        must(fs::create_dir_all(dir.path().join("src/derin")));
        must(fs::write(dir.path().join("src/a.rs"), "fn a() {}"));
        must(fs::write(dir.path().join("src/derin/b.rs"), "fn b() {}"));
        let tool = ListDir::new(Arc::new(must(FsRoot::new(dir.path()))));

        let output = must(
            tool.execute(json!({"path": "src", "recursive": true}), ctx())
                .await,
        );
        match output {
            ToolOutput::Inline { text, .. } => {
                assert!(text.contains("d src/derin/"), "{text}");
                assert!(text.contains("f src/a.rs"), "{text}");
                assert!(text.contains("src/derin/b.rs"), "{text}");
            }
            other => panic!("Inline bekleniyordu, geldi: {other:?}"),
        }

        let limited = must(
            tool.execute(json!({"path": "src", "recursive": true, "limit": 1}), ctx())
                .await,
        );
        match limited {
            ToolOutput::Inline { text, value } => {
                assert!(text.contains("limit 1'e ulaşıldı"));
                assert_eq!(
                    value,
                    Some(json!({"path": "src", "limit_reached": true, "recursive": true}))
                );
            }
            other => panic!("Inline bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn rejects_missing_and_file_targets_and_traversal() {
        let dir = TempDir::new();
        must(fs::write(dir.path().join("f.txt"), "x"));
        let tool = ListDir::new(Arc::new(must(FsRoot::new(dir.path()))));

        assert!(tool.execute(json!({"path": "yok"}), ctx()).await.is_err());
        assert!(tool.execute(json!({"path": "f.txt"}), ctx()).await.is_err());
        assert!(tool.execute(json!({"path": ".."}), ctx()).await.is_err());
    }

    #[tokio::test]
    async fn empty_directory_placeholder() {
        let dir = TempDir::new();
        must(fs::create_dir(dir.path().join("boş")));
        let tool = ListDir::new(Arc::new(must(FsRoot::new(dir.path()))));

        let output = must(tool.execute(json!({"path": "boş"}), ctx()).await);
        match output {
            ToolOutput::Inline { text, .. } => assert_eq!(text, "(boş dizin)"),
            other => panic!("Inline bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn symlink_entries_are_listed_without_following() {
        let dir = TempDir::new();
        must(fs::create_dir(dir.path().join("gerçek")));
        must(fs::write(dir.path().join("gerçek/d.txt"), "x"));
        let link = dir.path().join("bağ");

        let created = make_symlink_dir(&link, &dir.path().join("gerçek"));
        if created.is_err() {
            eprintln!("symlink üretilemedi (yetki); symlink listeleme testi atlandı");
            return;
        }

        let tool = ListDir::new(Arc::new(must(FsRoot::new(dir.path()))));
        let output = must(
            tool.execute(json!({"path": ".", "recursive": true}), ctx())
                .await,
        );
        match output {
            ToolOutput::Inline { text, .. } => {
                assert!(text.contains("l bağ (symlink)"), "{text}");
                assert!(
                    !text.contains("bağ/d.txt"),
                    "symlink takip edilmemeli: {text}"
                );
            }
            other => panic!("Inline bekleniyordu, geldi: {other:?}"),
        }
    }

    /// Platforma göre dizin symlinki üretir.
    #[cfg(unix)]
    fn make_symlink_dir(link: &Path, target: &Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    /// Platforma göre dizin symlinki üretir.
    #[cfg(windows)]
    fn make_symlink_dir(link: &Path, target: &Path) -> std::io::Result<()> {
        std::os::windows::fs::symlink_dir(target, link)
    }
}
