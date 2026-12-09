# Topluluk şablonları — entegratöre not

Bu dizin, GitHub topluluk şablonlarının **taslaklarını** taşır. Hedef
konum (entegratör birleştirmesinde):

| Bu dizindeki dosya | Depoda gitmesi gereken yer |
| --- | --- |
| `ISSUE_TEMPLATE-bug.md` | `.github/ISSUE_TEMPLATE/bug_report.md` |
| `ISSUE_TEMPLATE-feature.md` | `.github/ISSUE_TEMPLATE/feature_request.md` |
| `ISSUE_TEMPLATE-security-report.md` | `.github/ISSUE_TEMPLATE/` içine **KOYULMAZ** — güvenlik bildirimi public issue DEĞİLDİR; içerik SECURITY.md + private advisory akışında kalır (dosya yalnız şablon kaynağıdır) |
| `PULL_REQUEST_TEMPLATE.md` | `.github/PULL_REQUEST_TEMPLATE.md` (kök düzey) |

Kurallar:

- Şablonlar `CONTRIBUTING.md` ve `SECURITY.md` ile hizalıdır; bu iki dosya
  güncellenirse şablonlar da gözden geçirilmelidir.
- GitHub `Issue Forms` (YAML) kullanılmak istenirse mevcut Markdown
  `name/about/labels` ön-blok yapı korunarak çevrilir.
- Etiket adları (`bug`, `enhancement`, `docs`, `security-sensitive`)
  depo etiket setiyle hizalanmalıdır; yoksa entegratör oluşturur.
