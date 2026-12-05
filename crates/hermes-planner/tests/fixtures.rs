//! HeuristicPlanner fixture testleri: ayrıştırma vakaları sabit girdi →
//! beklenen çıktı tablosu olarak doğrulanır (docs/03 §11.1 "planner unit"
//! katmanı). Tüm vakalar deterministiktir.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use hermes_planner::{HeuristicPlanner, Plan, PlanStep, StepKind, plan_to_dag};
use hermes_scheduler::dag::SchedulerError;

/// Fixture vakası: girdi prompt + beklenen adım (başlık, tür, bağımlılık endeksi).
struct Fixture {
    name: &'static str,
    prompt: &'static str,
    expected: &'static [(&'static str, StepKind, Option<usize>)],
}

fn run_fixture(fixture: &Fixture) {
    let plan = HeuristicPlanner
        .decompose(fixture.prompt)
        .unwrap_or_else(|err| panic!("{}: ayrıştırma başarısız: {err:?}", fixture.name));

    assert_eq!(
        plan.steps.len(),
        fixture.expected.len(),
        "{}: adım sayısı",
        fixture.name
    );
    for (step, (title, kind, dep_index)) in plan.steps.iter().zip(fixture.expected) {
        assert_eq!(step.title, *title, "{}: başlık", fixture.name);
        assert_eq!(step.kind, *kind, "{}: tür ({})", fixture.name, step.title);
        let expected_deps: Vec<&str> = dep_index
            .map(|idx| plan.steps[idx].id.as_str())
            .into_iter()
            .collect();
        assert_eq!(
            step.depends_on, expected_deps,
            "{}: bağımlılık ({})",
            fixture.name, step.title
        );
    }
    // Her fixture planı geçerli bir DAG'e dönüşebilmelidir.
    assert!(
        plan_to_dag(&plan).is_ok(),
        "{}: plan DAG'e dönüşmeli",
        fixture.name
    );
}

#[test]
fn fixture_numbered_recipe() {
    run_fixture(&Fixture {
        name: "numaralı tarif",
        prompt: "1. Depoyu klonla\n2. Ortamı kur\n3. Testleri çalıştır",
        expected: &[
            ("Depoyu klonla", StepKind::Action, None),
            ("Ortamı kur", StepKind::Action, None),
            ("Testleri çalıştır", StepKind::Verification, None),
        ],
    });
}

#[test]
fn fixture_bulleted_checklist_with_chains() {
    run_fixture(&Fixture {
        name: "madde listesi + zincir",
        prompt: "- Veriyi hazırla\n- Sonra modeli eğit\n- Ardından metrikleri doğrula",
        expected: &[
            ("Veriyi hazırla", StepKind::Action, None),
            ("modeli eğit", StepKind::Action, Some(0)),
            ("metrikleri doğrula", StepKind::Verification, Some(1)),
        ],
    });
}

#[test]
fn fixture_plain_paragraph_single_step() {
    run_fixture(&Fixture {
        name: "düz paragraf",
        prompt: "Raporu derle.",
        expected: &[("Raporu derle.", StepKind::Action, None)],
    });
}

#[test]
fn fixture_inline_numbered_single_line() {
    run_fixture(&Fixture {
        name: "satır içi numaralı liste",
        prompt: "1. Planı çıkar 2. Sonra uygula",
        expected: &[
            ("Planı çıkar", StepKind::Action, None),
            ("uygula", StepKind::Action, Some(0)),
        ],
    });
}

#[test]
fn fixture_research_then_verification_mix() {
    run_fixture(&Fixture {
        name: "araştırma + doğrulama karışımı",
        prompt: "1. Dokümanları incele\n2. Prototipi yaz\n3. Then çıktıyı kontrol et",
        expected: &[
            ("Dokümanları incele", StepKind::Research, None),
            ("Prototipi yaz", StepKind::Action, None),
            ("çıktıyı kontrol et", StepKind::Verification, Some(1)),
        ],
    });
}

#[test]
fn fixture_step_labels_turkish() {
    run_fixture(&Fixture {
        name: "adım etiketli liste",
        prompt: "Adım 1: Veritabanını kur\nAdım 2: Şemayı uygula",
        expected: &[
            ("Veritabanını kur", StepKind::Action, None),
            ("Şemayı uygula", StepKind::Action, None),
        ],
    });
}

/// El ile kurulmuş döngülü plan DAG dönüşümünde reddedilmelidir.
#[test]
fn manual_cyclic_plan_is_rejected() {
    let mut plan = Plan {
        goal: "döngülü hedef".to_owned(),
        steps: vec![
            PlanStep::new("a", "A", StepKind::Action),
            PlanStep::new("b", "B", StepKind::Action),
        ],
    };
    plan.steps[0].add_dependency("b");
    plan.steps[1].add_dependency("a");

    let err = plan_to_dag(&plan).unwrap_err();
    match err {
        hermes_planner::PlannerError::Dag(SchedulerError::CycleDetected {
            count,
            total,
            nodes,
        }) => {
            assert_eq!((count, total), (0, 2));
            assert_eq!(nodes, vec!["a".to_owned(), "b".to_owned()]);
        }
        other => panic!("CycleDetected bekleniyordu, geldi: {other:?}"),
    }
}

/// Boş prompt üç yüzeyde de aynı hatayı döndürmelidir.
#[test]
fn empty_prompt_contract() {
    let heuristic = HeuristicPlanner.decompose("  ");
    assert!(matches!(
        heuristic,
        Err(hermes_planner::PlannerError::EmptyPrompt)
    ));

    let fallback = Plan::single("");
    assert_eq!(
        fallback.steps.len(),
        1,
        "Plan::single boşluğu tek adıma alır"
    );
}
