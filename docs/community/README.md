# Topluluk şablonları — entegratöre not

Bu dizin, GitHub topluluk şablonlarının **kaynaklarını** taşır. Hedef
konumlar (entegratör birleştirmesinde **uygulandı**):

| Kaynak dosya | Depodaki yeri | Durum |
| --- | --- | --- |
| `ISSUE_TEMPLATE-bug.md` | `.github/ISSUE_TEMPLATE/bug_report.md` | ✅ taşındı (git mv) |
| `ISSUE_TEMPLATE-feature.md` | `.github/ISSUE_TEMPLATE/feature_request.md` | ✅ taşındı (git mv) |
| `ISSUE_TEMPLATE-security-report.md` | `.github/ISSUE_TEMPLATE/` içine **KOYULMAZ** — güvenlik bildirimi public issue DEĞİLDİR; içerik SECURITY.md + private advisory akışında kalır (dosya yalnız şablon kaynağıdır) | ✅ kaynak olarak burada kaldı |
| `PULL_REQUEST_TEMPLATE.md` | `.github/PULL_REQUEST_TEMPLATE.md` | ✅ taşındı (git mv) |

Kurallar:

- Şablonlar `CONTRIBUTING.md` ve `SECURITY.md` ile hizalıdır; bu iki dosya
  güncellenirse şablonlar da gözden geçirilmelidir.
- GitHub `Issue Forms` (YAML) kullanılmak istenirse mevcut Markdown
  `name/about/labels` ön-blok yapı korunarak çevrilir.
- Etiket adları (`bug`, `enhancement`, `docs`, `security-sensitive`)
  depo etiket setiyle hizalanmalıdır; yoksa entegratör oluşturur.
