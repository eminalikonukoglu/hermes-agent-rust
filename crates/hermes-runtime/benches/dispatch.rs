//! criterion mikro-bench — tool dispatch (PLAN §13 senaryo 1).
//!
//! Tek tool çağrısının tam executor hattını (lookup → doğrulama → politika →
//! onay → çalıştırma → redaction) ölçer; mock `echo` tool'u offline'dır.
//! Yayınlanacak p50/p95/p99 sayıları `hermes bench` protokolünden (ham
//! örnek + nearest-rank) gelir; bu bench kararlılık/regresyon takibi içindir.

#![allow(clippy::unwrap_used, clippy::expect_used)]
// criterion_group! makrosu pub başlık fonksiyonu üretir; missing_docs burada
// gürültüdür (benchmark modülü crate dışına dokümanla değil CLI ile açılır).
#![allow(missing_docs)]

use std::time::Duration;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use hermes_core::ToolCall;
use hermes_runtime::bench::{dispatch_once, echo_tool_runtime};

fn bench_tool_dispatch(c: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime kurulamadı");
    let tool_runtime = echo_tool_runtime();

    let mut group = c.benchmark_group("tool_dispatch");
    // CI dostu ölçek: her bench birkaç saniyede biter.
    group.sample_size(10);
    group.warm_up_time(Duration::from_millis(300));
    group.measurement_time(Duration::from_secs(1));
    group.throughput(Throughput::Elements(1));

    group.bench_function("echo_call", |b| {
        b.iter(|| {
            runtime.block_on(async {
                let call = ToolCall::from_json(
                    "bench-dispatch",
                    "echo",
                    &serde_json::json!({"text": "dispatch"}),
                )
                .expect("echo çağrısı kurulanabilir");
                let written = dispatch_once(&tool_runtime, &call)
                    .await
                    .expect("echo çağrısı çalışmalı");
                std::hint::black_box(written);
            });
        })
    });

    group.finish();
}

criterion_group!(benches, bench_tool_dispatch);
criterion_main!(benches);
