# ADR 0001 — Modular monolith ile başla, mikroservis sonradan

**Durum:** Kabul edildi · **Tarih:** 2026-12-04 · **Kaynak:** PLAN §18 ("Architecture: Modular monolith"), §2 · **Ajan:** #2 (mimari)

## Bağlam

HERMES RUST; agent loop, provider'lar, tool'lar, memory, context, gateway, scheduler, plugin'ler ve arayüzleri kapsayan geniş bir yüzeye sahip (PLAN §1). İki uç tasarım mümkündü: (a) ilk günden her alt sistemi ayrı servis olarak koşturmak, (b) tek binary içinde crate sınırıyla ayrılmış modüler monolith. Ek kısıtlar: tek kişilik geliştirme ölçeği (§15), stateful çalışma zamanı (session, memory, prompt cache) ve "her crate bağımsız test edilebilmeli" kritik kararı (§2).

## Karar

**Modular monolith ile başlanır.** Tek `hermes` binary'si (`hermes-runtime` kompozisyon kökü) üretilir; alt sistemler ayrı Rust crate'leridir ve birbirine yalnız `hermes-core` trait'leri + kompozisyon kablosuyla bağlanır. Ağır/opsiyonel alt sistemler Cargo feature flag'leriyle derleme zamanında seçilir (`learning`, `multiagent`, `scheduler`, `plugins`, `voice`, `gateway`, `api`, `acp`; provider/tool setleri ayrı flag'ler). İlk günden mikroservis mimarisi kurulmaz.

## Sonuçlar

- **Pozitif:** Tek dağıtım artefaktı (CLI/indirme/Docker basitliği); IPC/serileştirme vergisi yok; refactor maliyeti crate sınırında kalır; monolith *olsa da* modül sınırları derleyicinin dayattığı gerçek sınırlardır.
- **Pozitif:** Feature flag'ler slim/default/full derleme profilleri verir (gömülü kullanım → tam ekosistem); benchmark'lar profil başına raporlanır.
- **Negatif:** Tek process arıza ve kaynak alanı paylaşımı — izolasyon, `hermes-security`/sandbox ve OS süreç katmanıyla telafi edilir (bkz. ADR 0004).
- **Negatif:** Feature flag matrisi CI'da test edilmelidir (cargo-hack benzeri seçici çalıştırma); bayrak altında ölü kod riskine karşı "kimsenin derlemediği bayrak kapatılır" disiplini.
- **Gelecek yolu:** Dağıtık execution ihtiyacı kanıtlandığında çıkarma sırası: `hermes-gateway` → `hermes-scheduler` → multi-agent worker havuzu. Tümü `hermes-agent` + core sözleşmeleriyle konuştuğundan RPC yalnız kompozisyon katmanına eklenir; crate'lerin kendisi değişmez.
