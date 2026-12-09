<!-- Entegratör notu: bu dosya `.github/PULL_REQUEST_TEMPLATE.md` olarak
     depo kökünde yayınlanır. Başka PR şablonu (örn. release) gerekiyorsa
     `.github/pull_request_template.md` çoklu şablon düzenine geçilir. -->

## Ne yapıyor bu değişiklik?

<!-- 2-5 madde: neyin değiştiği, hangi sorunu çözdüğü. -->

İlgili issue/PLAN bağlantısı: (yoksa boş bırakın)

## Sahiplik/kapsam

- [ ] Bu PR yalnız kendi worktree'min sahiplik alanına dokunuyor.
- [ ] Paylaşılan kök dosyalara (kök `Cargo.toml`, `README`, `CHANGELOG`,
      `PLAN`, `ROADMAP`, `.github/`, `base-hermes/`) dokunmadım (dokunulduysa
      koordinatör onayı aşağıda notlandı).
- [ ] `Cargo.lock` commit edilmedi.

## Kalite kapısı (zorunlu)

- [ ] `cargo test --workspace` yeşil (uzun koşumlarda `*> log` dosyasından
      alınmış özet eklenir).
- [ ] `cargo clippy --all-targets -- -D warnings` temiz.
- [ ] `cargo fmt --all --check` temiz.
- [ ] Yeni public API'ler dokümanlı (`missing_docs`).
- [ ] `unsafe` yok (workspace kuralı: `forbid`).

## Test kanıtı

```
(test özeti: kaç test, hangi crate, offline mı? Hata düzeltmelerinde
 hatayı yakalayan yeni/eklenen testi işaretleyin.)
```

## Benchmark / performans iddiası

- [ ] Performans iddiası YOK (sadece davranış değişikliği) — bu kutuyu
      işaretleyin ve devam edin.
- [ ] Performans iddiası VAR: BENCHMARKS.md protokolüne göre koşum yapıldı;
      ham çıktı `crates/hermes-runtime/benches/data/` altına sürümlandı;
      tablo hücreleri sürümlenmiş çıktıyla birebir. (Elle yazılmış sayı
      yayınlanmaz.)

## Commit düzeni

- [ ] Commit'ler `phase<N>(<harf>): <özet>` formatında ve mantıksal gruplar
      hâlinde.

## Entegratör için notlar

<!-- Merge sırası önerisi, çakışma uyarıları, takip eden işler. -->
