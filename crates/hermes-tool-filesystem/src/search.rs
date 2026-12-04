//! `search` — kök altında regex tabanlı satır arama (max sonuç sınırı ile).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use hermes_core::{RiskClass, Tool, ToolDefinition, ToolExecContext, ToolOutput};
use hermes_tools::DEFAULT_MAX_RESULT_CHARS;
use regex::Regex;
use serde_json::{Value, json};

use crate::common::{
    arg_str_required_non_empty, arg_u64_capped, clip_line, display_relative, to_anyhow,
};
use crate::fs_root::FsRoot;

/// Varsayılan eşleşme sınırı.
pub const DEFAULT_MAX_RESULTS: u64 = 50;
/// Eşleşme üst sınırı.
pub const MAX_RESULTS_CAP: u64 = 500;
/// Aramada okunacak en büyük dosya boyutu: 1 MiB.
pub const SEARCH_MAX_FILE_BYTES: u64 = 1_048_576;
/// Eşleşen satırların en fazla gösterilen karakteri.
const MATCH_LINE_CHARS: usize = 240;

/// `search` tool'u — salt okunur; binary görünümlü dosyaları atlar.
pub struct Search {
    root: Arc<FsRoot>,
}

impl Search {
    /// Allowlist köküyle oluştur.
    pub fn new(root: Arc<FsRoot>) -> Self {
        Self { root }
    }
}

#[async_trait]
impl Tool for Search {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "search".to_owned(),
            description: "Allowlist kökü altındaki metin dosyalarında regex arar; sonuçlar \
                 'yol:satır: içerik' biçiminde döner."
                .to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "description": "Rust regex kalıbı"},
                    "path": {"type": "string", "description": "Arama kök dizini (varsayılan '.')"},
                    "max_results": {"type": "integer", "description": "En fazla eşleşme (varsayılan 50, üst sınır 500)"}
                },
                "required": ["pattern"]
            }),
            risk_class: RiskClass::ReadOnly,
            read_only: true,
            timeout: Duration::from_secs(60),
            max_result_chars: DEFAULT_MAX_RESULT_CHARS,
        }
    }

    async fn execute(&self, input: Value, ctx: ToolExecContext) -> anyhow::Result<ToolOutput> {
        let pattern = arg_str_required_non_empty(&input, "pattern")?;
        let given = match input.get("path") {
            None | Some(Value::Null) => ".".to_owned(),
            Some(Value::String(value)) => value.clone(),
            Some(other) => anyhow::bail!("'path' alanı string olmalı, {other} geldi"),
        };
        let max_results =
            arg_u64_capped(&input, "max_results", DEFAULT_MAX_RESULTS, MAX_RESULTS_CAP)?;
        let regex = Regex::new(pattern)
            .map_err(|err| anyhow::anyhow!("geçersiz regex '{pattern}': {err}"))?;

        let absolute = self.root.resolve(&given).map_err(to_anyhow)?;
        // Var olmayan arama dizini açık hata olmalı (sessiz boş sonuç değil).
        let metadata = tokio::fs::metadata(&absolute).await.map_err(to_anyhow)?;
        if !metadata.is_dir() {
            anyhow::bail!("arama yolu bir dizin değil: {given}");
        }
        let files = collect_files(&absolute, &ctx)?;
        // Deterministik tarama sırası: kök göreli ada göre sırala.
        let mut files: Vec<(String, PathBuf)> = files
            .into_iter()
            .map(|path| (display_relative(&path, self.root.path()), path))
            .collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));

        let mut lines: Vec<String> = Vec::new();
        let mut match_count: u64 = 0;
        let mut limit_reached = false;

        'outer: for (relative, path) in files {
            if ctx.cancel.is_cancelled() {
                anyhow::bail!("çalıştırma iptal edildi");
            }
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.len() > SEARCH_MAX_FILE_BYTES {
                tracing::debug!(path = %path.display(), "büyük dosya aramada atlandı");
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if bytes.contains(&0) {
                continue; // binary görünümlü dosya
            }
            let text = String::from_utf8_lossy(&bytes);

            for (index, line) in text.lines().enumerate() {
                if regex.is_match(line) {
                    match_count += 1;
                    lines.push(format!(
                        "{relative}:{}: {}",
                        index + 1,
                        clip_line(line.trim(), MATCH_LINE_CHARS)
                    ));
                    if match_count >= max_results {
                        limit_reached = true;
                        break 'outer;
                    }
                }
            }
        }

        let text = if lines.is_empty() {
            format!("eşleşme yok: {pattern}")
        } else {
            lines.join("\n")
        };
        let relative = display_relative(&absolute, self.root.path());
        Ok(ToolOutput::Inline {
            text,
            value: Some(json!({
                "pattern": pattern,
                "path": relative,
                "matches": match_count,
                "limit_reached": limit_reached
            })),
        })
    }
}

/// Kök altındaki dosyaları toplayan basit symlink'siz gezinme.
/// (`walkdir` yerine std::fs: yerel link ortamı windows-sys zinciri istemediğinden.)
fn collect_files(start: &Path, ctx: &ToolExecContext) -> anyhow::Result<Vec<PathBuf>> {
    let mut queue: Vec<PathBuf> = vec![start.to_path_buf()];
    let mut files: Vec<PathBuf> = Vec::new();
    while let Some(dir) = queue.pop() {
        if ctx.cancel.is_cancelled() {
            anyhow::bail!("çalıştırma iptal edildi");
        }
        let Ok(reader) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in reader.flatten() {
            if ctx.cancel.is_cancelled() {
                anyhow::bail!("çalıştırma iptal edildi");
            }
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                queue.push(path);
            } else if file_type.is_file() {
                files.push(path);
            }
        }
    }
    Ok(files)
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
    async fn finds_matches_across_files() {
        let dir = TempDir::new();
        must(fs::create_dir(dir.path().join("src")));
        must(fs::write(
            dir.path().join("src/a.rs"),
            "fn main() {}\nlet hedef = 1;\n",
        ));
        must(fs::write(
            dir.path().join("not.txt"),
            "hedef burada\nbaşka satır\n",
        ));
        let tool = Search::new(Arc::new(must(FsRoot::new(dir.path()))));

        let output = must(tool.execute(json!({"pattern": "hedef"}), ctx()).await);
        match output {
            ToolOutput::Inline { text, value } => {
                assert!(text.contains("src/a.rs:2:"), "{text}");
                assert!(text.contains("not.txt:1:"), "{text}");
                let summary = match value {
                    Some(value) => value,
                    None => panic!("value bekleniyordu"),
                };
                assert_eq!(summary.get("matches"), Some(&json!(2)));
                assert_eq!(summary.get("limit_reached"), Some(&json!(false)));
            }
            other => panic!("Inline bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn respects_max_results_limit() {
        let dir = TempDir::new();
        let content = "vuruş\n".repeat(20);
        must(fs::write(dir.path().join("many.txt"), content));
        let tool = Search::new(Arc::new(must(FsRoot::new(dir.path()))));

        let output = must(
            tool.execute(json!({"pattern": "vuruş", "max_results": 5}), ctx())
                .await,
        );
        match output {
            ToolOutput::Inline { text, value } => {
                assert_eq!(text.lines().count(), 5);
                match value {
                    Some(value) => {
                        assert_eq!(value.get("matches"), Some(&json!(5)));
                        assert_eq!(value.get("limit_reached"), Some(&json!(true)));
                    }
                    None => panic!("value bekleniyordu"),
                }
            }
            other => panic!("Inline bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn invalid_regex_and_missing_paths_error() {
        let dir = TempDir::new();
        let tool = Search::new(Arc::new(must(FsRoot::new(dir.path()))));

        let bad_regex = tool.execute(json!({"pattern": "("}), ctx()).await;
        let err_text = match bad_regex {
            Err(err) => err.to_string(),
            Ok(_) => panic!("geçersiz regex hata olmalıydı"),
        };
        assert!(err_text.contains("geçersiz regex"), "{err_text}");

        let missing = tool
            .execute(json!({"pattern": "x", "path": "yok_dizin"}), ctx())
            .await;
        assert!(missing.is_err());
    }

    #[tokio::test]
    async fn binary_files_are_skipped() {
        let dir = TempDir::new();
        must(fs::write(dir.path().join("bin.dat"), [0u8, 1, 2, 3]));
        must(fs::write(dir.path().join("text.txt"), "normal\n"));
        let tool = Search::new(Arc::new(must(FsRoot::new(dir.path()))));

        let output = must(tool.execute(json!({"pattern": "."}), ctx()).await);
        match output {
            ToolOutput::Inline { text, .. } => {
                assert!(text.contains("text.txt"), "{text}");
                assert!(!text.contains("bin.dat"), "{text}");
            }
            other => panic!("Inline bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn subdirectories_are_searched() {
        let dir = TempDir::new();
        must(fs::create_dir_all(dir.path().join("derin/daha")));
        must(fs::write(
            dir.path().join("derin/daha/iç.rs"),
            "burada hedef var\n",
        ));
        let tool = Search::new(Arc::new(must(FsRoot::new(dir.path()))));

        let output = must(tool.execute(json!({"pattern": "hedef"}), ctx()).await);
        match output {
            ToolOutput::Inline { text, .. } => {
                assert!(text.contains("derin/daha/iç.rs:1:"), "{text}");
            }
            other => panic!("Inline bekleniyordu, geldi: {other:?}"),
        }
    }
}
