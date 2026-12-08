//! Senaryo 4 — 1000 session persistence profili (PLAN §13 "1.000 session,
//! persistence testi"; PLAN §13 kuralı: "özellikle p50, p95 ve p99 latency
//! değerlerini raporla. Sadece ortalama süreyi yayınlama.").
//!
//! Yük biçimi:
//! * Toplu kayıt: 1.000 session açılışı + session başına 4 mesaj
//!   (user/assistant/user/assistant — tool çağrısı içeren 3. mesaj) = 4.000
//!   append.
//! * Toplu okuma: 1.000 tam transcript yüklemesi + 1 liste.
//!
//! Dürüstlük etiketi: **debug profili** (opt-level 0, test ikilisi).
//! Mutlak değerler karşılaştırma için DEĞİLDİR; sürüm sürüme regresyon
//! izleme taban çizgisidir. Yakalanan JSON
//! `tests/data/scenario4-persistence-debug.json` altında sürümlenir.
//!
//! Çalışma zamanı: tek koşum ~10-40 sn (debug, disk-based WAL).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Instant;

use hermes_storage::{MessageInput, SessionRepo as _, Storage, StorageConfig};

const SESSIONS: usize = 1_000;
const MSGS_PER_SESSION: usize = 4;

/// En yakın-sıra yüzdelik (µs).
fn percentile_us(samples: &[u128], pct: f64) -> u64 {
    let mut sorted: Vec<u128> = samples.to_vec();
    sorted.sort_unstable();
    let rank = ((pct / 100.0) * sorted.len() as f64).ceil() as usize;
    let idx = rank.clamp(1, sorted.len()) - 1;
    u64::try_from(sorted[idx]).unwrap_or(u64::MAX)
}

fn mean_us(samples: &[u128]) -> u64 {
    if samples.is_empty() {
        return 0;
    }
    let total: u128 = samples.iter().sum();
    (total / samples.len() as u128) as u64
}

/// 3. mesaj tool çağrısı taşır (korelasyon kimliği + index yükü).
fn message(index: usize) -> MessageInput {
    let mut message = match index % 2 {
        0 => MessageInput::new(
            "user",
            serde_json::json!([
                {"type": "text", "text": format!("kullanıcı mesajı #{index} — senaryo 4 yük koşumu")}
            ]),
        ),
        _ => MessageInput::new(
            "assistant",
            serde_json::json!([
                {"type": "text", "text": format!("asistan yanıtı #{index} — kalıcılık profili")}
            ]),
        ),
    };
    if index == 2 {
        message.tool_calls = Some(serde_json::json!([
            {"id": "call-prof", "name": "read_file", "arguments": "{\"path\":\"x\"}"}
        ]));
        message.tool_call_id = Some("call-prof".to_owned());
    }
    message
}

#[tokio::test]
async fn scenario4_thousand_session_persistence_profile() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("scenario4.db");
    let storage = Storage::open_sync(StorageConfig::new(&db)).unwrap();
    let sessions = storage.sessions();

    // --- Toplu kayıt: session açılışları ---
    let mut create_lat: Vec<u128> = Vec::with_capacity(SESSIONS);
    let create_start = Instant::now();
    for s in 0..SESSIONS {
        let id = format!("sess-{s:04}");
        let t0 = Instant::now();
        sessions
            .create_session(&id, &serde_json::json!({"kind": "profile", "n": s}))
            .await
            .unwrap();
        create_lat.push(t0.elapsed().as_micros());
    }
    let create_total = create_start.elapsed();

    // --- Toplu kayıt: mesaj append'leri ---
    let mut append_lat: Vec<u128> = Vec::with_capacity(SESSIONS * MSGS_PER_SESSION);
    let append_start = Instant::now();
    for s in 0..SESSIONS {
        let id = format!("sess-{s:04}");
        for m in 0..MSGS_PER_SESSION {
            let t0 = Instant::now();
            sessions.append_message(&id, &message(m)).await.unwrap();
            append_lat.push(t0.elapsed().as_micros());
        }
    }
    let append_total = append_start.elapsed();

    // --- Toplu okuma: tam transcript yüklemeleri ---
    let mut load_lat: Vec<u128> = Vec::with_capacity(SESSIONS);
    let load_start = Instant::now();
    for s in 0..SESSIONS {
        let id = format!("sess-{s:04}");
        let t0 = Instant::now();
        let loaded = sessions.load_messages(&id, 0).await.unwrap();
        load_lat.push(t0.elapsed().as_micros());
        if s == 0 {
            assert_eq!(loaded.len(), MSGS_PER_SESSION);
        }
    }
    let load_total = load_start.elapsed();

    // --- Liste: tüm session'lar ---
    let list_start = Instant::now();
    let listed = sessions.list_sessions().await.unwrap();
    let list_total = list_start.elapsed();
    assert_eq!(listed.len(), SESSIONS, "tüm session'lar listelenmeli");

    // --- Bütünlük doğrulaması (profille birlikte) ---
    // seq dizisi her session'da boşluksuz.
    let probe = sessions.load_messages("sess-0420", 0).await.unwrap();
    let seqs: Vec<i64> = probe.iter().map(|m| m.seq).collect();
    assert_eq!(seqs, (1..=MSGS_PER_SESSION as i64).collect::<Vec<i64>>());
    // tool korelasyonu korunuyor.
    assert_eq!(probe[2].tool_call_id.as_deref(), Some("call-prof"));

    // --- Rapor (stdout; yakalanıp tests/data altına sürümlenir) ---
    println!(
        "PROFILE_JSON {}",
        serde_json::json!({
            "scenario": "senaryo-4-1000-session-persistence",
            "profile": "debug",
            "date": "2026-12-08",
            "workload": {
                "sessions": SESSIONS,
                "msgs_per_session": MSGS_PER_SESSION,
                "appends": SESSIONS * MSGS_PER_SESSION
            },
            "create": {
                "total_ms": create_total.as_millis() as u64,
                "p50_us": percentile_us(&create_lat, 50.0),
                "p95_us": percentile_us(&create_lat, 95.0),
                "p99_us": percentile_us(&create_lat, 99.0),
                "mean_us": mean_us(&create_lat)
            },
            "append": {
                "total_ms": append_total.as_millis() as u64,
                "p50_us": percentile_us(&append_lat, 50.0),
                "p95_us": percentile_us(&append_lat, 95.0),
                "p99_us": percentile_us(&append_lat, 99.0),
                "mean_us": mean_us(&append_lat)
            },
            "load": {
                "total_ms": load_total.as_millis() as u64,
                "p50_us": percentile_us(&load_lat, 50.0),
                "p95_us": percentile_us(&load_lat, 95.0),
                "p99_us": percentile_us(&load_lat, 99.0),
                "mean_us": mean_us(&load_lat)
            },
            "list_sessions_ms": list_total.as_millis() as u64,
            "listed_sessions": listed.len()
        })
    );
}
