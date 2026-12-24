//! Four independent local member lifetimes. This exercises Warp's side of
//! the parent-owned commit and execution barriers, not a cross-process grant.
use warp_core::member::{
    Manifest, MemberError, Phase, Placement,
    stage::{LocalMember, StageKey},
};

fn manifest() -> Manifest {
    Manifest {
        cell: 1,
        term: 1,
        group: 1,
        generation: 1,
        attempt: 1,
        layout: "host-ring".into(),
        slots: 2,
        expires_ms: 150,
        members: (1..=4)
            .map(|node| Placement {
                node,
                generation: 1,
                devices: 255,
            })
            .collect(),
    }
}

const ALPHA: StageKey<'static> = StageKey {
    tenant: "alpha",
    project: "alpha-one",
    run: "T001",
    epoch: 1,
    attempt: 1,
    phase: 1,
    registration: 2,
};
const BETA: StageKey<'static> = StageKey {
    tenant: "beta",
    project: "beta-one",
    run: "T002",
    ..ALPHA
};

fn worker(rank: usize) -> LocalMember {
    let local = manifest().members[rank];
    let mut member = LocalMember::new(manifest(), local).unwrap();
    assert_eq!(member.prepare(0), Ok(Phase::Prepared));
    assert_eq!(member.activate(0), Ok(Phase::Active));
    member
}

#[test]
fn four_independent_readers_hold_their_original_local_slots_until_exit() {
    let mut workers = [30, 40, 60, 100]
        .into_iter()
        .enumerate()
        .map(|(rank, at)| {
            let mut m = worker(rank);
            let b = m.begin(BETA, 0).unwrap();
            let a = m.begin(ALPHA, 0).unwrap();
            assert_eq!(m.occupied(), 2);
            assert!(m.consume(&a, at - 1).is_err());
            assert_eq!(m.visible(&a, 2, at), Ok(true));
            (m, a, b)
        })
        .collect::<Vec<_>>();
    let mut readers = workers
        .iter_mut()
        .map(|(m, a, _)| m.consume(a, 100).unwrap())
        .collect::<Vec<_>>();
    let last = readers.pop().unwrap();
    drop(readers);
    for (rank, (m, a, b)) in workers.iter_mut().enumerate() {
        assert!(m.consume(a, 101).is_err());
        let result = m.finish(a, 110);
        if rank == 3 {
            assert_eq!(result, Err(MemberError::CleanupPending));
            assert!(m.held(a));
        } else {
            assert_eq!(result, Ok(()));
            assert!(!m.held(a));
        }
        assert!(m.held(b));
    }
    drop(last);
    for (m, a, b) in &mut workers {
        m.finish(a, 130).unwrap();
        assert_eq!(m.occupied(), 1);
        assert!(m.held(b));
        m.transfer_done(b, 2, 130).unwrap();
        m.finish(b, 130).unwrap();
        assert_eq!(m.occupied(), 0);
        assert_eq!(m.release(true, 130), Err(MemberError::WrongPhase));
        m.fence();
        assert_eq!(m.release(false, 130), Err(MemberError::CleanupPending));
        assert_eq!(m.release(true, 130), Ok(Phase::Released));
    }
}

#[test]
fn activation_and_retry_cannot_charge_beyond_the_reserved_slots() {
    let p = manifest().members[0];
    for bad in [
        Placement { generation: 2, ..p },
        Placement { devices: 1, ..p },
        Placement { node: 5, ..p },
    ] {
        assert!(matches!(
            LocalMember::new(manifest(), bad),
            Err(MemberError::WrongBinding)
        ));
    }
    let mut m = LocalMember::new(manifest(), p).unwrap();
    assert_eq!(m.activate(0), Err(MemberError::WrongPhase));
    m.prepare(0).unwrap();
    assert!(m.begin(ALPHA, 0).is_err());
    m.activate(0).unwrap();
    let a = m.begin(ALPHA, 0).unwrap();
    assert!(m.begin(ALPHA, 0).is_err());
    assert!(
        m.begin(
            StageKey {
                registration: 1,
                ..ALPHA
            },
            0
        )
        .is_err()
    );
    assert!(
        m.begin(
            StageKey {
                attempt: 2,
                ..ALPHA
            },
            0
        )
        .is_err()
    );
    assert_eq!(m.occupied(), 1);
    m.begin(BETA, 0).unwrap();
    assert_eq!(m.activate(1), Ok(Phase::Active));
    assert!(
        m.begin(
            StageKey {
                run: "T003",
                ..BETA
            },
            2
        )
        .is_err()
    );
    assert_eq!(m.occupied(), 2);
    assert_eq!(m.visible(&a, 2, 30), Ok(true));
    assert_eq!(m.visible(&a, 2, 31), Err(MemberError::WrongPhase));
    assert_eq!(m.transfer_done(&a, 2, 31), Err(MemberError::WrongPhase));
    m.finish(&a, 100).unwrap();
    m.finish(&a, 100).unwrap();
    assert_eq!(m.occupied(), 1);
    assert!(m.begin(ALPHA, 100).is_err());
    assert!(m.consume(&a, 100).is_err());
    let next = m
        .begin(
            StageKey {
                attempt: 2,
                ..ALPHA
            },
            100,
        )
        .unwrap();
    assert_eq!(m.finish(&a, 100), Err(MemberError::WrongBinding));
    assert_eq!(m.visible(&a, 2, 100), Err(MemberError::WrongBinding));
    assert!(m.held(&next));
    assert_eq!(m.occupied(), 2);
}

#[test]
fn duplicate_or_stale_registration_never_proves_current_transfer_exit() {
    let mut m = worker(3);
    let a = m.begin(ALPHA, 0).unwrap();
    assert_eq!(m.visible(&a, 1, 100), Err(MemberError::WrongBinding));
    assert!(m.consume(&a, 100).is_err());
    assert_eq!(m.transfer_done(&a, 1, 100), Err(MemberError::WrongBinding));
    assert_eq!(m.finish(&a, 100), Err(MemberError::CleanupPending));
    assert!(m.held(&a));
    m.transfer_done(&a, 2, 101).unwrap();
    assert!(m.consume(&a, 101).is_err());
    assert!(m.visible(&a, 2, 101).is_err());
    m.finish(&a, 101).unwrap();
    assert!(!m.held(&a));
    assert_eq!(m.phase(), Phase::Active);
}

#[test]
fn cancel_ninety_blocks_consumption_but_only_the_original_arrival_can_end_the_transfer() {
    let mut m = worker(3);
    let b = m.begin(BETA, 0).unwrap();
    let a = m.begin(ALPHA, 0).unwrap();
    m.visible(&b, 2, 60).unwrap();
    m.cancel(&a, 90).unwrap();
    m.cancel(&a, 90).unwrap();
    assert_eq!(m.finish(&a, 90), Err(MemberError::CleanupPending));
    assert_eq!(m.occupied(), 2);
    assert_eq!(m.visible(&a, 1, 100), Err(MemberError::WrongBinding));
    assert_eq!(m.visible(&a, 2, 100), Ok(false));
    assert!(m.consume(&a, 100).is_err());
    assert!(m.visible(&a, 2, 100).is_err());
    m.finish(&a, 100).unwrap();
    assert!(m.held(&b));
    let beta_reader = m.consume(&b, 100).unwrap();
    assert_eq!(m.occupied(), 1);
    assert_eq!(m.finish(&b, 100), Err(MemberError::CleanupPending));
    drop(beta_reader);
    m.finish(&b, 101).unwrap();
    assert_eq!(m.occupied(), 0);
}

#[test]
fn neither_same_placement_nor_another_rank_can_drain_or_cancel_this_reservation() {
    for other_rank in [0, 1] {
        let mut original = worker(0);
        let prior = original.begin(ALPHA, 0).unwrap();
        let mut current = worker(other_rank);
        let now = current.begin(ALPHA, 0).unwrap();
        assert!(!current.held(&prior));
        assert_eq!(
            current.visible(&prior, 2, 200),
            Err(MemberError::WrongBinding)
        );
        assert_eq!(
            current.transfer_done(&prior, 2, 200),
            Err(MemberError::WrongBinding)
        );
        assert_eq!(current.finish(&prior, 200), Err(MemberError::WrongBinding));
        assert_eq!(current.cancel(&prior, 200), Err(MemberError::WrongBinding));
        assert!(current.consume(&prior, 200).is_err());
        assert_eq!(current.visible(&now, 2, 30), Ok(true));
        let reader = current.consume(&now, 100).unwrap();
        original.transfer_done(&prior, 2, 100).unwrap();
        original.finish(&prior, 100).unwrap();
        original.fence();
        assert_eq!(original.release(true, 100), Ok(Phase::Released));
        assert!(current.held(&now));
        current.fence();
        assert_eq!(current.finish(&now, 100), Err(MemberError::CleanupPending));
        assert_eq!(current.release(true, 100), Err(MemberError::CleanupPending));
        drop(reader);
        current.finish(&now, 130).unwrap();
        assert_eq!(current.release(true, 130), Ok(Phase::Released));
    }
}

#[test]
fn expiry_blocks_new_uses_but_still_requires_release_after_terminal_observations() {
    let mut m = worker(2);
    let a = m.begin(ALPHA, 0).unwrap();
    let b = m.begin(BETA, 0).unwrap();
    m.visible(&a, 2, 60).unwrap();
    assert_eq!(m.cancel(&a, 59), Err(MemberError::ClockRollback));
    assert!(matches!(m.consume(&a, 150), Err(MemberError::Expired)));
    assert_eq!(m.phase(), Phase::Fenced);
    assert_eq!(m.occupied(), 2);
    assert_eq!(m.release(true, 150), Err(MemberError::CleanupPending));
    assert_eq!(m.finish(&a, 149), Err(MemberError::ClockRollback));
    m.finish(&a, 150).unwrap();
    assert_eq!(m.finish(&b, 150), Err(MemberError::CleanupPending));
    m.transfer_done(&b, 2, 151).unwrap();
    assert_eq!(m.release(true, 151), Err(MemberError::CleanupPending));
    m.finish(&b, 151).unwrap();
    assert_eq!(m.release(false, 151), Err(MemberError::CleanupPending));
    assert_eq!(m.release(true, 151), Ok(Phase::Released));
    assert_eq!(m.release(true, 151), Ok(Phase::Released));
    assert!(m.activate(151).is_err());
}

#[test]
fn cancellation_after_visibility_and_after_use_preserves_the_real_last_reader() {
    let mut m = worker(1);
    let a = m.begin(ALPHA, 0).unwrap();
    let b = m.begin(BETA, 0).unwrap();
    m.visible(&a, 2, 40).unwrap();
    m.visible(&b, 2, 40).unwrap();
    m.cancel(&a, 90).unwrap();
    assert!(m.consume(&a, 100).is_err());
    let reader = m.consume(&b, 100).unwrap();
    m.cancel(&b, 100).unwrap();
    m.finish(&a, 100).unwrap();
    assert_eq!(m.finish(&b, 100), Err(MemberError::CleanupPending));
    assert_eq!(m.occupied(), 1);
    drop(reader);
    assert!(m.consume(&b, 130).is_err());
    m.finish(&b, 130).unwrap();
    assert_eq!(m.phase(), Phase::Active);
    assert_eq!(m.occupied(), 0);
}

#[test]
fn equal_run_names_remain_independent_across_projects_and_attempts_cannot_rewind() {
    let mut m = worker(0);
    let a = m.begin(ALPHA, 0).unwrap();
    let b = m
        .begin(
            StageKey {
                project: "alpha-two",
                ..ALPHA
            },
            0,
        )
        .unwrap();
    m.cancel(&a, 90).unwrap();
    assert_eq!(m.visible(&a, 2, 100), Ok(false));
    m.finish(&a, 100).unwrap();
    assert!(m.held(&b));
    assert!(m.visible(&b, 2, 100).unwrap());
    drop(m.consume(&b, 100).unwrap());
    m.finish(&b, 100).unwrap();
    let new = m.begin(StageKey { epoch: 2, ..ALPHA }, 101).unwrap();
    assert!(m.transfer_done(&a, 2, 101).is_err());
    assert!(m.held(&new));
    m.transfer_done(&new, 2, 102).unwrap();
    m.finish(&new, 102).unwrap();
    assert!(
        m.begin(
            StageKey {
                attempt: 3,
                ..ALPHA
            },
            103
        )
        .is_err()
    );
    assert_eq!(m.occupied(), 0);
}

#[test]
fn absent_binding_fields_never_reserve_a_destination() {
    let mut m = worker(2);
    for invalid in [
        StageKey {
            tenant: "",
            ..ALPHA
        },
        StageKey {
            project: "",
            ..ALPHA
        },
        StageKey { run: "", ..ALPHA },
        StageKey {
            attempt: 0,
            ..ALPHA
        },
        StageKey { phase: 0, ..ALPHA },
        StageKey {
            registration: 0,
            ..ALPHA
        },
    ] {
        assert!(matches!(
            m.begin(invalid, 0),
            Err(MemberError::WrongBinding)
        ));
    }
    assert_eq!(m.occupied(), 0);
    let a = m.begin(ALPHA, 1).unwrap();
    assert!(m.held(&a));
}

#[test]
fn fresh_run_zero_cannot_replace_migrated_epoch_one() {
    let mut m = worker(0);
    let first = StageKey { epoch: 0, ..ALPHA };
    let old = m.begin(first, 0).unwrap();
    m.transfer_done(&old, first.registration, 1).unwrap();
    m.finish(&old, 1).unwrap();
    let new = m.begin(ALPHA, 2).unwrap();
    assert!(matches!(
        m.begin(
            StageKey {
                attempt: 2,
                ..first
            },
            3
        ),
        Err(MemberError::WrongBinding)
    ));
    assert!(m.held(&new));
}
