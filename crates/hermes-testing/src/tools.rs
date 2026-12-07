//! [`ToolRuntime`] sahtesi: çağrı kaydı + script'lenmiş [`ToolOutput`].
//!
//! `hermes-agent` testlerindeki `RecordingTools` sahtesinin genelleştirilmiş
//! hali: her çağrının adı/id/argümanları (ve exec bağlamı) kaydedilir,
//! sonuçlar istek sırasıyla ve uzunluk birebir döner (strict alternation
//! sözleşmesi). Script tükendiğinde sessiz başarı YOK — deterministik
//! `"<tool> çalıştı"` metni döner ve kayıt bozulmaz.

use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;

use hermes_agent::ports::{ToolCallResult, ToolRuntime};
use hermes_core::{ToolCall, ToolExecContext, ToolOutput};

use crate::lock_guard;

/// Kayıtlı tek tool çağrısı: ad + girdi + yürütme bağlamı özeti.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedToolCall {
    /// Provider tool-call kimliği (`call.id`).
    pub id: String,
    /// Tool adı (`call.name`).
    pub name: String,
    /// Ham argüman metni (`call.arguments`, JSON).
    pub arguments: String,
    /// Yürütme bağlamından gelen session korelasyonu (varsa).
    pub session_id: Option<String>,
    /// Yürütme bağlamından gelen turn korelasyonu (varsa).
    pub turn_id: Option<String>,
}

/// Kayıt tutan + script'li çıktı döndüren tool scheduler sahtesi.
///
/// - [`RecordingToolRuntime::new`]: script sırayla çağrı başına bir
///   [`ToolOutput`] tüketir; bittiğinde `"<tool> çalıştı"` yedek metni.
/// - [`RecordingToolRuntime::calls`]: kayıtlı çağrılar istek sırasıyla.
#[derive(Debug, Default)]
pub struct RecordingToolRuntime {
    script: Mutex<VecDeque<ToolOutput>>,
    calls: Mutex<Vec<RecordedToolCall>>,
}

impl RecordingToolRuntime {
    /// Script'lenmiş runtime kurar: her çağrı bir `ToolOutput` tüketir;
    /// aynı batch içindeki birden çok çağrı script'i sırayla böleşir.
    #[must_use]
    pub fn new(script: Vec<ToolOutput>) -> Self {
        Self {
            script: Mutex::new(script.into()),
            calls: Mutex::new(Vec::new()),
        }
    }

    /// Kayıtlı çağrılar istek sırasıyla (kopya; idempotent test doğrulaması).
    #[must_use]
    pub fn calls(&self) -> Vec<RecordedToolCall> {
        lock_guard(&self.calls).clone()
    }

    fn next_output(&self, call: &ToolCall) -> ToolOutput {
        let next = lock_guard(&self.script).pop_front();
        next.unwrap_or_else(|| {
            // Deterministik yedek: script bitse de çağrı çalışmış gibi
            // görünür; "sessiz hata" olmaz (agent loop'u tool bekler).
            ToolOutput::ok_text(format!("{} çalıştı", call.name))
        })
    }
}

/// [`ToolOutput`]'u transcript metnine çevirir (agent loop'unun
/// `output_text` kuralının sahte karşılığı).
///
/// - [`ToolOutput::Ok`]: JSON string değeri çıplak metin olarak; diğer
///   değerler kompakt JSON serileştirmesiyle.
/// - [`ToolOutput::Err`]/[`ToolOutput::Skipped`]/[`ToolOutput::Denied`]:
///   model dostu `hata:/atlandı:/reddedildi:` önekli metin.
#[must_use]
pub fn tool_output_text(output: &ToolOutput) -> String {
    match output {
        ToolOutput::Ok(value) => match value.as_str() {
            Some(text) => text.to_owned(),
            None => value.to_string(),
        },
        ToolOutput::Err(message) => format!("hata: {message}"),
        ToolOutput::Skipped(message) => format!("atlandı: {message}"),
        ToolOutput::Denied(message) => format!("reddedildi: {message}"),
    }
}

#[async_trait]
impl ToolRuntime for RecordingToolRuntime {
    async fn execute_calls(
        &self,
        calls: Vec<ToolCall>,
        ctx: ToolExecContext,
    ) -> anyhow::Result<Vec<ToolCallResult>> {
        // Sözleşme: sonuç sırası/uzunluğu istekle birebir (strict
        // alternation). Kayıt, yürütme öncesi yapılır ki testler
        // çağrımayı doğrulayabilsin.
        let recorded: Vec<RecordedToolCall> = calls
            .iter()
            .map(|call| RecordedToolCall {
                id: call.id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
                session_id: ctx.session_id.clone(),
                turn_id: ctx.turn_id.clone(),
            })
            .collect();
        lock_guard(&self.calls).extend(recorded);

        let results = calls
            .into_iter()
            .map(|call| {
                let output = self.next_output(&call);
                ToolCallResult {
                    is_error: !output.is_success(),
                    output_text: tool_output_text(&output),
                    call,
                }
            })
            .collect();
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn call(id: &str, name: &str, arguments: &str) -> ToolCall {
        ToolCall::new(id, name, arguments)
    }

    #[tokio::test]
    async fn scripted_outputs_render_in_request_order() {
        let runtime = RecordingToolRuntime::new(vec![
            ToolOutput::ok_json(serde_json::json!({"answer": 42})),
            ToolOutput::Err("dosya yok".into()),
        ]);

        let results = runtime
            .execute_calls(
                vec![
                    call("a", "read_file", r#"{"path":"x"}"#),
                    call("b", "emit", "{}"),
                ],
                ToolExecContext::default(),
            )
            .await
            .unwrap();

        assert_eq!(results.len(), 2);
        assert_eq!(results[0].call.id, "a");
        // JSON değeri (string değil) kompakt serileştirmeyle metne geçer.
        assert_eq!(results[0].output_text, r#"{"answer":42}"#);
        assert!(!results[0].is_error);
        assert_eq!(results[1].call.id, "b");
        assert!(results[1].is_error);
        assert_eq!(results[1].output_text, "hata: dosya yok");

        let recorded = runtime.calls();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].name, "read_file");
        assert_eq!(recorded[0].arguments, r#"{"path":"x"}"#);
        assert_eq!(recorded[1].name, "emit");
    }

    #[tokio::test]
    async fn script_exhaustion_falls_back_to_deterministic_text() {
        let runtime = RecordingToolRuntime::new(Vec::new());

        let results = runtime
            .execute_calls(
                vec![
                    call("c1", "echo", "{}"),
                    call("c2", "search", r#"{"q":"hermes"}"#),
                ],
                ToolExecContext::default(),
            )
            .await
            .unwrap();

        // Yedek çıktı: "<tool> çalıştı" — sessiz başarı yalanı yok.
        assert_eq!(results[0].output_text, "echo çalıştı");
        assert!(!results[0].is_error);
        assert_eq!(results[1].output_text, "search çalıştı");
        assert_eq!(runtime.calls().len(), 2);
    }

    #[tokio::test]
    async fn batch_results_preserve_request_order() {
        let runtime = RecordingToolRuntime::new(vec![ToolOutput::Skipped("bağımlılık".into())]);

        let results = runtime
            .execute_calls(
                vec![
                    call("1", "first", "{}"),
                    call("2", "second", "{}"),
                    call("3", "third", "{}"),
                ],
                ToolExecContext::default(),
            )
            .await
            .unwrap();

        // Sadece ilk çağrı script'i tüketir; kalanlar yedeğe düşer.
        assert_eq!(
            results
                .iter()
                .map(|result| result.call.id.as_str())
                .collect::<Vec<_>>(),
            vec!["1", "2", "3"]
        );
        assert_eq!(results[0].output_text, "atlandı: bağımlılık");
        assert!(results[0].is_error);
        assert_eq!(results[1].output_text, "second çalıştı");
        assert_eq!(results[2].output_text, "third çalıştı");
    }

    #[tokio::test]
    async fn exec_context_ids_are_recorded() {
        let runtime = RecordingToolRuntime::new(Vec::new());
        let ctx = ToolExecContext {
            session_id: Some("sess-7".to_owned()),
            turn_id: Some("sess-7:2".to_owned()),
            ..ToolExecContext::default()
        };

        runtime
            .execute_calls(vec![call("z", "echo", "{}")], ctx)
            .await
            .unwrap();

        let recorded = runtime.calls();
        assert_eq!(recorded[0].session_id.as_deref(), Some("sess-7"));
        assert_eq!(recorded[0].turn_id.as_deref(), Some("sess-7:2"));
        assert_eq!(recorded[0].id, "z");
    }

    #[test]
    fn tool_output_text_renders_variants() {
        assert_eq!(
            tool_output_text(&ToolOutput::ok_text("düz metin")),
            "düz metin"
        );
        assert_eq!(tool_output_text(&ToolOutput::Err("x".into())), "hata: x");
        assert_eq!(
            tool_output_text(&ToolOutput::Skipped("y".into())),
            "atlandı: y"
        );
        assert_eq!(
            tool_output_text(&ToolOutput::Denied("z".into())),
            "reddedildi: z"
        );
    }
}
