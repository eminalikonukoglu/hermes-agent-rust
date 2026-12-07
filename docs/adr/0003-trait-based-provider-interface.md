# ADR 0003 — Trait tabanlı provider arayüzü (dar bel'de ModelProvider)

**Durum:** Kabul edildi · **Tarih:** 2026-12-04 · **Kaynak:** PLAN §18 ("Provider interface: Trait-based"), §4 · **Ajan:** #2 (mimari)

## Bağlam

Plan 17 provider'a kadar uzanan bir adapter ekosistemi öngörüyor (P0: OpenAI, Anthropic, Google, OpenRouter, Ollama, OpenAI-compatible). Base-hermes'teki ders nettir: `ProviderProfile` tek kez deklare edilir, her katman kayıt defterinden okur — paralel veri kopyası tutulmaz. Soru: provider sözleşmesi nerede yaşar ve provider-özel yetenekler nasıl genişletilir?

## Karar

**`ModelProvider` trait'i `hermes-core`'da yaşar (dar bel); router/fallback/sağlık skoru `hermes-providers`'ta; somut adapter'lar `hermes-provider-*` crate'lerinde.** Sözleşme PLAN §4'teki şekliyle başlar: `complete`, `stream`, `models`, `capabilities` (PLAN §3-§6 gereksinimleri: streaming tool-call ayrıştırma, fallback, context penceresi yeterliliği `capabilities` üzerinden sorgulanır).

Genişletme kuralı (base-hermes dersi, "core dar beli kalınlaştırmayla mücadele"):

- Provider-özel davranış **yeni trait metodu olarak değil**, `capabilities()` bayrakları + istek/yanıt tiplerindeki extension alanları (typed metadata map) üzerinden ifade edilir.
- Ortak olmayan özellikler (prompt cache kırılganlıkları, şema farkları) adapter içinde normalleştirilir; üst katman ortak `CompletionRequest/Response` görür.
- Routing kararı (latency, maliyet, kalite, yetenek, rate-limit, sağlık) `hermes-providers`'ın işidir; adapter bilmez.

## Sonuçlar

- **Pozitif:** Provider değiştirmek motor katmanını sıfır etkiler; yeni provider = tek crate + `hermes-providers`'a kayıt; `hermes-testing` sahte provider'larla tüm üst katman testleri model'sız çalışır.
- **Pozitif:** OpenAI-compatible adapter (P0) küçük ekosistem provider'larını (xAI, DeepSeek, Groq, Together, Fireworks, Cerebras) tek crate ile karşılar — crate patlaması önlenir.
- **Negatif:** Ortak tip seti en büyük ortak payda sıkışmasına eğilimlidir; her yeni provider yeteneği önce extension tasarımı tartışılır, core genişletme son basamaktır (footprint ladder).
- **Negatif:** Streaming/kutulanmış stream soyutlaması sıcak yolda ufak maliyet getirir (ADR 0002'nin negatif kalemi).
- **Açık:** Trait'in tam imzaları provider tasarım dokümanının işidir; bu ADR yalnız yeri ve genişletme politikasını sabitler.
- **Not (2026-12-07):** Karar metni sözleşmeyi `complete`, `stream`, `models`, `capabilities` olarak sayar; v0 impl'de `ModelProvider` trait'inde `models()` metodu yoktur (bkz. `crates/hermes-core/src/provider.rs`). Dar bel kararı doğrultusunda model kataloğu `hermes-providers` yüzeyinde kaldı; sonraki revizyonda `models` iması ADR 0005'e devredilmiştir (ADR 0005 ek karar 5: "core trait'ine `models()`, `metadata()`, `refresh_credentials()` girmedi").
