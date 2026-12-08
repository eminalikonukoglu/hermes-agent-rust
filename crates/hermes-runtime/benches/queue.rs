//! criterion mikro-bench — kuyruk throughput (PLAN §13 senaryo 2 + 5).
//!
//! İki grup:
//! - `queue_tool_calls/agent_batch_100` — tek agent'ın 100 ardışık tool
//!   çağrılık batch'i (senaryo 2'nin agent-içi yarısı).
//! - `queue_messages/pump_1000` — bounded mpsc üzerinde 1.000 küçük JSON
//!   mesajının pompa turu (senaryo 5'in ölçek kırpması).
//!
//! Yayınlanacak p50/p95/p99 `hermes bench` protokolünden gelir; bu bench
//! regresyon takibidir.

#![allow(clippy::unwrap_used, clippy::expect_used)]
// criterion_group! makrosu pub başlık fonksiyonu üretir; missing_docs burada
// gürültüdür (benchmark modülü crate dışına dokümanla değil CLI ile açılır).
#![allow(missing_docs)]

use std::time::Duration;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use hermes_core::ToolCall;
use hermes_runtime::bench::{dispatch_once, echo_tool_runtime, pump_json_messages};

fn bench_queue_tool_calls(c: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime kurulamadı");
    let tool_runtime = echo_tool_runtime();

    let mut group = c.benchmark_group("queue_tool_calls");
    group.sample_size(10);
    group.warm_up_time(Duration::from_millis(300));
    group.measurement_time(Duration::from_secs(1));
    group.throughput(Throughput::Elements(100));

    group.bench_function("agent_batch_100", |b| {
        b.iter(|| {
            runtime.block_on(async {
                for index in 0..100 {
                    let call = ToolCall::from_json(
                        format!("bench-queue-{index}"),
                        "echo",
                        &serde_json::json!({"text": "queue"}),
                    )
                    .expect("echo çağrısı kurulanabilir");
                    let written = dispatch_once(&tool_runtime, &call)
                        .await
                        .expect("echo çağrısı çalışmalı");
                    std::hint::black_box(written);
                }
            });
        })
    });

    group.finish();
}

fn bench_queue_messages(c: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime kurulamadı");

    let mut group = c.benchmark_group("queue_messages");
    group.sample_size(10);
    group.warm_up_time(Duration::from_millis(300));
    group.measurement_time(Duration::from_secs(1));
    group.throughput(Throughput::Elements(1_000));

    group.bench_function("pump_1000", |b| {
        b.iter(|| {
            let handled = runtime
                .block_on(pump_json_messages(1_000))
                .expect("pompa turu tamamlanmalı");
            std::hint::black_box(handled);
        })
    });

    group.finish();
}

criterion_group!(benches, bench_queue_tool_calls, bench_queue_messages);
criterion_main!(benches);
