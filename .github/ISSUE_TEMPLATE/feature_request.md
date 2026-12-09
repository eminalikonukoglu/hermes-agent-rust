---
name: Özellik önerisi (feature request)
about: Yeni yetenek veya davranış önerisi
title: "[enhancement] "
labels: enhancement
assignees: ""
---

## Hangi problemi çözüyor?

Bugün hangi işi yapamıyorsunuz / neden zahmetli? Gerçek kullanım senaryosu
anlatın (bir-iki cümle yeterli).

## Önerilen çözüm

Nasıl çalışmasını istersiniz? (Arayüz/CLI/config perspektifinden; iç
tasarımı contribütör seçecek.)

## PLAN / docs bağlantısı

Bu öneri PLAN.md veya docs/'taki bir maddeye mi bağlanıyor? (§ numarası
varsa yazın; bağlantısız öneriler de değerlidir, yalnız kapsam kararı
plan sahibinin olur.)

## Kabul kriterleri (öneri)

- [ ] Davranış offline/mock modda test edilebilir.
- [ ] `cargo test --workspace` + clippy `-D warnings` + `fmt --check` yeşil.
- [ ] Yeni bağımlılık gerekiyorsa crate-local + gerekçeli.
- [ ] Performans iddiası içeriyorsa BENCHMARKS.md protokolü önce tasarlanır
      (benchmark'sız sayı yayınlanmaz).

## Alternatifler

Düşünülen başka yollar / mevcut geçici çözümler.

## Ek bağlam

Ekran görüntüsü, referans proje, ilgili hata raporu…
