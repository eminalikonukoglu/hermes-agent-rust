# Tutorial — Agent loop: turn, bütçe, checkpoint, iptal

> **Amaç:** Hermes'in kalbi olan turn döngüsünü — faz makinesi, event akışı,
> bütçe disiplini, steer, iptal ve checkpoint davranışını — anlatmak.
> Kaynak: `crates/hermes-agent` (`run_simple_turn`), `crates/hermes-state`,
> `crates/hermes-runtime`. Sözleşme metni:
> [docs/03-agent-engine.md](03-agent-engine.md).
>
> Ön koşul: [quickstart.md](quickstart.md).

---

## 1. Turn nedir?

Bir **turn**, kullanıcının tek görev metninin model + tool döngüsüyle işlenmesidir
([`Runtime::run_turn`]):

```text
1) Plan (HeuristicPlanner) — görev adımlara ayrılır; TaskDAG dalga düzeni çıkar
2) Transcript kurulumu     — sabit system prompt + kullanıcı satırı
3) Bütçe defteri           — BudgetLedger::new(max_iterations, None)
4) Loop                    — model çağrısı ⇄ tool çalıştırma (§2)
5) Final yanıt             — son assistant metni
6) Checkpoint              — best-effort session snapshot yazımı
```

Hata/iptal turn'i düşürmez: event'ler toplanır ve [`TurnReport`] içinde
döner (`events`, `plan`, `dag_waves`, `final_response`, `usage`,
`checkpoint_error`). `TurnReport::is_completed()` / `is_failed()` terminal
durumu sorar.

## 2. Faz makinesi (`TurnPhase`)

```text
idle → preparing → awaiting_model
        → (tool_calls var) processing_tool_calls → tool'lar → awaiting_model → …
        → (final yanıt)    finalizing → completed
        → (iptal)          cancelled   [TurnCancelled]
        → (bütçe/hata)     failed      [TurnFailed]
```

- **Tool tetikleyicisi `tool_calls` varlığıdır**: `StopReason` yalnız
  usage/bilgi amaçlı taşınır (bazı provider'lar tool çağrılarını `Stop` ile
  kapatabilir).
- Iteration sayacı **her model çağrısından önce** harcanır; `max_iterations`
  (config, varsayılan `8`) model çağrısı sayısının tavanıdır.
- Model çağrısı ya da tool yürütmesi patlarsa turn `failed` ile biter;
  transcriptte o ana kadarki satırlar korunur.
- `waiting_approval` fazı onay akışının yüzey görünümüdür: onay sink'i
  `--approval` bayrağı/env/config'ten seçilir ve `RequireApproval`
  kararlarında devreye girir (bkz. [tutorial-tools.md](tutorial-tools.md) §4).

## 3. Event akışı (`TurnEvent`)

Loop'un dış dünyaya (CLI/TUI/gateway/API) açılan tek sevk noktasıdır;
`turn_event_channel(capacity)` broadcast kanalıyla da abone olunabilir.

| Event | Ne zaman |
| --- | --- |
| `PhaseChanged { from, to }` | her faz geçişi |
| `ToolCallStarted { id, name }` | tool yürütmesi başladı |
| `ToolCallFinished { id, is_error }` | tool yürütmesi bitti (hata işaretli) |
| `SteerApplied { applied }` | steer girdisi güvenli noktada transcript'e eklendi |
| `BudgetWrapup { iteration_count, max_iterations }` | bütçe %80 eşiği aşıldı; tek seferlik kapanış duyurusu (§4) |
| `ToolCallsDeferred { count }` | wrap-up sonrası yeni tool dalgası ertelendi (`deferred_until` taşıyan tool-result) |
| `TurnCompleted` / `TurnFailed { reason }` / `TurnCancelled` | terminal |

`hermes run` bu akışı adım adım konsola basar (gerçek çıktı örneği
[quickstart.md](quickstart.md) §5'tedir).

## 4. Bütçe disiplini (`BudgetLedger`)

Bütçe defteri tek karar noktasıdır (`crates/hermes-agent/src/budget.rs`):

- **Iteration limiti:** her model çağrısından önce `charge_iteration`;
  `is_exhausted()` `iteration_count >= max_iterations` olduğunda loop durur.
- **Duvar saati:** `BudgetLedger::new(max, Some(duration))` verilirse deadline
  başlangıca göre kurulur (`override_deadline` ile dış saat senkronize
  edilebilir). CLI/runtime yolu bugün `None` verir — yalnız iteration sınırı
  aktiftir.
- **Usage birikimi:** her yanıtın `Usage`'ı saturating toplamla eklenir;
  `TurnReport.usage` bunu taşır.
- **Wrap-up eşiği:** `%80` (`WRAPUP_THRESHOLD_RATIO = 0.8`) aşıldığında TEK
  SEFERLİK `BudgetWrapup` duyurusu verilir ve kullanıcı-kanalı duyurusu
  transcript'e yazılır. Duyuru sonrası **koşmakta olan dalga tamamlanır**
  (grace round = 1; `WRAPUP_GRACE_TOOL_ROUNDS`); ondan SONRAKİ dalga
  istekleri çalıştırılmaz — çağrılara `deferred_until` taşıyan tool-result
  yazılır (`ToolCallsDeferred`) ve model kapanışa yönlendirilir (ADR 0007 §1).

Yeni bir turn her zaman taze defterle başlar; bütçe turn ömrüncedir.

## 5. Steer: turn içinde yönlendirme

[`SteerQueue`] çok-producer'lıdır (RPC/UI herhangi bir task'tan
`SteerQueue::push(SteerInput::new("metin"))` çağırabilir); loop tek
consumer'dır ve drain'i **yalnız güvenli noktalarda** yapar (tool round
sınırı, model dönüş anı). Kurallar:

- **Mid-stream kesme yoktur** — akıştaki model çağrısı steer yüzünden
  bölünmez; acil durdurma steer değildir, iptal yoludur (§6).
- Birden çok bekleyen girdi TEK user satırında birleştirilir (rol
  alternasyonu korunur: `assistant(tool_calls) → tool* → user`).
- Turn içinde en fazla `MAX_STEER_ROUNDS = 8` kez uygulanır; limit aşılırsa
  girdiler kuyrukta bekler (kaybolmaz, sonraki turn'e kalır).
- Uygulama `SteerApplied { applied }` event'iyle duyurulur.

API: [`run_simple_turn_with_steer`] — `run_simple_turn`'ün steer dinleyen
hâli (runtime CLI bu varyantı kullanmaz; kütüphane yüzeyi içindir).

## 6. İptal (cancellation)

[`Runtime::run_turn_cancellable(session_id, user_text, CancellationToken)`]
iptal token'ını dışarıdan alır; `run_turn` taze token'la delege eder.

Semantik:

- Loop token'ı **güvenli noktalarda ve model çağrısı sırasında**
  (`tokio::select!`) denetler.
- İptal edilen turn `TurnCancelled` event'iyle kapanır ve **checkpoint yine
  yazılır** — kısmi transcript kalıcılığı docs/03 §6.7 sözleşmesidir.
- Tool çalıştırmaları da token'a duyarlıdır: executor, çalıştırma ile
  cancellation'ı yarıştırır (bkz. [tutorial-tools.md](tutorial-tools.md) §1).

**Ölçülmüş davranış** (senaryo 10 — BENCHMARKS.md §7.4, release profili,
2026-12-08 koşumu; 5 probe, asılı 5 sn, iptal anı 100 ms):

| Metrik | Değer |
| --- | --- |
| İptal gecikmesi p50 / p95 / p99 | 0.085 / 0.243 / 0.243 ms |
| `TurnCancelled` event | 5/5 probe |
| Checkpoint yeniden yükleme | 7.267 ms (başarılı) |
| Restart tamamlanma | 6.194 ms (tamamlandı) |

Kendi koşunuz: `hermes bench --cancel --brief` (senaryo 10 profili).

## 7. Checkpoint ve geri yükleme

Her turn sonunda (best-effort) session snapshot yazılır
([`hermes_runtime::checkpoint`]):

- **Dosya store** (varsayılan): `<checkpoint_dir>/<sanitize(session_id)>.json`
  — `checkpoint_dir` varsayılanı `.hermes/checkpoints`; kimlikteki yol
  ayırıcı/kontrol karakterleri `_`'e çevrilir (path traversal koruması).
- **SQLite store:** `HERMES_DB` env'i doluysa snapshot'lar `<DB>`
  dosyasında `checkpoint:<session_id>` anahtarıyla saklanır (`kv` tablosu,
  WAL + `synchronous=NORMAL`, `spawn_blocking` arkasında).
- Yazım hatası turn sonucunu bozmaz: `TurnReport.checkpoint_error`'a düşer ve
  CLI `uyarı: checkpoint yazılamadı: …` basar.

Snapshot yapısı ([`SessionSnapshot`], hermes-state): `session_id`, sıralı
`messages` (system/user/assistant/tool satırları — tool-result'lar
`tool_call_id` ile kalıcıdır), `turn_count` (her `advance_turn()`'da artar).
Aynı session üzerine yazım **upsert** davranışıyla günceller.

Geri yükleme bugün kütüphane yüzeyindedir: `store.load(id) → Option<SessionSnapshot>`
ile snapshot alınır, `messages` transcript'e beslenir. CLI'da otomatik
resume yoktur (sessiz kayıp yerine açık kompozisyon ilkesi); restart + restore
profili senaryo 10 rakamlarıyla ölçülüdür.

## 8. Uzun koşu stabilitesi (ne beklemelisiniz?)

Senaryo 6 (BENCHMARKS.md §7.5; release, 1 saat / 500 ms tick, 2026-12-08):

- **6.700 turn / 0 hata / 0 checkpoint yazım hatası.**
- Turn gecikmesi: steady-state p50 ~3 ms (p95 ~0,3 sn, p99 ~0,7 sn — kuyruk
  checkpoint dosya yazımlarının dosya-sistemi etkileşimini taşır).
- Working set 6,9 → 7,4 MB (**+0,543 MB/saat; 6.700 turda plato**) — sızıntı
  sinyali yok; iki-yarı p50 drifti −%10,5 (ısınma sonrası oturma).

Bu rakamlar mock provider/veri profiliyle ölçülmüştür (protokol
BENCHMARKS.md §1); kendi iş yükünüzde p95/p99'u checkpoint disk hızı belirler.

## 9. Mini kod turu

```rust
use hermes_runtime::{Runtime, RuntimeConfig};
use tokio_util::sync::CancellationToken;

// Config'ten kur (config yoksa offline mock; bkz. configuration.md).
let runtime = Runtime::from_config(RuntimeConfig {
    max_iterations: 8,
    ..RuntimeConfig::default()
})?;

// Tek turn:
let report = runtime.run_turn("cli-demo", "Bildirimi derle").await?;
assert!(report.is_completed());
println!("{}", report.final_response);

// İptal edilebilir turn:
let cancel = CancellationToken::new();
let handle = tokio::spawn({
    let runtime = runtime.clone();
    let cancel = cancel.clone();
    async move { runtime.run_turn_cancellable("cli-demo", "uzun görev", cancel).await }
});
cancel.cancel();                 // TurnCancelled + checkpoint yine yazılır
let report = handle.await.unwrap()?;
```

---

[`Runtime::run_turn`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-runtime/src/runtime.rs
[`Runtime::run_turn_cancellable(session_id, user_text, CancellationToken)`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-runtime/src/runtime.rs
[`TurnReport`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-runtime/src/runtime.rs
[`TurnEvent`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-agent/src/events.rs
[`SteerQueue`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-agent/src/steer.rs
[`run_simple_turn_with_steer`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-agent/src/loop.rs
[`hermes_runtime::checkpoint`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-runtime/src/checkpoint.rs
[`SessionSnapshot`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-state/src/snapshot.rs
