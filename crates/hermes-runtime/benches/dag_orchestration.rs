//! criterion mikro-bench — DAG orkestrasyon (PLAN §13 senaryo 3 tohumu).
//!
//! Bir döngü: 100 bağımsız düğüm (tek dalga, tam paralel `tokio::spawn`) +
//! 10 düğümlü zincir (10 ardışık dalga). Yayınlanacak p50/p95/p99
//! `hermes bench` protokolünden gelir; bu bench regresyon takibidir.

#![allow(clippy::unwrap_used, clippy::expect_used)]
// criterion_group! makrosu pub başlık fonksiyonu üretir; missing_docs burada
// gürültüdür (benchmark modülü crate dışına dokümanla değil CLI ile açılır).
#![allow(missing_docs)]

use std::time::Duration;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use hermes_runtime::bench::orchestrate_dag_cycle;

fn bench_dag_orchestration(c: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime kurulamadı");

    let mut group = c.benchmark_group("dag_orchestration");
    group.sample_size(10);
    group.warm_up_time(Duration::from_millis(300));
    group.measurement_time(Duration::from_secs(1));
    group.throughput(Throughput::Elements(110));

    group.bench_function("wave_cycle_100_plus_chain_10", |b| {
        b.iter(|| {
            let processed = runtime
                .block_on(orchestrate_dag_cycle(100, 10))
                .expect("orkestrasyon döngüsü tamamlanmalı");
            std::hint::black_box(processed);
        })
    });

    group.finish();
}

criterion_group!(benches, bench_dag_orchestration);
criterion_main!(benches);
