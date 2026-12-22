//! Single-use dispatch, even when nodes and dispatchers race.
use super::*;
use std::sync::Barrier;

#[test]
fn registration_precedes_work_and_failed_checks_do_not_claim_the_attempt() {
    let f = Fixture::new();
    let a = f.unregistered(&f.route());
    let mut agent = node();
    let mut start = |g: &ExecutionGrant<'_>, now| {
        agent.start_verified_activation(&a, g, &f.plan, &f.facts(), now)
    };
    assert!(matches!(
        start(&f.grant(), 22),
        Err(ProviderError::NotActive)
    ));
    assert!(a.id().bind_execution("unverified").is_err());
    let digest = f.grant().execution_digest().unwrap();
    a.id().bind_execution(&digest).unwrap();
    for other in [&digest[..], NAMESPACE] {
        assert!(a.id().bind_execution(other).is_err());
    }
    assert!(start(&f.grant(), 20).is_err());
    let changed = ExecutionGrant {
        not_before_ms: 11,
        ..f.grant()
    };
    assert!(start(&changed, 22).is_err());
    let mut task = start(&f.grant(), 22).unwrap();
    assert!(matches!(
        start(&f.grant(), 22),
        Err(ProviderError::AlreadyStarted)
    ));
    assert!(matches!(
        node().start_verified_activation(&a, &f.grant(), &f.plan, &f.facts(), 22),
        Err(ProviderError::AlreadyStarted)
    ));
    task.accept_prefill(&f.grant(), &f.facts(), &f.receipt(), 24)
        .unwrap();
    let proof = task
        .publish(
            &f.grant(),
            &f.facts(),
            &f.output(&f.plan, &f.grant(), 25),
            26,
        )
        .unwrap();
    assert!(a.id().matches(&proof));
    assert!(!f.assignment(&f.route()).id().matches(&proof));
    assert!(!a.id().fence());
    assert!(!a.id().stopped_without_publication());
}

#[test]
fn issuer_fence_is_final_before_registration_start_prefill_or_publication() {
    let f = Fixture::new();
    let a = f.unregistered(&f.route());
    assert!(a.id().fence());
    assert!(
        a.id()
            .bind_execution(&f.grant().execution_digest().unwrap())
            .is_err()
    );
    assert!(a.id().stopped_without_publication());
    for stage in 0..3 {
        let a = f.assignment(&f.route());
        let mut agent = node();
        let mut start = || agent.start_verified_activation(&a, &f.grant(), &f.plan, &f.facts(), 22);
        if stage == 0 {
            assert!(a.id().fence());
            assert!(matches!(start(), Err(ProviderError::NotActive)));
        } else {
            let mut t = start().unwrap();
            if stage == 2 {
                t.accept_prefill(&f.grant(), &f.facts(), &f.receipt(), 24)
                    .unwrap();
            }
            assert!(a.id().fence());
            if stage == 1 {
                assert!(
                    t.accept_prefill(&f.grant(), &f.facts(), &f.receipt(), 24)
                        .is_err()
                );
                assert!(!t.decode_started());
            }
            let output = f.output(&f.plan, &f.grant(), 25);
            assert!(t.publish(&f.grant(), &f.facts(), &output, 26).is_err());
            assert!(!t.published());
        }
        assert!(a.id().fence());
        assert!(a.id().stopped_without_publication());
    }
}

#[test]
fn exactly_one_of_cancellation_and_publication_can_win() {
    let f = Fixture::new();
    let output = f.output(&f.plan, &f.grant(), 25);
    for _ in 0..32 {
        let a = f.assignment(&f.route());
        let mut task = node()
            .start_verified_activation(&a, &f.grant(), &f.plan, &f.facts(), 22)
            .unwrap();
        task.accept_prefill(&f.grant(), &f.facts(), &f.receipt(), 24)
            .unwrap();
        let ready = Barrier::new(2);
        let (stopped, published) = std::thread::scope(|s| {
            let stop = s.spawn(|| {
                ready.wait();
                a.id().fence()
            });
            ready.wait();
            let proof = task.publish(&f.grant(), &f.facts(), &output, 26);
            (stop.join().unwrap(), proof)
        });
        assert_ne!(stopped, published.is_ok());
        assert_eq!(published.is_ok(), task.published());
        if let Ok(r) = published {
            assert!(a.id().matches(&r));
        }
        assert_eq!(stopped, a.id().stopped_without_publication());
        assert_eq!(stopped, a.id().fence());
        assert!(task.publish(&f.grant(), &f.facts(), &output, 27).is_err());
    }
}

#[test]
fn only_a_committed_result_closes_the_run_for_other_attempts() {
    let f = Fixture::new();
    let run = RunPublication::default();
    let digest = f.grant().execution_digest().unwrap();
    let register = || {
        let a = f.with_publication(&f.route(), &run);
        a.id().bind_execution(&digest).unwrap();
        a
    };
    let start = |assignment: &LocalAssignment| {
        node().start_verified_activation(assignment, &f.grant(), &f.plan, &f.facts(), 22)
    };
    let pending = register();
    let mut before_prefill = start(&register()).unwrap();
    let prepare = || {
        let a = register();
        let mut t = start(&a).unwrap();
        t.accept_prefill(&f.grant(), &f.facts(), &f.receipt(), 24)
            .unwrap();
        (a, t)
    };
    let output = f.output(&f.plan, &f.grant(), 25);
    // Future evidence, the exact completion deadline and cancellation must
    // never use up a Run's slot. A fresh funded retry can still complete.
    for now in [24, 60, 26] {
        let (a, mut t) = prepare();
        if now == 26 {
            assert!(a.id().fence());
        }
        assert!(t.publish(&f.grant(), &f.facts(), &output, now).is_err());
        assert!(run.is_open());
    }
    let (other, mut racing) = prepare();
    let (winner, mut retry) = prepare();
    let proof = retry.publish(&f.grant(), &f.facts(), &output, 26).unwrap();
    assert!(winner.id().matches(&proof));
    assert!(!other.id().matches(&proof));
    assert!(!run.is_open());
    assert!(racing.publish(&f.grant(), &f.facts(), &output, 27).is_err());
    assert!(other.id().fence());
    assert!(other.id().stopped_without_publication());
    assert!(
        before_prefill
            .accept_prefill(&f.grant(), &f.facts(), &f.receipt(), 27)
            .is_err()
    );
    assert!(start(&pending).is_err());
    assert!(
        f.with_publication(&f.route(), &run)
            .id()
            .bind_execution(&digest)
            .is_err()
    );
    // The same names on a separate admission do not share the latch.
    assert!(
        f.decode()
            .publish(&f.grant(), &f.facts(), &output, 26)
            .is_ok()
    );
}
