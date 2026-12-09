# Güvenlik bildirimi şablonu (yalnız ÖZEL kanal için)

> **Bu şablon public issue OLARAK KULLANILMAZ.** `.github/ISSUE_TEMPLATE/`
> altına taşınmaz; yalnızca SECURITY.md'deki özel bildirim akışını
> yapılandırmak için referans şablondur.
>
> Kanal: GitHub → depo → **Security → Advisories → "Report a vulnerability"**
> (private advisory). Depo sahibine doğrudan erişiminiz varsa gizli iletişim
> da kabul edilir.

---

## Bildirim formu (private advisory metnine kopyalayın)

### 1. Etki sınıfı

<!-- Birini seçin: -->
<!-- - Yetki aşımı / izin atlatması (policy engine, allowlist) -->
<!-- - Gizli değer sızıntısı (redaction, log, audit, checkpoint) -->
<!-- - Kod yürütme / komut enjeksiyonu (terminal, code, plugin) -->
<!-- - Dosya sistemi sınır aşımı (workspace_root, path allowlist) -->
<!-- - Ağ sınırı (egress, provider hattı) -->
<!-- - Veri bütünlüğü (audit zinciri, storage/checkpoint) -->
<!-- - Hizmet kesintisi (sınırsız döngü, kaynak kotası atlatması) -->

### 2. Etkilenen bileşen

- Crate/modül: (örn. `hermes-tools`, `hermes-plugin-host`, `bin/hermes`)
- Sürüm/commit: (kullandığınız sürüm veya git hash)
- Platform: (OS / toolchain / çalışma modu)

### 3. Etki analizi

Saldırgan modelin ne yapabildiği, hangi ön koşullarla (config, env,
feature bayrakları) mümkün olduğu, etkinin sınırı.

### 4. Tekrar üretme (PoC)

Adım adım; mümkünse offline tekrar (mock provider, gerçek anahtar YOK).
Konfig/gizli değerlerinizi çıkarın — bizimle paylaşmadan önce redakte edin.

### 5. Önerilen çözüm (varsa)

Yama fikri, etkilenen sözleşme (PLAN/docs/ADR bölümü), etkilenen testler.

### 6. Zaman çizelgesi beklentisi

- **İlk yanıt:** 72 saat içinde
- **Düzeltme/yumuşatma hedefi:** yüksek etki için 90 gün içinde
- **Sorumlu ifşa:** koordineli açıklama esastır; düzeltme yayınlanana ve
  üzerinde anlaşılan tarihe kadar ayrıntılar gizli tutulur.

### 7. Katkı/ödül

Projenin bug bounty programı yoktur; katkınıza Security Advisories
tarafısında teşekkür edilir. İsminizin geçmemesini isterseniz belirtin.
