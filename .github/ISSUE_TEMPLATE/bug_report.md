---
name: Hata bildirimi (bug report)
about: Davranış hatası, çökme veya yanlış sonuç bildirimi
title: "[bug] "
labels: bug
assignees: ""
---

> ⚠️ **Güvenlik açığı bulduysanız buraya yazmayın:** public issue yerine
> [SECURITY.md](../../SECURITY.md)'deki özel bildirim kanalını kullanın
> (GitHub → Security → Advisories → "Report a vulnerability").

## Özet

Sorunu iki-üç cümleyle açıklayın.

## Ortam

- **Sürüm/commit:** (`hermes` ikilisi sürümü veya git commit hash'i)
- **İşletim sistemi:** (örn. Windows 11 x64 / Ubuntu 24.04)
- **Derleme zinciri:** (örn. `stable-x86_64-pc-windows-gnu` / MSVC)
- **Çalışma modu:** (mock provider / gerçek uç — `hermes.toml` var mı?)
- **Feature'lar:** (etkilenen feature varsa: `otlp`, `wasm`, `email`, …)

## Tekrar üretme adımları

1.
2.
3.

Minimal bir tekrar örneği (komut, config alıntısı, küçük veri) en değerli
bilgidir.

## Beklenen davranış

Ne olması gerekiyordu?

## Gözlenen davranış

Ne oldu? (çökme, yanlış çıktı, askıda kalma, …)

## Loglar / çıktı

```
(Komut çıktısını buraya yapıştırın. Uzun koşumlarda çıktıyı dosyaya
yönlendirip son kısmı paylaşabilirsiniz:
  cargo test --workspace *> test.log ; Get-Content test.log -Tail 40 )
```

## Config alıntısı (gizli değerler HARİÇ)

```toml
(hermes.toml alıntısı. DİKKAT: api_key_env alanına ENV ADI yazılır;
anahtar DEĞERİNİ asla yapıştırmayın — logda/redakside kalmış gizli değer
görseniz de silin.)
```

## Ek bağlam

İlgili PLAN/docs bölümü, önceki davranış, geçici çözüm (varsa).
