//! TurnPhase state machine geçiş tablosu testleri (tablo testleri; saf fonksiyon).

use hermes_agent::budget::BudgetLedger;
use hermes_agent::core_types::Usage;
use hermes_agent::error::AgentError;
use hermes_agent::interrupt::{InterruptCause, InterruptHandle};
use hermes_agent::turn::{TurnPhase, TurnSignal, transition};
use std::time::Duration;

#[test]
fn mutlu_yol_gecis_zinciri() -> Result<(), AgentError> {
    let mut phase = TurnPhase::Idle;
    let mut step = |signal: TurnSignal| -> Result<TurnPhase, AgentError> {
        phase = transition(phase, signal)?;
        Ok(phase)
    };

    assert_eq!(step(TurnSignal::Start)?, TurnPhase::Preparing);
    assert_eq!(step(TurnSignal::ContextReady)?, TurnPhase::AwaitingModel);
    assert_eq!(
        step(TurnSignal::ToolCallsReceived)?,
        TurnPhase::ProcessingToolCalls
    );
    assert_eq!(
        step(TurnSignal::ApprovalRequired)?,
        TurnPhase::WaitingApproval
    );
    assert_eq!(
        step(TurnSignal::ApprovalGranted)?,
        TurnPhase::ProcessingToolCalls
    );
    assert_eq!(
        step(TurnSignal::ToolRoundCompleted)?,
        TurnPhase::AwaitingModel
    );
    assert_eq!(step(TurnSignal::ModelResponded)?, TurnPhase::Finalizing);
    assert_eq!(step(TurnSignal::Finalized)?, TurnPhase::Completed);
    assert!(phase.is_terminal());
    Ok(())
}

#[test]
fn final_yanit_nokta_yolu() -> Result<(), AgentError> {
    // Tool'suz turn: Idle → Preparing → AwaitingModel → Finalizing → Completed
    let mut phase = TurnPhase::Idle;
    for signal in [
        TurnSignal::Start,
        TurnSignal::ContextReady,
        TurnSignal::ModelResponded,
        TurnSignal::Finalized,
    ] {
        phase = transition(phase, signal)?;
    }
    assert_eq!(phase, TurnPhase::Completed);
    Ok(())
}

#[test]
fn onay_reddi_finalizing_e_duser() -> Result<(), AgentError> {
    let mut phase = TurnPhase::Idle;
    for signal in [
        TurnSignal::Start,
        TurnSignal::ContextReady,
        TurnSignal::ToolCallsReceived,
    ] {
        phase = transition(phase, signal)?;
    }
    assert_eq!(phase, TurnPhase::ProcessingToolCalls);
    phase = transition(phase, TurnSignal::ApprovalRequired)?;
    assert_eq!(phase, TurnPhase::WaitingApproval);
    phase = transition(phase, TurnSignal::ApprovalDenied)?;
    assert_eq!(phase, TurnPhase::Finalizing);
    Ok(())
}

#[test]
fn gecersiz_gecisler_rededilir() {
    for (phase, signal) in [
        (TurnPhase::Idle, TurnSignal::ModelResponded),
        (TurnPhase::Idle, TurnSignal::ContextReady),
        (TurnPhase::Idle, TurnSignal::Interrupted),
        (TurnPhase::Idle, TurnSignal::BudgetExhausted),
        (TurnPhase::Preparing, TurnSignal::ToolCallsReceived),
        (TurnPhase::AwaitingModel, TurnSignal::ToolRoundCompleted),
        (TurnPhase::AwaitingModel, TurnSignal::Start),
        (TurnPhase::ProcessingToolCalls, TurnSignal::ContextReady),
        (TurnPhase::WaitingApproval, TurnSignal::ContextReady),
        (TurnPhase::Finalizing, TurnSignal::BudgetExhausted),
        (TurnPhase::Finalizing, TurnSignal::ToolCallsReceived),
        (TurnPhase::Completed, TurnSignal::Start),
        (TurnPhase::Completed, TurnSignal::Interrupted),
        (TurnPhase::Failed, TurnSignal::BudgetExhausted),
        (
            TurnPhase::Cancelled,
            TurnSignal::Fail {
                reason: "tekrar".to_owned(),
            },
        ),
    ] {
        match transition(phase, signal.clone()) {
            Err(AgentError::InvalidTransition { from, event }) => {
                assert_eq!(from, phase);
                assert_eq!(event, signal);
            }
            other => panic!("geçiş reddedilmeliydi ama: {other:?} (faz: {phase:?})"),
        }
    }
}

#[test]
fn butce_ve_interrupt_kisa_yollari() -> Result<(), AgentError> {
    // Bütçe aktif herhangi bir fazdan Finalizing'e gider.
    for phase in [
        TurnPhase::Preparing,
        TurnPhase::AwaitingModel,
        TurnPhase::ProcessingToolCalls,
        TurnPhase::WaitingApproval,
    ] {
        assert_eq!(
            transition(phase, TurnSignal::BudgetExhausted)?,
            TurnPhase::Finalizing
        );
    }
    // İnterrupt aktif fazlardan ve Finalizing'den Cancelled'a gider.
    for phase in [
        TurnPhase::Preparing,
        TurnPhase::AwaitingModel,
        TurnPhase::ProcessingToolCalls,
        TurnPhase::WaitingApproval,
        TurnPhase::Finalizing,
    ] {
        assert_eq!(
            transition(phase, TurnSignal::Interrupted)?,
            TurnPhase::Cancelled
        );
    }
    // Fail aktif fazlardan ve Finalizing'den Failed'a gider.
    for phase in [
        TurnPhase::Preparing,
        TurnPhase::AwaitingModel,
        TurnPhase::ProcessingToolCalls,
        TurnPhase::WaitingApproval,
        TurnPhase::Finalizing,
    ] {
        let failed = transition(
            phase,
            TurnSignal::Fail {
                reason: "deneme".to_owned(),
            },
        )?;
        assert_eq!(failed, TurnPhase::Failed);
    }
    Ok(())
}

#[test]
fn iterasyon_limiti_doldugunda_tukenir() {
    let mut ledger = BudgetLedger::new(3, None);
    assert!(!ledger.is_exhausted());
    for expected in [1, 2, 3] {
        assert_eq!(ledger.charge_iteration(), expected);
    }
    assert!(ledger.is_exhausted());
    assert_eq!(ledger.remaining_iterations(), 0);
    // Sınır aşılınca da sayaç taşmaz: saturating artışa devam eder (u32::MAX'e dek).
    ledger.charge_iteration();
    assert_eq!(ledger.iteration_count(), 4);
    assert_eq!(ledger.remaining_iterations(), 0);
}

#[test]
fn deadline_gecmisse_tukenir() {
    let mut ledger = BudgetLedger::new(50, Some(Duration::from_secs(60)));
    assert!(!ledger.is_exhausted());
    ledger.override_deadline(Some(std::time::Instant::now()));
    assert!(ledger.is_exhausted());
    ledger.override_deadline(None);
    assert!(!ledger.is_exhausted());
}

#[test]
fn wrapup_esigi_yuzde_seksen() {
    assert_eq!(hermes_agent::WRAPUP_THRESHOLD_RATIO, 0.8);

    let mut ledger = BudgetLedger::new(10, None);
    for _ in 0..7 {
        ledger.charge_iteration();
    }
    assert!(!ledger.wrapup_threshold_reached());
    ledger.charge_iteration(); // 8/10 = %80
    assert!(ledger.wrapup_threshold_reached());
}

#[test]
fn wrapup_esigi_duvar_saati() {
    let mut ledger = BudgetLedger::new(100, Some(Duration::from_secs(10)));
    assert!(!ledger.wrapup_threshold_reached());
    // Kalan süre toplam bütçenin %20'sinin altına indiğinde eşik geçilir.
    ledger.override_deadline(Some(std::time::Instant::now() + Duration::from_secs(1)));
    assert!(ledger.wrapup_threshold_reached());
}

#[test]
fn usage_birikimi_satüre_edilir() {
    let mut ledger = BudgetLedger::new(10, None);
    ledger.consume_usage(Usage {
        input_tokens: 10,
        output_tokens: 5,
        cache_read_tokens: 1,
        cache_write_tokens: 2,
        ..Usage::default()
    });
    ledger.consume_usage(Usage {
        input_tokens: 7,
        output_tokens: 3,
        cache_read_tokens: 0,
        cache_write_tokens: u64::MAX,
        ..Usage::default()
    });
    let usage = ledger.usage();
    assert_eq!(usage.input_tokens, 17);
    assert_eq!(usage.output_tokens, 8);
    assert_eq!(usage.cache_read_tokens, 1);
    assert_eq!(usage.cache_write_tokens, u64::MAX); // saturating: taşma yok
}

#[test]
fn sifir_butce_hemen_tukenir() {
    let ledger = BudgetLedger::new(0, None);
    assert!(ledger.is_exhausted());
    assert!(ledger.wrapup_threshold_reached());
}

#[test]
fn interrupt_sebep_tasir_ilk_sebep_kazanir() {
    let handle = InterruptHandle::new();
    assert_eq!(handle.cause(), None);
    assert!(!handle.is_cancelled());

    handle.cancel(InterruptCause::UserRequested);
    assert!(handle.is_cancelled());
    assert_eq!(handle.cause(), Some(InterruptCause::UserRequested));

    handle.cancel(InterruptCause::PolicyViolation);
    assert_eq!(handle.cause(), Some(InterruptCause::UserRequested));
}

#[tokio::test]
async fn iptal_beklemesi_aninda_doner() {
    let handle = InterruptHandle::new();
    let child = handle.child_token();
    assert!(!child.is_cancelled());

    handle.cancel(InterruptCause::BudgetExhausted);
    handle.cancelled().await;

    assert!(handle.is_cancelled());
    assert!(child.is_cancelled()); // parent iptal, çocuğa yayılır
    assert_eq!(handle.cause(), Some(InterruptCause::BudgetExhausted));
}
