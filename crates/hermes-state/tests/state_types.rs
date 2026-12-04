//! hermes-state tip testleri: serde yuvarlama, snapshot davranışı ve sözleşme
//! aynasının biçim sözleşmeleri.

use hermes_state::contract::{
    ContentBlock, Message, MessageId, Role, StopReason, StreamEvent, ToolCall, Usage,
};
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
    snapshot.append_message(Message::assistant("yanıt"));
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
        Message::assistant("yanıt"),
        Usage {
            input: 12,
            output: 34,
            cache_read: 5,
            cache_write: 6,
        },
    );

    let encoded = serde_json::to_string(&record)?;
    let decoded: TurnRecord = serde_json::from_str(&encoded)?;
    assert_eq!(decoded, record);
    assert_eq!(decoded.usage.billed_total(), 46);
    Ok(())
}

#[test]
fn message_metin_blok_birlestirme() {
    let message = Message::new(
        Role::Assistant,
        vec![ContentBlock::text("bir"), ContentBlock::text("iki")],
    );
    assert_eq!(message.text(), "bir\niki");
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
        data: "aGVsbG8=".to_owned(),
    })?;
    assert_eq!(image["type"], "image");
    assert_eq!(image["media_type"], "image/png");
    Ok(())
}

#[test]
fn stream_event_serde_yuvarlama() -> Result<(), serde_json::Error> {
    let events = vec![
        StreamEvent::MessageStart {
            model: "fake-model".to_owned(),
        },
        StreamEvent::TextDelta {
            delta: "sel".to_owned(),
        },
        StreamEvent::ToolCallDelta {
            index: 0,
            id: Some("call_1".to_owned()),
            name: Some("search".to_owned()),
            arguments_delta: "{\"q\":".to_owned(),
        },
        StreamEvent::MessageEnd {
            usage: Usage::default(),
            stop_reason: StopReason::ToolUse,
        },
        StreamEvent::Error {
            message: "kesildi".to_owned(),
        },
    ];

    for event in events {
        let encoded = serde_json::to_value(&event)?;
        let decoded: StreamEvent = serde_json::from_value(encoded)?;
        assert_eq!(decoded, event);
    }

    let tool_call = ToolCall {
        id: "call_1".to_owned(),
        name: "search".to_owned(),
        arguments: serde_json::json!({ "q": "hermes" }),
    };
    let encoded = serde_json::to_value(&tool_call)?;
    let decoded: ToolCall = serde_json::from_value(encoded)?;
    assert_eq!(decoded, tool_call);
    Ok(())
}

#[test]
fn stop_reason_serde_yuvarlama() -> Result<(), serde_json::Error> {
    for reason in [
        StopReason::EndTurn,
        StopReason::ToolUse,
        StopReason::MaxTokens,
        StopReason::Refusal,
        StopReason::Other("unknown".to_owned()),
    ] {
        let encoded = serde_json::to_value(&reason)?;
        let decoded: StopReason = serde_json::from_value(encoded)?;
        assert_eq!(decoded, reason);
    }
    Ok(())
}
