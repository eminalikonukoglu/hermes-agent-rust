//! hermes-memory entegrasyon testleri — hepsi offline, bellek-içi SQLite
//! (`:memory:`) üzerinde:
//!
//! * L1 ring davranışı (kapasite eviction, sıra, drain),
//! * L2 kaydet/ara (FTS5 match), erişim damgası, retire,
//! * L3 entity dedupe/önem pekişmesi, fact/triple yazımı,
//! * hibrit retrieval skor sıralaması (deterministik fixture),
//! * decay: azalan skor + decay pass arşivlemesi,
//! * approval gate: reddi, onay akışı, doğrulanmış kaynağın bypass'ı,
//! * provenance: geçersiz yazımların engellenmesi, unverified etiketi.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use hermes_memory::{
    ApprovalPolicy, Confidence, ConfidenceTier, EpisodeStore, MemoryConfig, MemoryEngine, MemoryId,
    MemorySource, MemoryStatus, NewEpisode, NewProvenance, Provenance, SemanticIntent,
    SemanticStore, WorkingItem, WorkingMemory,
};

/// Gün → milisaniye yardımcısı (test damgaları için).
const DAY_MS: i64 = 86_400_000;

/// Varsayılan yapılandırmayla bellek-içi engine.
fn engine() -> MemoryEngine {
    MemoryEngine::open_in_memory(MemoryConfig::default_profile()).unwrap()
}

/// RequireApproval politikalı engine.
fn gated_engine() -> MemoryEngine {
    MemoryEngine::open_in_memory(MemoryConfig {
        approval: ApprovalPolicy::RequireApproval,
        ..MemoryConfig::default_profile()
    })
    .unwrap()
}

/// Kullanıcı beyanı provenance'ı (doğrulanmış).
fn user_prov(session: &str, turn: i64) -> Provenance {
    Provenance {
        source: MemorySource::UserStated {
            author: "ali".to_owned(),
        },
        confidence: Confidence {
            tier: ConfidenceTier::Verified,
            score: 1.0,
        },
        session_id: Some(session.to_owned()),
        turn: Some(turn),
    }
}

/// Agent çıkarımı provenance'ı (doğrulanmamış).
fn inference_prov(session: &str, turn: i64) -> Provenance {
    Provenance {
        source: MemorySource::AgentInference {
            model: "test-model".to_owned(),
        },
        confidence: Confidence {
            tier: ConfidenceTier::Inferred,
            score: 0.4,
        },
        session_id: Some(session.to_owned()),
        turn: Some(turn),
    }
}

/// Tool gözlemi provenance'ı (gözlenmiş).
fn tool_prov(session: &str, turn: i64) -> Provenance {
    Provenance {
        source: MemorySource::ToolObservation {
            tool: "read_file".to_owned(),
        },
        confidence: Confidence {
            tier: ConfidenceTier::Observed,
            score: 0.7,
        },
        session_id: Some(session.to_owned()),
        turn: Some(turn),
    }
}

// ---------------------------------------------------------------------------
// L1 — Working Memory ring davranışı
// ---------------------------------------------------------------------------

#[tokio::test]
async fn l1_ring_evicts_oldest_at_capacity() {
    let memory = WorkingMemory::new(3);
    for turn in 1..=3 {
        memory
            .push(WorkingItem {
                turn,
                session_id: "s".to_owned(),
                text: format!("t{turn}"),
            })
            .await;
    }

    let evicted = memory
        .push(WorkingItem {
            turn: 4,
            session_id: "s".to_owned(),
            text: "t4".to_owned(),
        })
        .await;

    assert_eq!(evicted.map(|item| item.turn), Some(1));
    assert_eq!(memory.len().await, 3);
}

#[tokio::test]
async fn l1_recent_returns_newest_first() {
    let memory = WorkingMemory::new(4);
    for turn in 1..=3 {
        memory
            .push(WorkingItem {
                turn,
                session_id: "s".to_owned(),
                text: format!("t{turn}"),
            })
            .await;
    }
    let recent = memory.recent(2).await;
    assert_eq!([recent[0].turn, recent[1].turn], [3, 2]);
}

#[tokio::test]
async fn l1_drain_flushes_in_fifo_order() {
    let memory = WorkingMemory::new(2);
    for turn in 1..=2 {
        memory
            .push(WorkingItem {
                turn,
                session_id: "s".to_owned(),
                text: "x".to_owned(),
            })
            .await;
    }
    let drained = memory.drain().await;
    assert_eq!([drained[0].turn, drained[1].turn], [1, 2]);
    assert!(memory.is_empty().await);
}

// ---------------------------------------------------------------------------
// L2 — Episodic: kaydet/ara (FTS5)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn l2_append_and_get_roundtrip() {
    let engine = engine();
    let episode = engine
        .record_episode(NewEpisode::new(
            NewProvenance::new(user_prov("s1", 1)),
            "Hermes deploy pipeline çarşamba günü çalışıyor",
        ))
        .await
        .unwrap();

    assert_eq!(episode.status, MemoryStatus::Active);
    assert!(
        episode.is_verified_like(),
        "kullanıcı beyanı doğrulanmış sayılır"
    );

    let loaded = engine.episodes().get(&episode.id).await.unwrap().unwrap();
    assert_eq!(loaded.content, episode.content);
    assert_eq!(loaded.provenance, user_prov("s1", 1));
    assert_eq!(loaded.lifecycle.created_at, episode.lifecycle.created_at);
}

#[tokio::test]
async fn l2_fts_matches_keyword() {
    let engine = engine();
    engine
        .record_episode(NewEpisode::new(
            NewProvenance::new(user_prov("s1", 1)),
            "kırmızı araba garajda park edildi",
        ))
        .await
        .unwrap();
    engine
        .record_episode(NewEpisode::new(
            NewProvenance::new(user_prov("s1", 2)),
            "mavi bisiklet tamirde",
        ))
        .await
        .unwrap();

    let hits = engine.episodes().keyword_search("araba", 5).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].body.contains("kırmızı"));
    // bm25 normalize eğrisinin 0..1 aralığında kaldığı görülür.
    assert!(hermes_memory::retrieval::normalize_bm25(hits[0].bm25) > 0.0);

    let misses = engine
        .episodes()
        .keyword_search("helikopter", 5)
        .await
        .unwrap();
    assert!(misses.is_empty());
}

#[tokio::test]
async fn l2_fts_rejects_injection_shaped_query() {
    let engine = engine();
    engine
        .record_episode(NewEpisode::new(
            NewProvenance::new(user_prov("s1", 1)),
            "not defteri",
        ))
        .await
        .unwrap();

    // FTS5 sözdizimi enjeksiyonu: token'lara bölünüp tırnaklandığı için
    // sorgu hatası üretmez, boş sonuç döner.
    let hits = engine
        .episodes()
        .keyword_search("\" AND (SELECT 1) --", 5)
        .await
        .unwrap();
    assert!(hits.is_empty());
}

#[tokio::test]
async fn l2_retired_episode_leaves_keyword_channel() {
    let engine = engine();
    let episode = engine
        .record_episode(NewEpisode::new(
            NewProvenance::new(user_prov("s1", 1)),
            "geçici bilgi",
        ))
        .await
        .unwrap();

    engine.retire_episode(&episode.id).await.unwrap();
    let hits = engine.episodes().keyword_search("geçici", 5).await.unwrap();
    assert!(hits.is_empty());

    let unknown = engine
        .episodes()
        .set_status(&MemoryId::new(), MemoryStatus::Archived, 0)
        .await;
    assert!(matches!(
        unknown,
        Err(hermes_memory::MemoryError::NotFound(_))
    ));
}

#[tokio::test]
async fn l2_touch_bumps_access_count() {
    let engine = engine();
    let episode = engine
        .record_episode(NewEpisode::new(
            NewProvenance::new(user_prov("s1", 1)),
            "erişilecek kayıt",
        ))
        .await
        .unwrap();

    engine.episodes().touch(&episode.id, 5_000).await.unwrap();
    let loaded = engine.episodes().get(&episode.id).await.unwrap().unwrap();
    assert_eq!(loaded.lifecycle.access_count, 1);
    assert_eq!(loaded.lifecycle.last_accessed_at, 5_000);
}

// ---------------------------------------------------------------------------
// L3 — Semantic: entity/fact/triple
// ---------------------------------------------------------------------------

#[tokio::test]
async fn l3_entity_dedups_and_reinforces_importance() {
    let engine = engine();
    let first = engine
        .write_semantic(
            SemanticIntent::Entity {
                kind: "person".to_owned(),
                name: "Ayşe".to_owned(),
            },
            NewProvenance::new(user_prov("s1", 1)).with_importance(0.6),
        )
        .await
        .unwrap();
    // Normalize ("  ayşe " == "ayşe") ikinci yazımı aynı varlığa bağlar.
    let second = engine
        .write_semantic(
            SemanticIntent::Entity {
                kind: "person".to_owned(),
                name: "  ayşe ".to_owned(),
            },
            NewProvenance::new(user_prov("s1", 2)).with_importance(0.9),
        )
        .await
        .unwrap();

    assert_eq!(first, second, "dedup aynı varlığı döner");

    let entity = engine
        .semantic()
        .entity_by_name("person", "Ayşe")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first_entity_id(&first), entity.id);
    assert_eq!(entity.importance, 0.9, "önem pekişir (max)");
}

fn first_entity_id(outcome: &hermes_memory::SemanticWriteOutcome) -> hermes_memory::EntityId {
    match outcome {
        hermes_memory::SemanticWriteOutcome::Entity(id) => *id,
        _ => panic!("entity bekleniyordu"),
    }
}

#[tokio::test]
async fn l3_fact_written_through_engine_gate() {
    let engine = engine();
    let outcome = engine
        .write_semantic(
            SemanticIntent::Fact {
                entity_kind: "person".to_owned(),
                entity_name: "Ayşe".to_owned(),
                content: "Ayşe Rust öğreniyor".to_owned(),
            },
            NewProvenance::new(user_prov("s1", 3)),
        )
        .await
        .unwrap();

    let hermes_memory::SemanticWriteOutcome::Fact(fact_id) = outcome else {
        panic!("fact bekleniyordu");
    };

    let fact = engine.semantic().fact(&fact_id).await.unwrap().unwrap();
    assert_eq!(fact.content, "Ayşe Rust öğreniyor");
    assert_eq!(fact.status, MemoryStatus::Active);

    let entity = engine
        .semantic()
        .entity_by_name("person", "Ayşe")
        .await
        .unwrap()
        .unwrap();
    let facts = engine.semantic().facts_of(&entity.id, 10).await.unwrap();
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].id, fact.id);
}

#[tokio::test]
async fn l3_triple_creates_entities_and_relation() {
    let engine = engine();
    let outcome = engine
        .write_semantic(
            SemanticIntent::Triple {
                subject_kind: "person".to_owned(),
                subject_name: "Ali".to_owned(),
                predicate: "works_on".to_owned(),
                object_kind: "project".to_owned(),
                object_name: "hermes-rust".to_owned(),
            },
            NewProvenance::new(user_prov("s1", 4)),
        )
        .await
        .unwrap();

    let hermes_memory::SemanticWriteOutcome::Relation(relation_id) = outcome else {
        panic!("relation bekleniyordu");
    };

    let ali = engine
        .semantic()
        .entity_by_name("person", "Ali")
        .await
        .unwrap()
        .unwrap();
    let hermes = engine
        .semantic()
        .entity_by_name("project", "hermes-rust")
        .await
        .unwrap()
        .unwrap();

    let relations = engine.semantic().relations_of(&ali.id, 10).await.unwrap();
    assert_eq!(relations.len(), 1);
    assert_eq!(relations[0].id, relation_id);
    assert_eq!(relations[0].predicate, "works_on");
    assert_eq!(relations[0].object, hermes.id);

    // Nesne yönünden de bulunur (her iki yön tek sorguda).
    let reverse = engine
        .semantic()
        .relations_of(&hermes.id, 10)
        .await
        .unwrap();
    assert_eq!(reverse.len(), 1);
}

#[tokio::test]
async fn l3_fact_fts_search_works() {
    let engine = engine();
    engine
        .write_semantic(
            SemanticIntent::Fact {
                entity_kind: "project".to_owned(),
                entity_name: "hermes-rust".to_owned(),
                content: "workspace otuz dört crate'ten oluşuyor".to_owned(),
            },
            NewProvenance::new(user_prov("s1", 5)),
        )
        .await
        .unwrap();

    let hits = engine
        .semantic()
        .keyword_search("workspace crate", 5)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
}

// ---------------------------------------------------------------------------
// Provenance — yanlış-provenance'lı yazım engellenir
// ---------------------------------------------------------------------------

#[tokio::test]
async fn provenance_rejects_score_out_of_range() {
    let engine = engine();
    let mut prov = user_prov("s1", 1);
    prov.confidence.score = 1.4;

    let err = engine
        .record_episode(NewEpisode::new(NewProvenance::new(prov), "içerik"))
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        hermes_memory::MemoryError::InvalidProvenance(_)
    ));
}

#[tokio::test]
async fn provenance_rejects_empty_tool_identity() {
    let engine = engine();
    let mut prov = tool_prov("s1", 1);
    if let MemorySource::ToolObservation { tool } = &mut prov.source {
        *tool = "   ".to_owned();
    }

    let err = engine
        .record_episode(NewEpisode::new(NewProvenance::new(prov), "içerik"))
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        hermes_memory::MemoryError::InvalidProvenance(_)
    ));
}

#[tokio::test]
async fn provenance_rejects_inference_marked_verified() {
    let engine = engine();
    let mut prov = inference_prov("s1", 1);
    prov.confidence.tier = ConfidenceTier::Verified;

    let err = engine
        .write_semantic(
            SemanticIntent::Entity {
                kind: "concept".to_owned(),
                name: "yarım doğruluk".to_owned(),
            },
            NewProvenance::new(prov),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        hermes_memory::MemoryError::InvalidProvenance(_)
    ));
    assert_eq!(engine.gate().pending_count(), 0);
}

// ---------------------------------------------------------------------------
// Retrieval — hibrit füzyon (deterministik)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn retrieval_marks_inference_unverified() {
    let engine = engine();
    engine
        .write_semantic(
            SemanticIntent::Fact {
                entity_kind: "concept".to_owned(),
                entity_name: "cache".to_owned(),
                content: "prompt cache api maliyetini düşürür".to_owned(),
            },
            NewProvenance::new(inference_prov("s1", 1)),
        )
        .await
        .unwrap();

    let hits = engine.retrieve("prompt cache", 5).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].unverified, "çıkarım unverified işaretlenir");
    assert!(hits[0].provenance_summary.starts_with("agent_inference"));

    // Inference fact Candidate olarak yaşar (M-1): Active değil.
    let fact = engine
        .semantic()
        .facts_by_status(MemoryStatus::Candidate, 10)
        .await
        .unwrap();
    assert_eq!(fact.len(), 1);
}

#[tokio::test]
async fn retrieval_marks_user_stated_verified() {
    let engine = engine();
    engine
        .record_episode(NewEpisode::new(
            NewProvenance::new(user_prov("s1", 1)),
            "deploy pipeline çarşamba",
        ))
        .await
        .unwrap();

    let hits = engine.retrieve("deploy pipeline", 5).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert!(!hits[0].unverified);
    assert!(hits[0].provenance_summary.starts_with("user_stated"));
}

#[tokio::test]
async fn hybrid_ranks_keyword_match_above_non_match() {
    let engine = engine();
    let now = 100 * DAY_MS;

    // Eşleşen ve eşleşmeyen adaylar aynı anda yazılır (recency eşitlenir).
    engine
        .record_episode(backdated_episode(
            user_prov("s1", 1),
            "sqlite fts5 keyword kanalı sunar",
            now,
        ))
        .await
        .unwrap();
    engine
        .record_episode(backdated_episode(
            tool_prov("s1", 2),
            "bağlantısız konu: hava durumu raporu",
            now,
        ))
        .await
        .unwrap();

    let hits = engine.retrieve_at("sqlite fts5", 5, now).await.unwrap();
    assert_eq!(hits.len(), 2);
    assert!(
        hits[0].content.contains("sqlite"),
        "keyword eşleşmesi önce gelmeli: {:?}",
        hits[0].content
    );
    assert!(hits[0].score > hits[1].score);
}

/// Geri-damgalı episode taslağı (deterministik retrieve_at fixture'ı).
fn backdated_episode(prov: Provenance, content: &str, created_at: i64) -> NewEpisode {
    NewEpisode {
        meta: NewProvenance::new(prov).backdated(created_at),
        content: content.to_owned(),
        expires_at: None,
    }
}

#[tokio::test]
async fn hybrid_includes_recent_non_keyword_records() {
    let engine = engine();
    let now = 50 * DAY_MS;
    engine
        .record_episode(backdated_episode(
            user_prov("s1", 1),
            "benzersiz görüş: kışa hazırlık",
            now,
        ))
        .await
        .unwrap();

    // Sorgu hiçbir token'a uymasa da recency kanalı kaydı getirir.
    let hits = engine.retrieve_at("xdywq", 5, now).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].content.contains("kışa"));
}

#[tokio::test]
async fn retrieval_touch_reinforces_access() {
    let engine = engine();
    let episode = engine
        .record_episode(NewEpisode::new(
            NewProvenance::new(user_prov("s1", 1)),
            "pekiştirilecek kayıt",
        ))
        .await
        .unwrap();
    assert_eq!(episode.lifecycle.access_count, 0);

    engine.retrieve("pekiştirilecek", 5).await.unwrap();
    let loaded = engine.episodes().get(&episode.id).await.unwrap().unwrap();
    assert_eq!(loaded.lifecycle.access_count, 1);
}

// ---------------------------------------------------------------------------
// Decay — sönümleme + periyodik bakım
// ---------------------------------------------------------------------------

#[tokio::test]
async fn decay_score_decreases_with_age_and_recovers_with_access() {
    let engine = engine();
    let now = 400 * DAY_MS;
    let created = 100 * DAY_MS;

    let fresh = engine.effective_importance(1.0, now, 0, now);
    let old = engine.effective_importance(1.0, created, 0, now);
    let old_used = engine.effective_importance(1.0, created, 8, now);

    assert!(fresh > old, "yaş sönümlemesi azaltır");
    assert!(old_used > old, "erişim pekiştirir");
    assert!(old_used <= 1.0, "pekiştirme tavanı özgün önemdir");
}

#[tokio::test]
async fn decay_pass_archives_stale_candidates() {
    let engine = engine();
    let now = 100 * DAY_MS;

    // Backdated çıkarım fact'i: 10 gün önce yazılmış Candidate.
    engine
        .write_semantic(
            SemanticIntent::Fact {
                entity_kind: "concept".to_owned(),
                entity_name: "ttl".to_owned(),
                content: "eski çıkarım".to_owned(),
            },
            NewProvenance::new(inference_prov("s1", 1)).backdated(now - 10 * DAY_MS),
        )
        .await
        .unwrap();

    // Taze doğrulanmış fact: pass'e takılmamalı.
    engine
        .write_semantic(
            SemanticIntent::Fact {
                entity_kind: "concept".to_owned(),
                entity_name: "ttl".to_owned(),
                content: "taze oluğ".to_owned(),
            },
            NewProvenance::new(user_prov("s1", 2)),
        )
        .await
        .unwrap();

    let report = engine.decay_pass(now).await.unwrap();
    assert_eq!(report.stale_candidates, 1);
    assert_eq!(report.expired, 0);

    let archived = engine
        .semantic()
        .facts_by_status(MemoryStatus::Archived, 10)
        .await
        .unwrap();
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0].content, "eski çıkarım");
}

#[tokio::test]
async fn decay_pass_archives_expired_episodes() {
    let engine = engine();
    let now = 100 * DAY_MS;

    let mut draft = NewEpisode::new(
        NewProvenance::new(user_prov("s1", 1)),
        "süresi dolacak bilgi",
    );
    draft.expires_at = Some(now - DAY_MS);
    engine.record_episode(draft).await.unwrap();

    engine
        .record_episode(NewEpisode::new(
            NewProvenance::new(user_prov("s1", 2)),
            "süresi dolmayan bilgi",
        ))
        .await
        .unwrap();

    let report = engine.decay_pass(now).await.unwrap();
    assert_eq!(report.expired, 1);

    let archived = engine
        .episodes()
        .list_by_status(MemoryStatus::Archived, 10)
        .await
        .unwrap();
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0].content, "süresi dolacak bilgi");
}

#[tokio::test]
async fn decay_task_smoke_runs_without_panicking() {
    // Periyodik task kısa aralıkla kurulur; koşmaya devam ettiği ve abort
    // edilebilir olduğu doğrulanır (bakım asla turn'i bloklamaz ilkesi).
    let engine = Arc::new(engine());
    let handle = engine.spawn_decay_task(std::time::Duration::from_millis(5));
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(!handle.is_finished(), "periyodik task hâlâ koşuyor olmalı");
    handle.abort();
}

// ---------------------------------------------------------------------------
// Approval gate — reddi, onay akışı, bypass
// ---------------------------------------------------------------------------

#[tokio::test]
async fn approval_blocks_unverified_semantic_write() {
    let engine = gated_engine();

    let err = engine
        .write_semantic(
            SemanticIntent::Fact {
                entity_kind: "person".to_owned(),
                entity_name: "Ayşe".to_owned(),
                content: "Ayşe proje lideri (çıkarım)".to_owned(),
            },
            NewProvenance::new(inference_prov("s1", 1)),
        )
        .await
        .unwrap_err();

    let hermes_memory::MemoryError::ApprovalRequired(pending_id) = err else {
        panic!("ApprovalRequired bekleniyordu");
    };

    // Kuyrukta bekler, depoya YAZILMAMIŞTIR (arka kapı kapalı).
    assert_eq!(engine.gate().pending_count(), 1);
    assert_eq!(engine.semantic().fact_count().await.unwrap(), 0);
    assert!(!pending_id.is_empty());
}

#[tokio::test]
async fn approval_accept_flow_writes_verified_active() {
    let engine = gated_engine();

    let err = engine
        .write_semantic(
            SemanticIntent::Fact {
                entity_kind: "person".to_owned(),
                entity_name: "Ayşe".to_owned(),
                content: "Ayşe proje lideri".to_owned(),
            },
            NewProvenance::new(inference_prov("s1", 1)),
        )
        .await
        .unwrap_err();
    let hermes_memory::MemoryError::ApprovalRequired(pending_id) = err else {
        panic!("ApprovalRequired bekleniyordu");
    };

    let outcome = engine.approve_pending(&pending_id).await.unwrap().unwrap();
    let hermes_memory::SemanticWriteOutcome::Fact(fact_id) = outcome else {
        panic!("fact bekleniyordu");
    };

    // Onay sonrası: depoda, tier Verified, durum Active.
    let fact = engine.semantic().fact(&fact_id).await.unwrap().unwrap();
    assert_eq!(fact.provenance.confidence.tier, ConfidenceTier::Verified);
    assert_eq!(fact.status, MemoryStatus::Active);
    assert_eq!(engine.gate().pending_count(), 0);
    assert_eq!(engine.semantic().fact_count().await.unwrap(), 1);
}

#[tokio::test]
async fn approval_reject_flow_discards_write() {
    let engine = gated_engine();

    let err = engine
        .write_semantic(
            SemanticIntent::Entity {
                kind: "concept".to_owned(),
                name: "şüpheli iddia".to_owned(),
            },
            NewProvenance::new(inference_prov("s1", 1)),
        )
        .await
        .unwrap_err();
    let hermes_memory::MemoryError::ApprovalRequired(pending_id) = err else {
        panic!("ApprovalRequired bekleniyordu");
    };

    assert!(engine.reject_pending(&pending_id));
    assert_eq!(engine.gate().pending_count(), 0);
    // Reddedilen yazım depoya asla ulaşmaz.
    let missing = engine
        .semantic()
        .entity_by_name("concept", "şüpheli iddia")
        .await
        .unwrap();
    assert!(missing.is_none());

    // Bilinmeyen kimlik false döner.
    assert!(!engine.reject_pending("yok"));
    assert!(engine.approve_pending("yok").await.unwrap().is_none());
}

#[tokio::test]
async fn approval_verified_source_bypasses_gate() {
    let engine = gated_engine();

    // Kullanıcı beyanı RequireApproval'da bile doğrudan yazılır.
    let outcome = engine
        .write_semantic(
            SemanticIntent::Fact {
                entity_kind: "person".to_owned(),
                entity_name: "Ali".to_owned(),
                content: "Ali Python biliyor (kullanıcı söyledi)".to_owned(),
            },
            NewProvenance::new(user_prov("s1", 1)),
        )
        .await
        .unwrap();

    let hermes_memory::SemanticWriteOutcome::Fact(fact_id) = outcome else {
        panic!("fact bekleniyordu");
    };
    let fact = engine.semantic().fact(&fact_id).await.unwrap().unwrap();
    assert_eq!(fact.status, MemoryStatus::Active);
    assert_eq!(engine.gate().pending_count(), 0);
}

// ---------------------------------------------------------------------------
// L1↔L2 köprü — engine observe_working
// ---------------------------------------------------------------------------

#[tokio::test]
async fn engine_working_mirror_respects_ring_capacity() {
    let engine = engine();
    for turn in 1..=70 {
        // Varsayılan kapasite 64: son 6 turn kalır (1..=6 düşer).
        engine
            .observe_working(WorkingItem {
                turn,
                session_id: "s1".to_owned(),
                text: format!("turn {turn}"),
            })
            .await;
    }
    assert_eq!(engine.working().len().await, 64);
    let recent = engine.working().recent(1).await;
    assert_eq!(recent[0].turn, 70);
}
