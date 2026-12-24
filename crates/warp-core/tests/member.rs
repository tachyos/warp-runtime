use warp_core::member::{Cleanup, Lease, Manifest, Phase, Placement};

fn plan() -> Manifest {
    Manifest {
        cell: 1,
        term: 2,
        group: 3,
        generation: 7,
        attempt: 1,
        layout: "ring-test".into(),
        slots: 2,
        expires_ms: 100,
        members: vec![Placement {
            node: 1,
            generation: 7,
            devices: 3,
        }],
    }
}

#[test]
fn invalid_identity_or_ambiguous_inventory_cannot_be_reserved() {
    let mut p = plan();
    p.members.clear();
    assert!(Lease::reserve(p).is_err());
    let mut p = plan();
    p.members.push(p.members[0]);
    assert!(Lease::reserve(p).is_err());
    let mut p = plan();
    p.members[0].devices = 0;
    assert!(Lease::reserve(p).is_err());
    let mut p = plan();
    p.term = 0;
    assert!(Lease::reserve(p).is_err());
}

#[test]
fn only_this_reservation_can_activate_a_prepared_member_before_expiry() {
    let (lease, mut members) = Lease::reserve(plan()).unwrap();
    let original = plan().members[0];
    let mut member = members.pop().unwrap();
    assert!(member.activate(&lease, original, 0).is_err());
    assert!(
        member
            .prepare(
                &lease,
                Placement {
                    generation: 6,
                    ..original
                },
                1
            )
            .is_err()
    );
    assert!(
        member
            .prepare(
                &lease,
                Placement {
                    devices: 1,
                    ..original
                },
                1
            )
            .is_err()
    );
    for _ in 0..2 {
        assert_eq!(member.prepare(&lease, original, 2), Ok(Phase::Prepared));
    }
    for other in [
        plan(),
        Manifest { term: 1, ..plan() },
        Manifest {
            layout: "other".into(),
            ..plan()
        },
    ] {
        assert!(
            member
                .activate(&Lease::reserve(other).unwrap().0, original, 3)
                .is_err()
        );
    }
    assert!(
        member
            .activate(
                &lease,
                Placement {
                    generation: 8,
                    ..original
                },
                3
            )
            .is_err()
    );
    assert_eq!(member.activate(&lease, original, 3), Ok(Phase::Active));
    assert_eq!(member.activate(&lease, original, 4), Ok(Phase::Active));
    assert!(member.activate(&lease, original, 100).is_err());
    assert_eq!(member.phase(), Phase::Fenced);
    assert!(member.prepare(&lease, original, 5).is_err());
}

#[test]
fn fencing_stops_use_but_does_not_prove_resource_return() {
    let (lease, mut members) = Lease::reserve(plan()).unwrap();
    let local = plan().members[0];
    let mut member = members.pop().unwrap();
    let proof = Cleanup {
        member: local,
        stopped: true,
        transfers_done: true,
        readers_gone: true,
        devices_returned: true,
    };
    assert!(member.release(&lease, lease.cleanup(proof)).is_err());
    member.fence();
    assert!(
        member
            .release(&Lease::reserve(plan()).unwrap().0, lease.cleanup(proof))
            .is_err()
    );
    for partial in [
        Cleanup {
            stopped: false,
            ..proof
        },
        Cleanup {
            transfers_done: false,
            ..proof
        },
        Cleanup {
            readers_gone: false,
            ..proof
        },
        Cleanup {
            devices_returned: false,
            ..proof
        },
        Cleanup {
            member: Placement {
                generation: 6,
                ..local
            },
            ..proof
        },
    ] {
        assert!(member.release(&lease, lease.cleanup(partial)).is_err());
        assert_eq!(member.phase(), Phase::Fenced);
    }
    assert_eq!(
        member.release(&lease, lease.cleanup(proof)),
        Ok(Phase::Released)
    );
    member.fence();
    assert_eq!(
        member.release(&lease, lease.cleanup(proof)),
        Ok(Phase::Released)
    );
    assert!(member.prepare(&lease, local, 1).is_err());
}

#[test]
fn a_clock_rollback_or_cleanup_from_an_identical_reservation_cannot_reset_a_member() {
    let local = plan().members[0];
    let (old, _) = Lease::reserve(plan()).unwrap();
    let (lease, mut locals) = Lease::reserve(plan()).unwrap();
    let mut member = locals.pop().unwrap();
    member.prepare(&lease, local, 90).unwrap();
    assert!(member.activate(&lease, local, 1).is_err());
    assert_eq!(member.phase(), Phase::Prepared);
    assert_eq!(member.activate(&lease, local, 91), Ok(Phase::Active));
    member.fence();
    let facts = Cleanup {
        member: local,
        stopped: true,
        transfers_done: true,
        readers_gone: true,
        devices_returned: true,
    };
    assert!(member.release(&lease, old.cleanup(facts)).is_err());
    assert_eq!(member.phase(), Phase::Fenced);
    assert_eq!(
        member.release(&lease, lease.cleanup(facts)),
        Ok(Phase::Released)
    );
    assert_eq!(
        member.release(&lease, lease.cleanup(facts)),
        Ok(Phase::Released)
    );
}
