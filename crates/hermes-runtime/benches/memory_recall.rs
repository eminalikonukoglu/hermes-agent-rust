//! criterion mikro-bench — memory recall (PLAN §13 senaryo 8 tohumu).
//!
//! Bellek-içi SQLite + FTS5 hibrit retrieval gecikmesi; tohum 200
//! deterministik episode. Yayınlanacak p50/p95/p99 `hermes bench`
//! protokolünden gelir; bu bench regresyon takibidir.

#![allow(clippy::unwrap_used, clippy::expect_used)]
// criterion_group! makrosu pub başlık fonksiyonu üretir; missing_docs burada
// gürültüdür (benchmark modülü crate dışına dokümanla değil CLI ile açılır).
#![allow(missing_docs)]

use std::time::Duration;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use hermes_memory::{MemoryConfig, MemoryEngine};
use hermes_runtime::bench::{recall_once, seed_episodes};

fn bench_memory_recall(c: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime kurulamadı");
    let engine = runtime.block_on(async {
        let engine = MemoryEngine::open_in_memory(MemoryConfig::default_profile())
            .expect("memory engine kurulamadı");
        seed_episodes(&engine, 200).await.expect("tohum yazılmalı");
        engine
    });

    let mut group = c.benchmark_group("memory_recall");
    group.sample_size(10);
    group.warm_up_time(Duration::from_millis(300));
    group.measurement_time(Duration::from_secs(1));
    group.throughput(Throughput::Elements(1));

    group.bench_function("hybrid_retrieve", |b| {
        b.iter(|| {
            let hits = runtime
                .block_on(recall_once(&engine, "deploy pipeline"))
                .expect("recall çalışmalı");
            std::hint::black_box(hits);
        })
    });

    group.finish();
}

criterion_group!(benches, bench_memory_recall);
criterion_main!(benches);
