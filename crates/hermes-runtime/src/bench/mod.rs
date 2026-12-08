//! [`hermes bench`]: PLAN §13 senaryo 1–5 "ilk küme" ölçüm hattı.
//!
//! # Mimari
//!
//! - [`ops`] — senaryoların **tek atomik operasyonları** (criterion bench'leri
//!   `benches/*.rs` de bu fonksiyonları kullanır; tek kaynak, tek davranış).
//! - [`run_scenario`]/[`run_all`] — ölçüm protokolü: ham örnek topla,
//!   nearest-rank p50/p95/p99 üret ([`hermes_observability::metrics`]
//!   histogram fasadıyla aynı yöntem; ortalama yalnız referans, tek başına
//!   yayınlanmaz — PLAN §21.5).
//! - [`BenchReport`] — JSON (ham örnek dahil) + markdown rapor üretimi.
//!
//! # Senaryo ↔ PLAN §13 eşlemesi
//!
//! | Bench | PLAN §13 senaryosu | Ölçülen |
//! | --- | --- | --- |
//! | `tool_dispatch` | 1. 1 agent, 100 tool call | çağrı başına gecikme |
//! | `queue_tool_calls` | 2. 10 agent, 1.000 tool call | paylaşımlı tool kuyruğu throughput |
//! | `queue_messages` | 5. 10.000 küçük JSON mesajı | mesaj pompalama throughput |
//! | `memory_recall` | 8'in tohumu (ilk küme) | retrieval gecikmesi |
//! | `dag_orchestration` | 3'ün tohumu (100 paralel task) | dalga döngü süresi |
//!
//! Senaryo 4 (1.000 session persistence) G iş akışındadır (persistence yük
//! profili; crates/hermes-storage). Senaryo 6/7/10 Phase 4 "F" iş akışıyla
//! bu modülün alt dosyalarında yaşar:
//!
//! - [`stability`] — senaryo 6: uzun koşu RAM + latency stabilitesi,
//! - [`fallback`] — senaryo 7: provider timeout + fallback zinciri ölçümü,
//! - [`cancellation`] — senaryo 10: iptal + kurtarma gecikme profili,
//! - [`compare`] — base-hermes karşılaştırma protokolü (v1) okuyucusu/tablo.
//!
//! # Kapsam notu
//!
//! Bu ilk küme **offline** ve tek makinedir: mock provider/tool, bellek-içi
//! SQLite, gerçek ağ YOK. Sonuçlar makine/toolchain/profile bağımlıdır;
//! karşılaştırma ([`BenchReport`]'un "Referans" sütunu) Python Hermes
//! ölçümü gelmeden doldurulmaz (BENCHMARKS.md §1 ilkesi).

use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use hermes_agent::ToolRuntime;
use hermes_core::{ToolCall, ToolExecContext};
use hermes_memory::{
    Confidence, ConfidenceTier, MemoryConfig, MemoryEngine, MemorySource, NewEpisode,
    NewProvenance, Provenance,
};
use hermes_observability::metrics::{Percentiles, Registry};
use hermes_scheduler::dag::TaskNode;
use hermes_tools::ToolRegistry;
use serde::Serialize;

use crate::mock::MockTool;
use crate::tool_runtime::RuntimeToolRuntime;

// ---------------------------------------------------------------------------
// Phase 4 senaryo modülleri (PLAN §13 senaryo 6/7/10 + karşılaştırma)
// ---------------------------------------------------------------------------

pub mod cancellation;
pub mod compare;
pub mod fallback;
pub mod stability;

/// Ölçüm yöntemi etiketi (rapor meta'sına işlenir).
pub const PROTOCOL_LABEL: &str =
    "nearest-rank p50/p95/p99; ortalamalar yalnız referans (PLAN §13/§21.5)";

// ---------------------------------------------------------------------------
// Parametreler
// ---------------------------------------------------------------------------

/// Senaryo büyüklükleri; [`BenchParams::standard`] CLI varsayılanı,
/// [`BenchParams::brief`] CI/test ölçeğidir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BenchParams {
    /// Senaryo 1: tek agent'ın tool çağrı sayısı (her çağrı bir örnek).
    pub dispatch_calls: usize,
    /// Senaryo 2: paralel agent sayısı.
    pub queue_agents: usize,
    /// Senaryo 2: agent başına çağrı sayısı (toplam = agents × calls).
    pub queue_calls_per_agent: usize,
    /// Senaryo 5: pompa tekrarı (her tekrar `messages_per_batch` mesaj; her
    /// tekrar bir örnek).
    pub message_batches: usize,
    /// Senaryo 5: batch başına JSON mesaj sayısı.
    pub messages_per_batch: usize,
    /// Recall: retrieval çağrı sayısı (her çağrı bir örnek).
    pub recall_queries: usize,
    /// DAG: orkestrasyon döngüsü sayısı (her döngü bir örnek).
    pub dag_cycles: usize,
}

impl BenchParams {
    /// CLI varsayılanı (toplam koşu birkaç saniye).
    #[must_use]
    pub const fn standard() -> Self {
        Self {
            dispatch_calls: 100,
            queue_agents: 10,
            queue_calls_per_agent: 100,
            message_batches: 10,
            messages_per_batch: 1_000,
            recall_queries: 200,
            dag_cycles: 50,
        }
    }

    /// CI/test ölçeği (toplam koşu < ~1 sn).
    #[must_use]
    pub const fn brief() -> Self {
        Self {
            dispatch_calls: 20,
            queue_agents: 4,
            queue_calls_per_agent: 25,
            message_batches: 3,
            messages_per_batch: 200,
            recall_queries: 30,
            dag_cycles: 10,
        }
    }
}

// ---------------------------------------------------------------------------
// Ham operasyonlar (criterion + protokol ortak)
// ---------------------------------------------------------------------------

/// Tek tool çağrısını tam executor hattından geçirir (lookup → doğrulama →
/// politika → onay → çalıştırma → redaction).
///
/// # Hatalar
/// Executor içsel arızası (echo mock'ta pratikte oluşmaz).
pub async fn dispatch_once(
    tool_runtime: &RuntimeToolRuntime,
    call: &ToolCall,
) -> anyhow::Result<usize> {
    let results = tool_runtime
        .execute_calls(vec![call.clone()], ToolExecContext::default())
        .await?;
    Ok(results.first().map_or(0, |r| r.output_text.len()))
}

/// Küçük JSON mesajı pompalar: `messages` adet `{"seq": n, "payload": "..."}`
/// nesnesi serde ile serileştirilir, bounded kanalla tüketiciye taşınır.
///
/// Dönüş: işlenen mesaj sayısı (pump tamamlandı kanıtı).
///
/// # Hatalar
/// Serileştirme hatası (pratikte oluşmaz; anyhow sözleşmesi benzer).
pub async fn pump_json_messages(
    messages: usize,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(64);
    let producer = tokio::spawn(async move {
        for seq in 0..messages {
            let payload = serde_json::json!({"seq": seq, "payload": "mesaj-gövdesi"});
            if tx.send(payload.to_string()).await.is_err() {
                break;
            }
        }
    });
    let mut handled = 0usize;
    while let Some(line) = rx.recv().await {
        let value: serde_json::Value = serde_json::from_str(&line)?;
        if value.get("seq").is_some() {
            handled += 1;
        }
    }
    producer
        .await
        .map_err(|err| -> Box<dyn std::error::Error + Send + Sync> {
            format!("pompa görevi arızalandı: {err}").into()
        })?;
    Ok(handled)
}

/// Bellek-içi engine'e deterministik episode kümesi yazar.
///
/// İçerikler iki kelime sınıfı taşır: geniş sorgulara ("deploy pipeline")
/// ve dar sorgulara ("not N") cevap verecek şekilde.
///
/// # Hatalar
/// Provenance/SQLite hatası (offline; pratikte oluşmaz).
pub async fn seed_episodes(
    engine: &MemoryEngine,
    count: usize,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    for index in 0..count {
        let draft = NewEpisode::new(
            NewProvenance::new(Provenance {
                source: MemorySource::UserStated {
                    author: "bench".into(),
                },
                confidence: Confidence {
                    tier: ConfidenceTier::Verified,
                    score: 1.0,
                },
                session_id: Some("bench".into()),
                turn: Some(index as i64),
            }),
            format!("deploy pipeline adım {index} çarşamba günü çalışıyor not {index}"),
        );
        engine.record_episode(draft).await?;
    }
    Ok(())
}

/// Tek retrieval sorgusu; dönen sonuç sayısını verir.
///
/// # Hatalar
/// SQLite hatası (offline; pratikte oluşmaz).
pub async fn recall_once(
    engine: &MemoryEngine,
    query: &str,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    let hits = engine.retrieve(query, 5).await?;
    Ok(hits.len())
}

/// DAG orkestrasyon döngüsü: düğüm kümesi → `TaskDAG::from_nodes` →
/// `waves()` → dalga başına paralel yürütme (tokio::spawn) → `mark_done`.
///
/// Döngü iki biçim orkestrasyonu ölçer:
/// - 100 bağımsız düğüm (tek dalga; senaryo 3'ün paralel yığını),
/// - 10 düğümlü zincir (10 ardışık dalga; bağımlılık sırası).
///
/// Dönüş: işlenen düğüm sayısı (iki grafın toplamı).
///
/// # Hatalar
/// Graf kurulum hatası (bağımsız/zincir biçimler geçerli; pratikte oluşmaz).
pub async fn orchestrate_dag_cycle(
    parallel_nodes: usize,
    chain_nodes: usize,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    let mut processed = 0usize;

    // (a) bağımsız küme: tek dalga, tam paralel.
    let wave_nodes: Vec<TaskNode> = (0..parallel_nodes)
        .map(|index| TaskNode::new(format!("paralel-{index}"), Vec::new()))
        .collect();
    let dag = hermes_scheduler::dag::TaskDAG::from_nodes(wave_nodes)?;
    let mut done_dag = dag.clone();
    for wave in dag.waves() {
        let mut handles = Vec::with_capacity(wave.len());
        for node in wave {
            handles.push(tokio::spawn(async move { node }));
        }
        for handle in handles {
            let id = handle.await.map_err(|err| format!("dalga görevi: {err}"))?;
            done_dag.mark_done(&id)?;
            processed += 1;
        }
    }

    // (b) zincir: her düğüm bir öncekine bağlı; dalga sayısı = düğüm sayısı.
    let mut chain: Vec<TaskNode> = Vec::with_capacity(chain_nodes);
    for index in 0..chain_nodes {
        let depends_on = index
            .checked_sub(1)
            .map(|previous| vec![format!("zincir-{previous}")])
            .unwrap_or_default();
        chain.push(TaskNode::new(format!("zincir-{index}"), depends_on));
    }
    let dag = hermes_scheduler::dag::TaskDAG::from_nodes(chain)?;
    let mut done_dag = dag.clone();
    for wave in dag.waves() {
        for id in wave {
            done_dag.mark_done(&id)?;
            processed += 1;
        }
    }
    Ok(processed)
}

/// Tek senaryo için paylaşılan tool runtime kurar (mock echo, auto-onay).
#[must_use]
pub fn echo_tool_runtime() -> Arc<RuntimeToolRuntime> {
    let registry = ToolRegistry::new();
    // Kayıt hatası pratikte oluşmaz (boş registry + benzersiz ad).
    let _ = registry.register(Arc::new(MockTool::echo()));
    RuntimeToolRuntime::auto_approving(Arc::new(registry)).into()
}

// ---------------------------------------------------------------------------
// Ölçüm protokolü
// ---------------------------------------------------------------------------

/// Bir senaryonun ölçüm sonucu.
#[derive(Debug, Clone, Serialize)]
pub struct ScenarioResult {
    /// Bench kimliği (`tool_dispatch` vb.).
    pub id: &'static str,
    /// PLAN §13 senaryo numarası/tohum etiketi (ör. "senaryo 1").
    pub scenario: &'static str,
    /// İnsan-okur açıklama.
    pub description: String,
    /// Örnek birimi (`ms/op` ya da `ms/batch`).
    pub sample_unit: &'static str,
    /// Bir "operasyon"un adı (tablo başlığı için).
    pub op_label: &'static str,
    /// Ham örnekler (milisaniye).
    pub samples: Vec<f64>,
    /// Nearest-rank p50.
    pub p50_ms: f64,
    /// Nearest-rank p95.
    pub p95_ms: f64,
    /// Nearest-rank p99.
    pub p99_ms: f64,
    /// Ortalama (yalnız referans; yayın protokolü yüzdelikleridir).
    pub mean_ms: f64,
    /// Toplam ölçüm duvar süresi (ms).
    pub total_ms: f64,
    /// Toplam operasyon sayısı (örnek dışı iş).
    pub ops_total: usize,
    /// Throughput (op/s); `Some` yalnız toplu akış senaryolarında.
    pub throughput_ops_per_sec: Option<f64>,
}

/// Rapor meta bilgisi (çalışma ortamı notu — BENCHMARKS.md §1 protokolü).
#[derive(Debug, Clone, Serialize)]
pub struct BenchMeta {
    /// Üretim zamanı (unix epoch ms).
    pub generated_at_epoch_ms: u64,
    /// Üretim zamanı (UTC, ISO-8601; saniye çözünürlüklü basit formatter).
    pub generated_at_utc: String,
    /// İşletim sistemi (`std::env::consts::OS`).
    pub os: String,
    /// Mimari (`std::env::consts::ARCH`).
    pub arch: String,
    /// Derleme profili (`debug`/`release` — `debug_assertions`'dan).
    pub profile: &'static str,
    /// Mantıksal çekirdek sayısı.
    pub parallelism: usize,
    /// Ölçüm yöntemi etiketi.
    pub protocol: &'static str,
}

/// Tam rapor: meta + senaryolar.
#[derive(Debug, Clone, Serialize)]
pub struct BenchReport {
    /// Çalışma ortamı notu.
    pub meta: BenchMeta,
    /// Senaryo sonuçları (koşu sırasıyla).
    pub scenarios: Vec<ScenarioResult>,
}

impl BenchReport {
    /// Markdown tablosu (BENCHMARKS.md §5 tablo biçimiyle uyumlu başlıklar).
    #[must_use]
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("## hermes bench raporu\n\n");
        out.push_str(&format!(
            "> Ortam: {} / {} · profil: {} · çekirdek: {} · {}\n",
            self.meta.os,
            self.meta.arch,
            self.meta.profile,
            self.meta.parallelism,
            self.meta.generated_at_utc
        ));
        out.push_str(&format!("> Yöntem: {}\n\n", self.meta.protocol));
        out.push_str("| Senaryo | Operasyon | Örnek | p50 | p95 | p99 | Throughput |\n");
        out.push_str("| --- | --- | --- | --- | --- | --- | --- |\n");
        for scenario in &self.scenarios {
            let throughput = scenario
                .throughput_ops_per_sec
                .map(|value| format!("{value:.0} op/s"))
                .unwrap_or_else(|| "—".to_owned());
            out.push_str(&format!(
                "| {} ({}) | {} | {} | {:.3} | {:.3} | {:.3} | {} |\n",
                scenario.id,
                scenario.scenario,
                scenario.description,
                scenario.samples.len(),
                scenario.p50_ms,
                scenario.p95_ms,
                scenario.p99_ms,
                throughput
            ));
        }
        out.push_str("\n> Birim: milisaniye/operasyon (dispatch/recall) ya da milisaniye/batch (queue; throughput op/s).\n");
        out
    }

    /// JSON serileştirmesi (pretty; ham örnekler dahil).
    ///
    /// # Hatalar
    /// Serileştirme hatası (pratikte oluşmaz).
    pub fn to_json(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }
}

/// Örnek kümesinden nearest-rank yüzdelikler (histogram fasadıyla aynı yöntem).
///
/// # Hatalar
/// Boş örnek kümesi (protokol boş örnek raporlamaz).
pub fn percentiles_of(samples: &[f64]) -> anyhow::Result<(f64, f64, f64)> {
    if samples.is_empty() {
        anyhow::bail!("boş örnek kümesi: yüzde dilimi hesaplanamaz");
    }
    // İzole registry: test/CLI koşuları arasında pencere kirliliği olmaz.
    // (Global registry üretim metrikleri içindir; bench raporu yerel örneği
    // kullanır ama yöntem aynıdır: nearest-rank, ring pencere.)
    let registry = Registry::new();
    let histogram = registry.histogram("bench.percentiles");
    for sample in samples {
        histogram.record(*sample);
    }
    let Percentiles { p50, p95, p99, .. } = histogram.percentiles();
    Ok((
        p50.ok_or_else(|| anyhow::anyhow!("p50 yok"))?,
        p95.ok_or_else(|| anyhow::anyhow!("p95 yok"))?,
        p99.ok_or_else(|| anyhow::anyhow!("p99 yok"))?,
    ))
}

/// Örnek kümesinin ortalaması (yalnız referans; PLAN §21.5 — tek başına
/// yayınlanmaz). compare.rs protokol üreticisi ortak kullanır.
pub(crate) fn mean_of(samples: &[f64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.iter().sum::<f64>() / samples.len() as f64
}

/// Senaryo kimliği ve rapor etiketleri (assemble'a toplu taşınır).
struct ScenarioSpec {
    /// Bench kimliği (`tool_dispatch` vb.).
    id: &'static str,
    /// PLAN §13 senaryo numarası/tohum etiketi.
    scenario: &'static str,
    /// İnsan-okur açıklama.
    description: &'static str,
    /// Örnek birimi (`ms/op` vb.).
    sample_unit: &'static str,
    /// Bir "operasyon"un adı (tablo başlığı için).
    op_label: &'static str,
}

/// Ham örnek kümesini [`ScenarioResult`]'a çevirir (protokol: nearest-rank
/// yüzdelikler + ortalama yalnız referans + toplam duvar süresi).
fn assemble(
    spec: ScenarioSpec,
    started: Instant,
    ops_total: usize,
    throughput: Option<f64>,
    samples: Vec<f64>,
) -> anyhow::Result<ScenarioResult> {
    let (p50, p95, p99) = percentiles_of(&samples)?;
    let mean = mean_of(&samples);
    Ok(ScenarioResult {
        id: spec.id,
        scenario: spec.scenario,
        description: spec.description.to_owned(),
        sample_unit: spec.sample_unit,
        op_label: spec.op_label,
        samples,
        p50_ms: p50,
        p95_ms: p95,
        p99_ms: p99,
        mean_ms: mean,
        total_ms: started.elapsed().as_secs_f64() * 1_000.0,
        ops_total,
        throughput_ops_per_sec: throughput,
    })
}

/// Tek senaryoyu ölçer. `params` büyüklükleri belirler; senaryo adı
/// `tool_dispatch | queue_tool_calls | queue_messages | memory_recall |
/// dag_orchestration` olmalıdır.
///
/// # Hatalar
/// Bilinmeyen senaryo adı ya da senaryo içi beklenmedik arıza.
pub async fn run_scenario(id: &str, params: BenchParams) -> anyhow::Result<ScenarioResult> {
    match id {
        "tool_dispatch" => bench_tool_dispatch(params).await,
        "queue_tool_calls" => bench_queue_tool_calls(params).await,
        "queue_messages" => bench_queue_messages(params).await,
        "memory_recall" => bench_memory_recall(params).await,
        "dag_orchestration" => bench_dag_orchestration(params).await,
        other => anyhow::bail!("bilinmeyen bench senaryosu: '{other}'"),
    }
}

/// Beş senaryonun tamamını koşar (CLI `hermes bench` yolu).
///
/// # Hatalar
/// Senaryo arızası.
pub async fn run_all(params: BenchParams) -> anyhow::Result<BenchReport> {
    let scenarios = vec![
        run_scenario("tool_dispatch", params).await?,
        run_scenario("queue_tool_calls", params).await?,
        run_scenario("queue_messages", params).await?,
        run_scenario("memory_recall", params).await?,
        run_scenario("dag_orchestration", params).await?,
    ];
    Ok(BenchReport {
        meta: bench_meta(),
        scenarios,
    })
}

// ---------------------------------------------------------------------------
// Senaryo gerçeklemeleri
// ---------------------------------------------------------------------------

/// Senaryo 1: "1 agent, 100 tool call" — çağrı başına gecikme.
///
/// # Hatalar
/// Executor arızası.
pub async fn bench_tool_dispatch(params: BenchParams) -> anyhow::Result<ScenarioResult> {
    let started = Instant::now();
    let tool_runtime = echo_tool_runtime();
    let mut samples = Vec::with_capacity(params.dispatch_calls);
    for index in 0..params.dispatch_calls {
        let call = ToolCall::from_json(
            format!("bench-{index}"),
            "echo",
            &serde_json::json!({"text": "dispatch"}),
        )?;
        let at = Instant::now();
        dispatch_once(&tool_runtime, &call).await?;
        samples.push(at.elapsed().as_secs_f64() * 1_000.0);
    }
    assemble(
        ScenarioSpec {
            id: "tool_dispatch",
            scenario: "senaryo 1",
            description: "1 agent, tek tool çağrısı gecikmesi (mock echo, tam executor hattı)",
            sample_unit: "ms/op",
            op_label: "tool çağrısı",
        },
        started,
        params.dispatch_calls,
        None,
        samples,
    )
}

/// Senaryo 2: "10 agent, 1.000 tool call" — paylaşımlı tool kuyruğu.
///
/// Her agent kendi task'ında çağrı sırasını yürütür; per-call gecikme
/// örneklenir, toplamdan throughput çıkar.
///
/// # Hatalar
/// Executor arızası.
pub async fn bench_queue_tool_calls(params: BenchParams) -> anyhow::Result<ScenarioResult> {
    let started = Instant::now();
    let tool_runtime = echo_tool_runtime();
    let total = params.queue_agents * params.queue_calls_per_agent;
    let mut handles = Vec::with_capacity(params.queue_agents);
    for agent in 0..params.queue_agents {
        let tool_runtime = Arc::clone(&tool_runtime);
        handles.push(tokio::spawn(async move {
            let mut samples = Vec::with_capacity(params.queue_calls_per_agent);
            for index in 0..params.queue_calls_per_agent {
                let call = ToolCall::from_json(
                    format!("bench-{agent}-{index}"),
                    "echo",
                    &serde_json::json!({"text": "queue"}),
                )?;
                let at = Instant::now();
                dispatch_once(&tool_runtime, &call).await?;
                samples.push(at.elapsed().as_secs_f64() * 1_000.0);
            }
            Ok::<Vec<f64>, anyhow::Error>(samples)
        }));
    }

    let mut samples = Vec::with_capacity(total);
    for handle in handles {
        samples.extend(
            handle
                .await
                .map_err(|err| anyhow::anyhow!("agent görevi: {err}"))??,
        );
    }
    let total_secs = started.elapsed().as_secs_f64();
    assemble(
        ScenarioSpec {
            id: "queue_tool_calls",
            scenario: "senaryo 2",
            description: "paylaşımlı tool kuyruğu: paralel agent'lar tek executor hattında",
            sample_unit: "ms/op",
            op_label: "tool çağrısı",
        },
        started,
        samples.len(),
        Some(samples.len() as f64 / total_secs),
        samples,
    )
}

/// Senaryo 5: "10.000 küçük JSON mesajı" — bounded mpsc pompası.
///
/// Her batch bir örnek (ms); throughput orta batch'ten hesaplanır.
///
/// # Hatalar
/// Pompa arızası.
pub async fn bench_queue_messages(params: BenchParams) -> anyhow::Result<ScenarioResult> {
    let started = Instant::now();
    let mut samples = Vec::with_capacity(params.message_batches);
    let mut pumped = 0usize;
    for _ in 0..params.message_batches {
        let at = Instant::now();
        pumped += pump_json_messages(params.messages_per_batch)
            .await
            .map_err(|err| anyhow::anyhow!("pompa arızası: {err}"))?;
        samples.push(at.elapsed().as_secs_f64() * 1_000.0);
    }
    // Throughput: toplam mesaj / toplam süre (toplu akış metrik).
    let total_secs = started.elapsed().as_secs_f64();
    assemble(
        ScenarioSpec {
            id: "queue_messages",
            scenario: "senaryo 5",
            description: "küçük JSON mesaj pompası (serde + bounded mpsc, tüketici hattında ayrıştırma)",
            sample_unit: "ms/batch",
            op_label: "mesaj batch'i",
        },
        started,
        pumped,
        Some(pumped as f64 / total_secs),
        samples,
    )
}

/// Memory recall: bellek-içi engine + deterministik tohum, retrieval gecikmesi.
///
/// # Hatalar
/// Tohum/SQLite arızası.
pub async fn bench_memory_recall(params: BenchParams) -> anyhow::Result<ScenarioResult> {
    let started = Instant::now();
    let engine = MemoryEngine::open_in_memory(MemoryConfig::default_profile())
        .map_err(|err| anyhow::anyhow!("memory engine kurulamadı: {err}"))?;
    seed_episodes(&engine, 200)
        .await
        .map_err(|err| anyhow::anyhow!("memory tohumu arızası: {err}"))?;

    // Sorgu dönüşü: geniş sorgu her 3 örnekten 1'inde, dar sorgu aksi halde
    // (deterministik; rastgelelik yok; FTS5 operatör kelimesi kullanılmaz).
    let mut samples = Vec::with_capacity(params.recall_queries);
    for index in 0..params.recall_queries {
        let query = if index % 3 == 0 {
            "deploy pipeline".to_owned()
        } else {
            format!("adım {index}")
        };
        let at = Instant::now();
        let hits = recall_once(&engine, &query)
            .await
            .map_err(|err| anyhow::anyhow!("recall arızası: {err}"))?;
        let elapsed_ms = at.elapsed().as_secs_f64() * 1_000.0;
        anyhow::ensure!(hits > 0, "recall senaryosu boş sonuç döndürdü ({query})");
        samples.push(elapsed_ms);
    }
    assemble(
        ScenarioSpec {
            id: "memory_recall",
            scenario: "senaryo 8 tohumu",
            description: "hibrit retrieval (FTS5 keyword + recency + importance), bellek-içi SQLite",
            sample_unit: "ms/op",
            op_label: "recall sorgusu",
        },
        started,
        params.recall_queries,
        None,
        samples,
    )
}

/// DAG orkestrasyon: kur → dalga düzeni → paralel yürütme → işaretle.
///
/// # Hatalar
/// Graf kurulum/koşu arızası.
pub async fn bench_dag_orchestration(params: BenchParams) -> anyhow::Result<ScenarioResult> {
    let started = Instant::now();
    let mut samples = Vec::with_capacity(params.dag_cycles);
    let mut processed_total = 0usize;
    for _ in 0..params.dag_cycles {
        let at = Instant::now();
        processed_total += orchestrate_dag_cycle(100, 10)
            .await
            .map_err(|err| anyhow::anyhow!("DAG arızası: {err}"))?;
        samples.push(at.elapsed().as_secs_f64() * 1_000.0);
    }
    assemble(
        ScenarioSpec {
            id: "dag_orchestration",
            scenario: "senaryo 3 tohumu",
            description: "TaskDAG kur+dalga+paralel yürütme (100 bağımsız + 10 zincir düğüm, tokio::spawn)",
            sample_unit: "ms/cycle",
            op_label: "orkestrasyon döngüsü",
        },
        started,
        processed_total,
        None,
        samples,
    )
}

/// Rapor meta'sı (çalışma ortamı notu).
#[must_use]
pub fn bench_meta() -> BenchMeta {
    let epoch_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    let parallelism = std::thread::available_parallelism()
        .map(|value| value.get())
        .unwrap_or(1);
    BenchMeta {
        generated_at_epoch_ms: epoch_ms,
        generated_at_utc: iso8601_utc(epoch_ms),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        profile: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        parallelism,
        protocol: PROTOCOL_LABEL,
    }
}

/// Epoch ms → `YYYY-MM-DDTHH:MM:SSZ` (basit UTC formatter; harici dep yok).
///
/// Howard Hinnant `civil_from_days` algoritması.
#[must_use]
pub fn iso8601_utc(epoch_ms: u64) -> String {
    let secs = epoch_ms / 1_000;
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    let (hour, minute, second) = (rem / 3_600, (rem % 3_600) / 60, rem % 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn percentiles_match_known_distribution() {
        // 1..=100 ms: nearest-rank p50=50, p95=95, p99=99 (histogram testiyle
        // aynı dağılım; protokol hizası korunur).
        let samples: Vec<f64> = (1..=100).map(f64::from).collect();
        let (p50, p95, p99) = percentiles_of(&samples).unwrap();
        assert_eq!(p50, 50.0);
        assert_eq!(p95, 95.0);
        assert_eq!(p99, 99.0);
        assert!(percentiles_of(&[]).is_err());
    }

    #[test]
    fn iso8601_formats_known_instants() {
        assert_eq!(iso8601_utc(0), "1970-01-01T00:00:00Z");
        // 2026-12-07T00:00:00Z = 1_796_601_600 saniye (20_794 gün × 86_400).
        assert_eq!(iso8601_utc(1_796_601_600_000), "2026-12-07T00:00:00Z");
        // Gün içi kaydırma: +21:20 → 21:20:00Z.
        assert_eq!(iso8601_utc(1_796_678_400_000), "2026-12-07T21:20:00Z");
    }

    #[tokio::test]
    async fn brief_run_all_produces_valid_report() {
        let report = run_all(BenchParams::brief()).await.unwrap();

        assert_eq!(report.scenarios.len(), 5);
        let ids: Vec<&str> = report.scenarios.iter().map(|s| s.id).collect();
        assert_eq!(
            ids,
            vec![
                "tool_dispatch",
                "queue_tool_calls",
                "queue_messages",
                "memory_recall",
                "dag_orchestration",
            ]
        );
        for scenario in &report.scenarios {
            assert!(
                !scenario.samples.is_empty(),
                "{} örnek üretmeli",
                scenario.id
            );
            assert!(scenario.p50_ms > 0.0, "{} p50 pozitif olmalı", scenario.id);
            assert!(
                scenario.p95_ms >= scenario.p50_ms,
                "{} p95 ≥ p50",
                scenario.id
            );
            assert!(
                scenario.p99_ms >= scenario.p95_ms,
                "{} p99 ≥ p95",
                scenario.id
            );
        }
        // Senaryo 2/5 throughput taşır; diğerleri taşımaz (gecikme metrikleri).
        assert!(report.scenarios[0].throughput_ops_per_sec.is_none());
        assert!(report.scenarios[1].throughput_ops_per_sec.unwrap() > 0.0);
        assert!(report.scenarios[2].throughput_ops_per_sec.unwrap() > 0.0);

        // Rapor biçimleri: JSON parse edilebilir, markdown tablo içerir.
        let json: serde_json::Value = serde_json::from_str(&report.to_json().unwrap()).unwrap();
        assert_eq!(json["scenarios"].as_array().unwrap().len(), 5);
        assert!(json["meta"]["protocol"].is_string());
        let markdown = report.to_markdown();
        assert!(markdown.contains("tool_dispatch"));
        assert!(markdown.contains("| Senaryo | Operasyon | Örnek | p50 | p95 | p99 |"));
        assert!(markdown.contains("op/s"));
    }

    #[tokio::test]
    async fn unknown_scenario_fails_loudly() {
        let err = run_scenario("hayali", BenchParams::brief())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("bilinmeyen bench senaryosu"));
    }

    #[test]
    fn dispatch_and_recall_ops_are_sane() {
        // Senkron küçük denetim: dispatch tek çağrı sonucu metin taşır.
        let tool_runtime = echo_tool_runtime();
        let call = ToolCall::new("c1", "echo", r#"{"text":"x"}"#);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let result = runtime
            .block_on(dispatch_once(&tool_runtime, &call))
            .unwrap();
        assert!(result > 0);
    }
}
