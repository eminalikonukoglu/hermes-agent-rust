//! hermes-state tip testleri: serde yuvarlama ve snapshot davranışı.
//!
//! Sözleşme veri tipleri (`Message`, `Usage`, …) `hermes-core`'dan gelir;
//! ayna modülü merge ile kaldırıldı (Ajan #21 entegrasyonu).

use hermes_core::{ContentBlock, MediaData, Message, MessageId, Role, StopReason, ToolCall, Usage};
use hermes_state::{SessionSnapshot, TurnRecord};

#[test]
fn snapshot_yaratma_ekleme_ilerletme() {
    let mut snapshot = SessionSnapshot::new("sess-1");
    assert_eq!(snapshot.session_id, "sess-1");
    assert_eq!(snapshot.turn_count, 0);
    assert!(snapshot.created_at > 0);
    assert_eq!(snapshot.created_at, snapshot.updated_at);

    snapshot.append_message(Message::user("merhaba"));
    assert_eq!(snapshot.messages.len(), 1);

    let once_updated = snapshot.updated_at;
    snapshot.advance_turn();
    assert_eq!(snapshot.turn_count, 1);
    assert!(snapshot.updated_at >= once_updated);
}

#[test]
fn snapshot_serde_yuvarlama() -> Result<(), serde_json::Error> {
    let mut snapshot = SessionSnapshot::new("sess-42");
    snapshot.append_message(Message::user("girdi"));
    snapshot.append_message(Message::assistant_text("yanıt"));
    snapshot.advance_turn();

    let encoded = serde_json::to_string(&snapshot)?;
    let decoded: SessionSnapshot = serde_json::from_str(&encoded)?;
    assert_eq!(decoded, snapshot);
    Ok(())
}

#[test]
fn turn_record_serde_yuvarlama() -> Result<(), serde_json::Error> {
    let record = TurnRecord::new(
        "sess-42:1",
        Message::user("girdi"),
        Message::assistant_text("yanıt"),
        Usage {
            input_tokens: 12,
            output_tokens: 34,
            cache_read_tokens: 5,
            cache_write_tokens: 6,
            ..Usage::default()
        },
    );

    let encoded = serde_json::to_string(&record)?;
    let decoded: TurnRecord = serde_json::from_str(&encoded)?;
    assert_eq!(decoded, record);
    assert_eq!(decoded.usage.total(), 46);
    Ok(())
}

#[test]
fn message_metin_blok_birlestirme() {
    let mut message = Message::new(Role::Assistant);
    message.content = vec![ContentBlock::text("bir"), ContentBlock::text("iki")];
    assert_eq!(message.text(), "biriki");
}

#[test]
fn tool_result_mesaaj_kurgusu() {
    let message = Message::tool_result("call_9", "sonuç metni");
    assert_eq!(message.role, Role::Tool);
    assert_eq!(message.tool_call_id.as_deref(), Some("call_9"));
    assert_eq!(message.text(), "sonuç metni");
}

#[test]
fn message_id_serde_dizge_olur() -> Result<(), serde_json::Error> {
    let id = MessageId::new();
    let encoded = serde_json::to_value(id)?;
    assert!(encoded.is_string());
    let decoded: MessageId = serde_json::from_value(encoded)?;
    assert_eq!(decoded, id);
    Ok(())
}

#[test]
fn content_block_etiket_biçimi() -> Result<(), serde_json::Error> {
    let text = serde_json::to_value(ContentBlock::text("x"))?;
    assert_eq!(text["type"], "text");
    assert_eq!(text["text"], "x");

    let image = serde_json::to_value(ContentBlock::Image {
        media_type: "image/png".to_owned(),
        data: MediaData::Base64 {
            data: "aGVsbG8=".to_owned(),
        },
    })?;
    assert_eq!(image["type"], "image");
    assert_eq!(image["media_type"], "image/png");
    assert_eq!(image["data"]["kind"], "base64");
    Ok(())
}

#[test]
fn tool_call_serde_yuvarlama() -> Result<(), serde_json::Error> {
    let tool_call = ToolCall::new("call_1", "search", r#"{"q":"hermes"}"#);
    let encoded = serde_json::to_value(tool_call.clone())?;
    let decoded: ToolCall = serde_json::from_value(encoded)?;
    assert_eq!(decoded, tool_call);
    Ok(())
}
#[test]
fn stop_reason_serde_yuvarlama() -> Result<(), serde_json::Error> {
    for reason in [
        StopReason::Stop,
        StopReason::ToolCalls,
        StopReason::Length,
        StopReason::ContentFilter,
    ] {
        let encoded = serde_json::to_value(reason)?;
        let decoded: StopReason = serde_json::from_value(encoded)?;
        assert_eq!(decoded, reason);
    }
    Ok(())
}

#[test]
fn snapshot_coklu_roll_serde_yuvarlama() -> Result<(), serde_json::Error> {
    // Tam turn halkası: user → assistant(tool_calls) → tool → assistant.
    // Roundtrip, tool çağrılı snapshot'ların da bozulmadan döndüğünü
    // kanıtlamalıdır.
    let mut snapshot = SessionSnapshot::new("sess-99");
    snapshot.append_message(Message::user("oku"));
    snapshot.append_message(Message::assistant_tool_calls(vec![ToolCall::new(
        "call_7",
        "read_file",
        r#"{"path":"README.md"}"#,
    )]));
    snapshot.append_message(Message::tool_result("call_7", "içerik"));
    snapshot.advance_turn();
    snapshot.append_message(Message::assistant_text("bitti"));
    snapshot.advance_turn();

    let encoded = serde_json::to_string(&snapshot)?;
    let decoded: SessionSnapshot = serde_json::from_str(&encoded)?;
    assert_eq!(decoded, snapshot);
    assert_eq!(decoded.messages.len(), 4);
    assert_eq!(decoded.turn_count, 2);
    Ok(())
}

#[test]
fn snapshot_json_alan_adlari_kalicilik_sekli_sabitler() -> Result<(), serde_json::Error> {
    // Kalıcılık wire şekli: SQLite/JSON deposu bu alan adlarına göre yazacak;
    // alan adı kayması sessiz veri kaybı olur. Şekli burada sabitliyoruz.
    let mut snapshot = SessionSnapshot::new("sess-7");
    snapshot.append_message(Message::user("merhaba"));
    let encoded = serde_json::to_value(&snapshot)?;
    assert_eq!(encoded["session_id"], "sess-7");
    assert!(encoded["messages"].is_array());
    assert_eq!(encoded["messages"][0]["role"], "user");
    assert!(encoded["turn_count"].is_u64());
    assert!(encoded["created_at"].is_u64());
    assert!(encoded["updated_at"].is_u64());
    let decoded: SessionSnapshot = serde_json::from_value(encoded)?;
    assert_eq!(decoded, snapshot);
    Ok(())
}

#[test]
fn turn_record_tam_usage_serde_yuvarlama() -> Result<(), serde_json::Error> {
    // Tüm usage alanları dolu kayıt: cache/reasoning family'leri roundtrip'te
    // sıfırlanmamalı (token muhasebesi kaymasın).
    let record = TurnRecord::new(
        "sess-42:3",
        Message::user("girdi"),
        Message::assistant_text("yanıt"),
        Usage {
            input_tokens: 100,
            output_tokens: 40,
            reasoning_tokens: 10,
            cache_read_tokens: 20,
            cache_write_tokens: 5,
        },
    );

    let encoded = serde_json::to_value(&record)?;
    assert_eq!(encoded["turn_id"], "sess-42:3");
    assert_eq!(encoded["usage"]["input_tokens"], 100);
    assert_eq!(encoded["usage"]["reasoning_tokens"], 10);
    assert_eq!(encoded["usage"]["cache_write_tokens"], 5);

    let decoded: TurnRecord = serde_json::from_value(encoded)?;
    assert_eq!(decoded, record);
    assert_eq!(decoded.usage.total(), 140);
    Ok(())
}

#[test]
fn snapshot_bos_transcript_bilinmeyen_alan_toleransli() -> Result<(), serde_json::Error> {
    // Boş snapshot roundtrip'i + ileriye dönük şema toleransı: depoya
    // sonradan eklenen alanlarla yazılan snapshot'lar yüklenmeye devam
    // etmelidir (serde varsayılan bilinmeyen alanı yok sayar).
    let snapshot = SessionSnapshot::new("sess-bos");
    let encoded = serde_json::to_string(&snapshot)?;
    let enriched = format!("{},\"gelecek_alan\":true}}", encoded.trim_end_matches('}'));
    let decoded: SessionSnapshot = serde_json::from_str(&enriched)?;
    assert_eq!(decoded, snapshot);
    assert!(decoded.messages.is_empty());
    Ok(())
}
