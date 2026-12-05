//! Deterministik sezgisel ayrıştırıcı: prompt'u adım listesine böler,
//! "sonra"/"ardından" anahtar sözcüklerinden bağımlılık çıkarır. LLM'sizdir.

use crate::error::PlannerError;
use crate::plan::{Plan, PlanStep, StepKind, slugify};

/// Adım türü çıkarımında doğrulama anahtar sözcükleri (küçük harf eşleşmesi).
const VERIFICATION_KEYWORDS: &[&str] = &[
    "doğrula",
    "doğrulama",
    "kontrol",
    "test",
    "onayla",
    "verify",
    "check",
    "review",
];

/// Adım türü çıkarımında araştırma anahtar sözcükleri.
const RESEARCH_KEYWORDS: &[&str] = &[
    "araştır",
    "araştırma",
    "incele",
    "analiz",
    "research",
    "explore",
];

/// Bağımlılık çıkarımında adım başında aranan anahtar sözcükler
/// (parity: base-hermes `sonra` zincirleme talimatları; İngilizce `then` dahil).
///
/// ASCII varyantları (`sonrasinda`, `ardindan`) Türkçe klavyesiz terminallerde
/// diakritik'siz yazılan girdileri de yakalar; sınır denetimi (`sonra` önekinin
/// `sonrasinda`'yı yanlış yutmasını) engellediği için sıralama serbesttir.
const DEPENDENCY_KEYWORDS: &[&str] = &[
    "sonra",
    "sonrasında",
    "sonrasinda",
    "ardından",
    "ardindan",
    "then",
    "daha sonra",
];

/// LLM'siz, deterministik görev ayrıştırıcı.
///
/// Ayrıştırma kuralı (dokümante edilmiş ve test edilmiş):
///
/// 1. Satır satır gezilir; **numaralı** (`1.`, `2)`, `Adım 3:`) veya
///    **madde işaretli** (`-`, `*`, `•`) satırlar yeni adım açar. Tek satırda
///    birden çok numaralı marker varsa satır içi bölme uygulanır.
/// 2. En az iki işaretli satır yoksa prompt **tek adıma** düşer
///    ([`Plan::single`] davranışı).
/// 3. Adım metni `sonra` / `sonrasında` / `ardından` / `daha sonra` / `then`
///    anahtar sözcüğüyle başlıyorsa anahtar sözcük düşürülür ve adım önceki
///    adıma bağımlı kılınır.
/// 4. Adım türü anahtar sözcük sezgisidir: doğrulama → [`StepKind::Verification`],
///    araştırma → [`StepKind::Research`], kalan → [`StepKind::Action`].
#[derive(Debug, Clone, Copy, Default)]
pub struct HeuristicPlanner;

impl HeuristicPlanner {
    /// Prompt'u [`Plan`]e ayrıştırır; boş prompt hata döner.
    ///
    /// # Hatalar
    /// [`PlannerError::EmptyPrompt`] — prompt boş/yalnız boşluk.
    pub fn decompose(&self, prompt: &str) -> Result<Plan, PlannerError> {
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            return Err(PlannerError::EmptyPrompt);
        }

        let steps = parse_steps(trimmed);
        Ok(Plan {
            goal: trimmed.to_owned(),
            steps,
        })
    }

    /// Adım metninden tür çıkarımı (deterministik anahtar sözcük tablolu).
    #[must_use]
    pub fn infer_kind(title: &str) -> StepKind {
        let lowered = title.to_lowercase();
        if VERIFICATION_KEYWORDS.iter().any(|kw| lowered.contains(kw)) {
            StepKind::Verification
        } else if RESEARCH_KEYWORDS.iter().any(|kw| lowered.contains(kw)) {
            StepKind::Research
        } else {
            StepKind::Action
        }
    }
}

/// Prompt metninden [`PlanStep`] listesi üretir (yukarıdaki kural tablosu).
pub(crate) fn parse_steps(trimmed: &str) -> Vec<PlanStep> {
    let lines: Vec<&str> = trimmed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    if let Some(markers) = collect_marked(&lines) {
        return build_steps(markers);
    }

    // Tek satırda numaralı liste ("1. a 2. b"): satır içi bölme dener.
    if lines.len() == 1
        && let Some(parts) = split_inline_numbered(lines[0])
        && parts.len() >= 2
    {
        return build_steps(parts);
    }

    vec![PlanStep::new(
        slugify(trimmed).unwrap_or_else(|| "adim".to_owned()),
        trimmed.to_owned(),
        HeuristicPlanner::infer_kind(trimmed),
    )]
}

/// İşaretli satırları toplar; iki ve üzeri işaretli satır varsa metinlerini döner.
fn collect_marked(lines: &[&str]) -> Option<Vec<String>> {
    let mut marked = Vec::new();
    for line in lines {
        if let Some(text) = strip_marker(line) {
            marked.push(text);
        }
    }
    if marked.len() >= 2 {
        Some(marked)
    } else {
        None
    }
}

/// Satır başındaki liste marker'ını (numara/madde) düşürüp gövde metnini döner.
fn strip_marker(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Madde işaretleri (sonrasında en az bir boşluk beklenir; `--bayrak`
    // ve `*vurgu*` gibi kullanımlar adım sanılmaz).
    for bullet in ["-", "*", "•", "–"] {
        if let Some(rest) = trimmed.strip_prefix(bullet)
            && rest.starts_with(char::is_whitespace)
        {
            let body = rest.trim_start();
            return (!body.is_empty()).then(|| body.to_owned());
        }
    }

    // "Adım 3: ..." / "Step 3: ..." (büyük/küçük harf duyarsız, ASCII sınırlı).
    for label in ["adım", "step"] {
        if let Some(rest) = starts_with_case_insensitive(trimmed, label) {
            let after_label = rest
                .trim_start()
                .trim_start_matches(|ch: char| ch.is_ascii_digit())
                .trim_start();
            let body = after_label
                .trim_start_matches([':', ')', '.', '-'])
                .trim_start();
            if !body.is_empty() {
                return Some(body.to_owned());
            }
        }
    }

    // "1. ..." / "12) ..."
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && digits <= 3 {
        let after_digits = trimmed.get(digits..).unwrap_or("");
        match after_digits.chars().next() {
            Some('.') | Some(')') => {
                let body = after_digits.get(1..).unwrap_or("").trim_start();
                if !body.is_empty() {
                    return Some(body.to_owned());
                }
            }
            _ => {}
        }
    }
    None
}

/// `text` `label` ile başlıyorsa (ASCII büyük/küçük harf duyarsız) etiket
/// sonrası dilimi döner; `label` içindeki ASCII olmayan karakterler
/// (örn. `ı`) bayt-düzeyinde birebir karşılaştırılır.
fn starts_with_case_insensitive<'a>(text: &'a str, label: &str) -> Option<&'a str> {
    if text.len() >= label.len()
        && text
            .get(..label.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(label))
    {
        text.get(label.len()..)
    } else {
        None
    }
}

/// Tek satır içi numaralı listeyi böler ("1. a 2. b" → ["a", "b"]).
/// Marker'lar satır başında veya boşluktan sonra gelmek zorundadır.
fn split_inline_numbered(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    let bytes: Vec<(usize, char)> = trimmed.char_indices().collect();
    let mut cuts: Vec<usize> = Vec::new();

    for (idx, (byte_idx, ch)) in bytes.iter().enumerate() {
        if !ch.is_ascii_digit() {
            continue;
        }
        // Marker satır başında veya boşluktan sonra gelmeli.
        let boundary_ok = idx == 0 || bytes[idx - 1].1.is_whitespace();
        if !boundary_ok {
            continue;
        }
        // Rakam dizisinin sonunu bul.
        let mut end = idx;
        while end < bytes.len() && bytes[end].1.is_ascii_digit() {
            end += 1;
        }
        if end >= bytes.len() {
            continue;
        }
        match bytes[end].1 {
            '.' | ')' if end + 1 < bytes.len() && bytes[end + 1].1.is_whitespace() => {
                cuts.push(*byte_idx);
            }
            _ => {}
        }
    }

    if cuts.len() < 2 {
        return None;
    }
    let mut parts = Vec::with_capacity(cuts.len());
    for (i, start) in cuts.iter().enumerate() {
        let from = *start;
        let to = cuts.get(i + 1).copied().unwrap_or(trimmed.len());
        let segment = trimmed
            .get(from..to)
            .and_then(strip_marker)
            .unwrap_or_default();
        if !segment.is_empty() {
            parts.push(segment);
        }
    }
    (parts.len() >= 2).then_some(parts)
}

/// Ham adım metinlerinden [`PlanStep`] listesi kurar: slug id (çakışmada
/// `-2` eki), tür çıkarımı ve bağımlılık anahtar sözcükleri uygulanır.
fn build_steps(texts: Vec<String>) -> Vec<PlanStep> {
    let mut steps: Vec<PlanStep> = Vec::with_capacity(texts.len());
    let mut used_ids: Vec<String> = Vec::with_capacity(texts.len());

    for text in texts {
        let (title, depends_on_previous) = strip_dependency_keyword(&text);
        let kind = HeuristicPlanner::infer_kind(&title);

        let base = slugify(&title).unwrap_or_else(|| "adim".to_owned());
        let mut id = base.clone();
        let mut suffix = 2;
        while used_ids.iter().any(|used| used == &id) {
            id = format!("{base}-{suffix}");
            suffix += 1;
        }
        used_ids.push(id.clone());

        let mut step = PlanStep::new(id, title, kind);
        if depends_on_previous && let Some(previous) = steps.last() {
            step.add_dependency(previous.id.clone());
        }
        steps.push(step);
    }
    steps
}

/// Adım metni bağımlılık anahtar sözcüğüyle başlıyorsa anahtar sözcüğü ve
/// ardındaki ayırıcıları düşürür; `true` ile "önceki adıma bağımlı" işareti döner.
fn strip_dependency_keyword(text: &str) -> (String, bool) {
    let lowered = text.to_lowercase();
    let mut keyword_bytes = None;
    for keyword in DEPENDENCY_KEYWORDS {
        // "daha sonra" gibi çok kelimeliler önce sınanır; her keyword
        // kelime sınırıyla başlamalı ve en az bir boşlukla bitmelidir.
        if let Some(after) = lowered.strip_prefix(keyword) {
            let boundary = after
                .chars()
                .next()
                .is_some_and(|ch| ch.is_whitespace() || matches!(ch, ':' | ',' | '-' | '.'));
            if boundary {
                keyword_bytes = Some(keyword.len());
                break;
            }
        }
    }

    let Some(keyword_len) = keyword_bytes else {
        return (text.trim().to_owned(), false);
    };

    // Bayt uzunlukları lowercase metinde ölçüldü; orijinal metinden aynı
    // uzunlukta kesmek güvenli değildir (Türkçe İ gibi çok baytlı harfler).
    // Bu yüzden kesim lowercase'ten değil, karakter sayımıyla yapılır.
    let keyword_chars = lowered
        .get(..keyword_len)
        .map(|prefix| prefix.chars().count())
        .unwrap_or(0);
    let remainder: String = text
        .chars()
        .skip(keyword_chars)
        .collect::<String>()
        .trim_start()
        .trim_start_matches([':', ',', '-', '.'])
        .trim_start()
        .to_owned();
    // Anahtar sözcükten sonra metin kalmadıysa ("2. Sonra") başlığı olduğu
    // gibi koru; bağımlılık zinciri yine kurulur.
    if remainder.is_empty() {
        (text.trim().to_owned(), true)
    } else {
        (remainder, true)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::plan::plan_to_dag;

    #[test]
    fn numbered_lines_become_steps() {
        let plan = HeuristicPlanner
            .decompose("1. Depoyu klonla\n2. Bağımlılıkları kur\n3. Testleri çalıştır")
            .unwrap();
        assert_eq!(plan.step_count(), 3);
        assert_eq!(plan.steps[0].title, "Depoyu klonla");
        assert_eq!(plan.steps[1].title, "Bağımlılıkları kur");
        assert_eq!(plan.steps[2].title, "Testleri çalıştır");
        assert_eq!(plan.steps[0].kind, StepKind::Action);
        assert_eq!(plan.steps[2].kind, StepKind::Verification);
        // Numaralı satırlar sırayla zaten "sonra" gelir; bağımlılık yalnız
        // anahtar sözcük görünce kurulur.
        assert!(plan.steps.iter().all(|s| s.depends_on.is_empty()));
    }

    #[test]
    fn bullets_and_step_labels_parse() {
        let plan = HeuristicPlanner
            .decompose("- Ön araştırma\n* Uygulamayı yaz\nAdım 3: Sonucu doğrula")
            .unwrap();
        assert_eq!(plan.step_count(), 3);
        assert_eq!(plan.steps[0].kind, StepKind::Research);
        assert_eq!(plan.steps[2].kind, StepKind::Verification);
        assert_eq!(plan.steps[2].title, "Sonucu doğrula");
    }

    #[test]
    fn inline_numbered_line_splits() {
        let plan = HeuristicPlanner
            .decompose("1. A'yı hazırla 2. Sonra B'yi çalıştır")
            .unwrap();
        assert_eq!(plan.step_count(), 2);
        assert_eq!(plan.steps[1].depends_on, vec![plan.steps[0].id.clone()]);
        assert_eq!(plan.steps[1].title, "B'yi çalıştır");
    }

    #[test]
    fn plain_paragraph_falls_back_to_single_step() {
        let prompt = "Raporu derle ve özetle.";
        let plan = HeuristicPlanner.decompose(prompt).unwrap();
        assert_eq!(plan.step_count(), 1);
        assert_eq!(plan.steps[0].title, prompt);
        assert_eq!(plan.steps[0].kind, StepKind::Action);
        // Tek adım: DAG doğrulaması da geçmeli.
        assert!(plan_to_dag(&plan).is_ok());
    }

    #[test]
    fn sonra_creates_chain_dependency() {
        let plan = HeuristicPlanner
            .decompose("1. Sunucuyu başlat\n2. Sonra health-check doğrula")
            .unwrap();
        assert_eq!(plan.step_count(), 2);
        assert_eq!(plan.steps[1].depends_on, vec![plan.steps[0].id.clone()]);
        // Anahtar sözcük başlıktan düşürülmüş olmalı.
        assert_eq!(plan.steps[1].title, "health-check doğrula");
        let dag = plan_to_dag(&plan).unwrap();
        assert_eq!(
            dag.topological_order().unwrap(),
            vec![plan.steps[0].id.clone(), plan.steps[1].id.clone()]
        );
    }

    #[test]
    fn ardından_ve_then_keywords_chain() {
        let plan = HeuristicPlanner
            .decompose("1. Veriyi çek\n2. Ardından raporu yaz\n3. Then paylaş")
            .unwrap();
        assert_eq!(plan.steps[1].depends_on, vec![plan.steps[0].id.clone()]);
        assert_eq!(plan.steps[2].depends_on, vec![plan.steps[1].id.clone()]);
        assert_eq!(plan.steps[2].title, "paylaş");
    }

    #[test]
    fn ascii_variants_of_turkish_keywords_chain() {
        // Diakritik'siz yazım ("Ardindan" vs "Ardından") yaygın terminal
        // gerçekliğidir; ASCII varyantları aynı zinciri kurmalıdır.
        let plan = HeuristicPlanner
            .decompose("1. Depoyu hazirla\n2. Sonra testleri dogrula\n3. Ardindan raporu yaz")
            .unwrap();
        assert_eq!(plan.step_count(), 3);
        assert_eq!(plan.steps[1].depends_on, vec![plan.steps[0].id.clone()]);
        assert_eq!(plan.steps[2].depends_on, vec![plan.steps[1].id.clone()]);
        // Anahtar sözcükler başlıklardan düşürülmüş olmalı.
        assert_eq!(plan.steps[2].title, "raporu yaz");
        let dag = plan_to_dag(&plan).unwrap();
        assert_eq!(dag.waves().len(), 3, "zincir dalga başına bir adım");
    }

    #[test]
    fn sonra_mid_sentence_does_not_chain() {
        let plan = HeuristicPlanner
            .decompose("1. Yarın sonra topla\n2. Toplantıyı başlat")
            .unwrap();
        // "Yarın sonra topla" başlangıçta keyword taşımaz; zincir kurulmaz.
        assert!(plan.steps[0].depends_on.is_empty());
        assert!(plan.steps[1].depends_on.is_empty());
    }

    #[test]
    fn empty_prompt_is_rejected() {
        assert_eq!(
            HeuristicPlanner.decompose("   \n\t ").unwrap_err(),
            PlannerError::EmptyPrompt
        );
        assert_eq!(
            HeuristicPlanner.decompose("").unwrap_err(),
            PlannerError::EmptyPrompt
        );
    }

    #[test]
    fn duplicate_titles_get_unique_slugs() {
        let plan = HeuristicPlanner
            .decompose("1. Çalıştır\n2. Çalıştır")
            .unwrap();
        assert_ne!(plan.steps[0].id, plan.steps[1].id);
        assert_eq!(plan.steps[1].id, format!("{}-2", plan.steps[0].id));
    }

    #[test]
    fn decompose_is_deterministic() {
        let prompt = "1. A yap\n2. Sonra B yap\n- C doğrula";
        let first = HeuristicPlanner.decompose(prompt).unwrap();
        let second = HeuristicPlanner.decompose(prompt).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn mixed_markers_and_blanks_are_tolerated() {
        let prompt = "Görev listesi:\n\n1.  Birinci adım\n\n2)  İkinci adım\n";
        let plan = HeuristicPlanner.decompose(prompt).unwrap();
        assert_eq!(plan.step_count(), 2);
        assert_eq!(plan.steps[0].title, "Birinci adım");
        assert_eq!(plan.steps[1].title, "İkinci adım");
    }

    #[test]
    fn goal_keeps_trimmed_prompt() {
        let plan = HeuristicPlanner.decompose("  çıplak hedef  ").unwrap();
        assert_eq!(plan.goal, "çıplak hedef");
    }
}
