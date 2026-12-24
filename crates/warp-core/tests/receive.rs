use std::sync::Arc;
use tachy_contract_ref::ScopeRef;
use warp_core::member::{
    Manifest, MemberError, Phase, Placement,
    stage::{LocalMember, StageKey, receive::*},
};

const KEY: StageKey<'static> = StageKey {
    tenant: "alpha",
    project: "alpha-one",
    run: "T001",
    epoch: 1,
    attempt: 1,
    phase: 1,
    registration: 1,
};
const DST: Endpoint<'static> = Endpoint {
    scope: ScopeRef {
        tenant_id: "alpha",
        project_id: "alpha-one",
        isolation_domain: "local",
        policy_revision: "token-cell-v1",
    },
    authorization: 1,
    member: Placement {
        node: 1,
        generation: 1,
        devices: 1,
    },
    device: 0,
    port: 0,
    generation: 1,
    registration: 1,
    backend: "host",
    memory: "ram",
    route: "local",
    layout: "host-page-v1",
};
const NEED: Need<'static> = Need {
    destination: DST,
    storage: Storage::Staging,
    bytes: 120,
    materialize: None,
    compute_generation: 1,
    compute_ms: 80,
    expires_ms: 200,
};
const WINDOW: Window<'static> = Window {
    destination: DST,
    storage: Storage::Staging,
    compute: None,
    bytes: 120,
    opens_ms: 0,
    expires_ms: 200,
};
const CURRENT: Window<'static> = Window {
    compute: Some(Compute {
        generation: 1,
        since_ms: 80,
    }),
    ..WINDOW
};

fn receiver(extra: u64) -> Receiver {
    let plan = Manifest {
        cell: 1,
        term: 1,
        group: 1,
        generation: 1,
        attempt: 1,
        layout: DST.layout.into(),
        slots: 2,
        expires_ms: 250,
        members: vec![DST.member],
    };
    let mut m = LocalMember::new(plan, DST.member).unwrap();
    m.prepare(0).unwrap();
    m.activate(0).unwrap();
    Receiver::attach(m, extra).unwrap()
}

#[test]
fn separate_landing_needs_a_real_compute_slot_and_the_last_reader() {
    let mut m = receiver(120);
    let mut rx = m.open(KEY, NEED, WINDOW, 0).unwrap();
    assert_eq!(m.extra_free(), 0);
    m.observe(&mut rx, DST, Event::Sent(120), 10).unwrap();
    assert_eq!(
        m.observe(&mut rx, DST, Event::Synchronized, 11),
        Err(Block::Order)
    );
    assert_eq!(
        m.observe(&mut rx, DST, Event::Written(119), 12),
        Err(Block::Extent)
    );
    m.observe(&mut rx, DST, Event::Written(120), 20).unwrap();
    assert_eq!(
        m.observe(&mut rx, DST, Event::Written(120), 20),
        Err(Block::Order)
    );
    m.observe(&mut rx, DST, Event::Synchronized, 30).unwrap();
    assert_eq!(rx.timeline().visible_ms, Some(30));
    assert_eq!(m.ready(&mut rx, Some(CURRENT), 79), Err(Block::Compute));
    assert_eq!(m.ready(&mut rx, Some(WINDOW), 80), Err(Block::Compute));
    let reader = Arc::new(m.read(&mut rx, Some(CURRENT), 80).unwrap());
    let last = reader.clone();
    assert!(m.read(&mut rx, Some(CURRENT), 80).is_err());
    drop(reader);
    assert_eq!(
        m.finish(&mut rx, 90),
        Err(Block::Member(MemberError::CleanupPending))
    );
    assert_eq!((m.extra_free(), m.occupied()), (0, 1));
    drop(last);
    assert_eq!(m.finish(&mut rx, 100), Ok(true));
    assert_eq!(m.finish(&mut rx, 101), Ok(false));
    assert_eq!((m.extra_free(), m.occupied()), (120, 0));
    m.fence();
    assert_eq!(
        m.release(false, 101),
        Err(Block::Member(MemberError::CleanupPending))
    );
    assert_eq!(m.release(true, 101), Ok(Phase::Released));
}

#[test]
fn shared_storage_waits_and_only_debits_additional_materialization() {
    let mut m = receiver(40);
    let need = Need {
        storage: Storage::Compute,
        materialize: Some(40),
        ..NEED
    };
    let current = Window {
        storage: Storage::Compute,
        ..CURRENT
    };
    assert_eq!(m.open(KEY, need, CURRENT, 0).unwrap_err(), Block::Binding);
    assert_eq!(m.open(KEY, need, current, 79).unwrap_err(), Block::Compute);
    assert_eq!(
        m.open(
            KEY,
            need,
            Window {
                compute: None,
                ..current
            },
            80
        )
        .unwrap_err(),
        Block::Compute
    );
    assert_eq!(
        m.open(
            KEY,
            Need {
                materialize: Some(41),
                ..need
            },
            current,
            80
        )
        .unwrap_err(),
        Block::Capacity
    );
    let mut rx = m.open(KEY, need, current, 80).unwrap();
    assert_eq!(m.extra_free(), 0);
    m.observe(&mut rx, DST, Event::Written(120), 81).unwrap();
    assert_eq!(
        m.observe(&mut rx, DST, Event::Synchronized, 82),
        Err(Block::Order)
    );
    assert_eq!(
        m.observe(&mut rx, DST, Event::Materialized(39), 82),
        Err(Block::Extent)
    );
    m.observe(&mut rx, DST, Event::Materialized(40), 90)
        .unwrap();
    assert_eq!(m.ready(&mut rx, Some(current), 90), Err(Block::Order));
    m.observe(&mut rx, DST, Event::Synchronized, 91).unwrap();
    // Target and send-side callbacks can arrive in either order.
    m.observe(&mut rx, DST, Event::Sent(120), 92).unwrap();
    drop(m.read(&mut rx, Some(current), 92).unwrap());
    assert_eq!(m.finish(&mut rx, 93), Ok(true));
    assert_eq!(m.extra_free(), 40);
}

#[test]
fn wrong_scope_device_extent_or_clock_does_not_spend_the_budget() {
    let mut m = receiver(u64::MAX);
    for dst in [
        Endpoint { device: 64, ..DST },
        Endpoint { device: 1, ..DST },
        Endpoint {
            registration: 2,
            ..DST
        },
        Endpoint {
            authorization: 0,
            ..DST
        },
        Endpoint {
            member: Placement {
                generation: 2,
                ..DST.member
            },
            ..DST
        },
        Endpoint {
            layout: "other",
            ..DST
        },
        Endpoint { route: "", ..DST },
        Endpoint {
            scope: ScopeRef {
                project_id: "other",
                ..DST.scope
            },
            ..DST
        },
    ] {
        assert_eq!(
            m.open(
                KEY,
                Need {
                    destination: dst,
                    ..NEED
                },
                Window {
                    destination: dst,
                    ..WINDOW
                },
                0
            )
            .unwrap_err(),
            Block::Binding
        );
    }
    assert_eq!(
        m.open(
            KEY,
            Need {
                materialize: Some(u64::MAX),
                ..NEED
            },
            WINDOW,
            0
        )
        .unwrap_err(),
        Block::Capacity
    );
    assert_eq!(
        m.open(
            KEY,
            NEED,
            Window {
                bytes: 119,
                ..WINDOW
            },
            0
        )
        .unwrap_err(),
        Block::Capacity
    );
    assert_eq!(
        m.open(
            KEY,
            NEED,
            Window {
                opens_ms: 1,
                ..WINDOW
            },
            0
        )
        .unwrap_err(),
        Block::Window
    );
    assert_eq!(
        m.open(
            KEY,
            NEED,
            Window {
                expires_ms: 80,
                ..WINDOW
            },
            0
        )
        .unwrap_err(),
        Block::Window
    );
    assert_eq!((m.extra_free(), m.occupied()), (u64::MAX, 0));
    let mut rx = m.open(KEY, NEED, WINDOW, 9).unwrap();
    assert_eq!(
        m.observe(&mut rx, DST, Event::Sent(120), 8),
        Err(Block::Member(MemberError::ClockRollback))
    );
    assert_eq!(rx.timeline().sent_ms, None);
}

#[test]
fn foreign_ticket_or_old_registration_never_satisfies_this_target() {
    let mut m = receiver(120);
    let mut other = receiver(120);
    let mut rx = m.open(KEY, NEED, WINDOW, 0).unwrap();
    let mut foreign = other.open(KEY, NEED, WINDOW, 0).unwrap();
    let old = Endpoint {
        registration: 2,
        ..DST
    };
    assert_eq!(
        m.observe(&mut foreign, DST, Event::Written(120), 20),
        Err(Block::Member(MemberError::WrongBinding))
    );
    assert_eq!(
        m.observe(&mut rx, old, Event::Written(120), 30),
        Err(Block::Binding)
    );
    assert_eq!(rx.timeline().written_ms, None);
    m.cancel(&mut rx, 90).unwrap();
    assert_eq!(m.aborted(&mut rx, old, 100), Err(Block::Binding));
    assert!(m.finish(&mut rx, 100).is_err());
    m.aborted(&mut rx, DST, 110).unwrap();
    assert_eq!(m.finish(&mut rx, 111), Ok(true));
    let next = m
        .open(StageKey { attempt: 2, ..KEY }, NEED, WINDOW, 112)
        .unwrap();
    assert_eq!(
        m.finish(&mut rx, 113),
        Err(Block::Member(MemberError::WrongBinding))
    );
    assert_eq!((m.extra_free(), next.timeline().written_ms), (0, None));
}

#[test]
fn cancellation_before_last_sync_stops_only_the_original_attempt() {
    let mut m = receiver(240);
    let b = StageKey {
        tenant: "beta",
        project: "beta-one",
        run: "T002",
        ..KEY
    };
    let mut a = m.open(KEY, NEED, WINDOW, 0).unwrap();
    let mut dst = Endpoint {
        scope: ScopeRef {
            tenant_id: b.tenant,
            project_id: b.project,
            ..DST.scope
        },
        ..DST
    };
    let open_b = |m: &mut Receiver, dst| {
        m.open(
            b,
            Need {
                destination: dst,
                ..NEED
            },
            Window {
                destination: dst,
                ..WINDOW
            },
            0,
        )
    };
    assert_eq!(open_b(&mut m, dst).unwrap_err(), Block::Occupied);
    dst.port = 1;
    let mut beta = open_b(&mut m, dst).unwrap();
    m.observe(&mut beta, dst, Event::Written(120), 20).unwrap();
    m.observe(&mut beta, dst, Event::Synchronized, 30).unwrap();
    m.observe(&mut a, DST, Event::Sent(120), 88).unwrap();
    m.cancel(&mut a, 90).unwrap();
    assert!(m.finish(&mut a, 90).is_err());
    assert_eq!(m.extra_free(), 0);
    m.observe(&mut a, DST, Event::Written(120), 95).unwrap();
    m.observe(&mut a, DST, Event::Synchronized, 100).unwrap();
    assert_eq!(
        (a.timeline().synchronized_ms, a.timeline().visible_ms),
        (Some(100), None)
    );
    assert!(m.read(&mut a, Some(CURRENT), 100).is_err());
    assert_eq!(m.finish(&mut a, 100), Ok(true));
    assert_eq!((m.extra_free(), m.occupied()), (120, 1));
    drop(
        m.read(
            &mut beta,
            Some(Window {
                destination: dst,
                ..CURRENT
            }),
            100,
        )
        .unwrap(),
    );
    assert_eq!(m.finish(&mut beta, 100), Ok(true));
    assert_eq!(m.extra_free(), 240);
}

#[test]
fn recheck_cannot_resurrect_revoked_reassigned_or_expired_observations() {
    for now in [100, 200, 250] {
        for changed in [
            None,
            Some(Window {
                destination: Endpoint {
                    authorization: 2,
                    ..DST
                },
                ..CURRENT
            }),
            Some(Window {
                destination: Endpoint {
                    generation: 2,
                    ..DST
                },
                ..CURRENT
            }),
            Some(Window {
                compute: Some(Compute {
                    generation: 2,
                    since_ms: 80,
                }),
                ..CURRENT
            }),
        ] {
            let mut m = receiver(120);
            let mut rx = m.open(KEY, NEED, WINDOW, 0).unwrap();
            m.observe(&mut rx, DST, Event::Written(120), 30).unwrap();
            m.observe(&mut rx, DST, Event::Synchronized, now).unwrap();
            if now >= 200 {
                assert_eq!(rx.timeline().visible_ms, None);
            }
            assert!(m.read(&mut rx, changed, now).is_err());
            assert!(m.read(&mut rx, Some(CURRENT), now).is_err());
            assert_eq!(m.finish(&mut rx, now), Ok(true));
        }
    }
}

#[test]
fn later_grant_never_covers_a_write_from_before_its_own_lifetime() {
    for storage in [Storage::Staging, Storage::Compute] {
        for replace_grant in [false, true] {
            let mut m = receiver(120);
            let current = Window { storage, ..CURRENT };
            let mut rx = m.open(KEY, Need { storage, ..NEED }, current, 80).unwrap();
            m.observe(&mut rx, DST, Event::Written(120), 81).unwrap();
            m.observe(&mut rx, DST, Event::Synchronized, 82).unwrap();
            let mut renewed = current;
            if replace_grant {
                renewed.opens_ms = 95;
            } else {
                renewed.compute = Some(Compute {
                    generation: 1,
                    since_ms: 95,
                });
            }
            // Independent staging can predate the compute slot, never its own grant.
            if storage == Storage::Staging && !replace_grant {
                drop(m.read(&mut rx, Some(renewed), 100).unwrap());
            } else {
                assert_eq!(m.ready(&mut rx, Some(renewed), 100), Err(Block::Window));
                assert!(m.read(&mut rx, Some(current), 100).is_err());
            }
            assert_eq!(m.finish(&mut rx, 101), Ok(true));
        }
    }
}

#[test]
fn shortened_deadline_while_waiting_never_grows_back() {
    // A short grant incompatible with the expected slot, and a valid
    // shortening which becomes binding on a later poll.
    for expiry in [60, 90] {
        let mut m = receiver(120);
        let mut rx = m.open(KEY, NEED, WINDOW, 0).unwrap();
        m.observe(&mut rx, DST, Event::Written(120), 20).unwrap();
        m.observe(&mut rx, DST, Event::Synchronized, 30).unwrap();
        let early = Window {
            expires_ms: expiry,
            ..WINDOW
        };
        let block = if expiry <= 80 {
            Block::Window
        } else {
            Block::Compute
        };
        assert_eq!(m.ready(&mut rx, Some(early), 50), Err(block));
        assert!(m.read(&mut rx, Some(CURRENT), 90).is_err());
        assert_eq!(m.finish(&mut rx, 91), Ok(true));
    }
}

#[test]
fn independent_storage_allows_unknown_not_mismatched_compute_registration() {
    let mut m = receiver(120);
    let wrong = Window {
        compute: Some(Compute {
            generation: 2,
            since_ms: 0,
        }),
        ..WINDOW
    };
    assert_eq!(m.open(KEY, NEED, wrong, 0).unwrap_err(), Block::Binding);
    assert_eq!(m.extra_free(), 120);
    assert!(m.open(KEY, NEED, WINDOW, 0).is_ok());
}
