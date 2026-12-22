//! WR4 synthetic NodeAgent traces. No driver, device, mapping or credentials.
use tachy_contract_ref::ScopeRef;
use warp_core::memory::*;
use warp_core::{ActivationIdentity, NodeAgent};

const BYTES: u64 = 4096;
const USES: [MemoryUse; 5] = [
    MemoryUse::Device,
    MemoryUse::Transfer,
    MemoryUse::Consumer,
    MemoryUse::Mapping,
    MemoryUse::Registration,
];

fn identity() -> ActivationIdentity {
    ActivationIdentity {
        activation_id: "attempt-a".into(),
        run_id: "run".into(),
        tenant_id: "tenant-a".into(),
        run_epoch: 0,
        attempt: 1,
        fencing_token: "synthetic-fence".into(),
    }
}

fn grant<'a>(id: &'a ActivationIdentity, observer: &'a MemoryObserver) -> MemoryGrant<'a> {
    MemoryGrant {
        instance: observer.instance(),
        scope: ScopeRef {
            tenant_id: &id.tenant_id,
            project_id: "campus",
            isolation_domain: "retrieval",
            policy_revision: "policy-17",
        },
        identity: id,
        device_id: "device-0",
        device_epoch: 1,
        environment_epoch: 1,
        isolation: MemoryIsolation::Shared,
        lease_id: "memory-1",
        lease_epoch: 3,
        slot: 0,
        generation: 1,
        revocation_epoch: 1,
        not_before_ms: 22,
        expires_at_ms: 30,
    }
}

fn fixture(slots: u16) -> (NodeAgent, ScopedMemoryPool, MemoryObserver) {
    let node = NodeAgent::new("m6-local", 1);
    let (pool, observer) = ScopedMemoryPool::synthetic(
        &node,
        "device-0",
        1,
        MemoryIsolation::Shared,
        BYTES,
        slots,
        1,
    )
    .unwrap();
    (node, pool, observer)
}

#[test]
fn cancellation_requires_every_reference_to_drain_and_current_proof() {
    let id = identity();
    for reason in [
        MemoryStop::Cancel,
        MemoryStop::ProcessExit,
        MemoryStop::Complete,
    ] {
        let (node, mut pool, observer) = fixture(1);
        let grant = grant(&id, &observer);
        let lease = pool.reserve(&observer, &node, &grant, 22).unwrap();
        assert!(pool.cleanup_request(&lease, 22).is_err());
        let work = USES.map(|kind| pool.begin(&node, &lease, &grant, kind, 22).unwrap());
        pool.stop(&lease, reason, 23).unwrap();
        assert!(
            pool.begin(&node, &lease, &grant, MemoryUse::Device, 23)
                .is_err()
        );
        assert!(pool.settle(&work[3], 23).is_err());
        assert!(pool.settle(&work[4], 23).is_err());
        for op in work {
            assert_eq!(pool.free_bytes(), 0);
            assert!(pool.cleanup_request(&lease, 23).is_err());
            pool.settle(&op, 23).unwrap();
            assert!(pool.settle(&op, 23).is_err());
        }
        let request = pool.cleanup_request(&lease, 23).unwrap();
        assert_eq!(pool.free_bytes(), 0);
        let proof = observer
            .observe_cleanup(&node, &request, CleanupOutcome::Zeroed, 23)
            .unwrap();
        assert_eq!(pool.free_bytes(), 0);
        assert_eq!(pool.confirm(&proof, 23), Ok(BYTES));
        assert!(pool.confirm(&proof, 23).is_err());
        assert_eq!(pool.free_bytes(), BYTES);
        assert_eq!(pool.generation(0), Ok(2));
    }
}

#[test]
fn exact_expiry_fences_but_never_credits_or_allows_clock_rollback() {
    let (node, mut pool, observer) = fixture(1);
    let id = identity();
    let grant = grant(&id, &observer);
    assert!(pool.reserve(&observer, &node, &grant, 21).is_err());
    let lease = pool.reserve(&observer, &node, &grant, 22).unwrap();
    let op = pool
        .begin(&node, &lease, &grant, MemoryUse::Transfer, 29)
        .unwrap();
    assert!(
        pool.begin(&node, &lease, &grant, MemoryUse::Transfer, 30)
            .is_err()
    );
    assert!(
        pool.begin(&node, &lease, &grant, MemoryUse::Transfer, 29)
            .is_err()
    );
    assert!(pool.cleanup_request(&lease, 30).is_err());
    assert_eq!(pool.free_bytes(), 0);
    pool.settle(&op, 30).unwrap();
    let request = pool.cleanup_request(&lease, 30).unwrap();
    assert!(
        observer
            .observe_cleanup(&node, &request, CleanupOutcome::Zeroed, 29)
            .is_err()
    );
    let proof = observer
        .observe_cleanup(&node, &request, CleanupOutcome::Zeroed, 31)
        .unwrap();
    assert!(pool.confirm(&proof, 30).is_err());
    assert_eq!(pool.confirm(&proof, 31), Ok(BYTES));
    assert!(
        pool.reserve(
            &observer,
            &node,
            &MemoryGrant {
                generation: 2,
                ..grant
            },
            31
        )
        .is_err()
    );
}

#[test]
fn one_wrong_field_never_authorizes_work() {
    let (node, mut pool, observer) = fixture(2);
    let id = identity();
    let valid = grant(&id, &observer);
    let lease = pool.reserve(&observer, &node, &valid, 22).unwrap();
    let other = ActivationIdentity {
        tenant_id: "tenant-b".into(),
        ..id.clone()
    };
    for bad in [
        grant(&other, &observer),
        MemoryGrant {
            scope: ScopeRef {
                project_id: "archive",
                ..valid.scope
            },
            ..valid
        },
        MemoryGrant {
            scope: ScopeRef {
                isolation_domain: "archive-private",
                ..valid.scope
            },
            ..valid
        },
        MemoryGrant {
            scope: ScopeRef {
                policy_revision: "policy-18",
                ..valid.scope
            },
            ..valid
        },
        MemoryGrant {
            device_id: "device-1",
            ..valid
        },
        MemoryGrant {
            device_epoch: 2,
            ..valid
        },
        MemoryGrant {
            environment_epoch: 2,
            ..valid
        },
        MemoryGrant {
            isolation: MemoryIsolation::Dedicated,
            ..valid
        },
        MemoryGrant {
            lease_id: "other",
            ..valid
        },
        MemoryGrant {
            lease_epoch: 4,
            ..valid
        },
        MemoryGrant {
            generation: 2,
            ..valid
        },
        MemoryGrant { slot: 1, ..valid },
        MemoryGrant {
            revocation_epoch: 2,
            ..valid
        },
        MemoryGrant {
            not_before_ms: 21,
            ..valid
        },
        MemoryGrant {
            expires_at_ms: 31,
            ..valid
        },
    ] {
        assert!(
            pool.begin(&node, &lease, &bad, MemoryUse::Consumer, 22)
                .is_err()
        );
    }
    for stale in [
        ActivationIdentity {
            activation_id: "attempt-b".into(),
            ..id.clone()
        },
        ActivationIdentity {
            run_id: "other".into(),
            ..id.clone()
        },
        ActivationIdentity {
            run_epoch: 1,
            ..id.clone()
        },
        ActivationIdentity {
            attempt: 2,
            ..id.clone()
        },
        ActivationIdentity {
            fencing_token: "old".into(),
            ..id.clone()
        },
    ] {
        assert!(
            pool.begin(
                &node,
                &lease,
                &grant(&stale, &observer),
                MemoryUse::Consumer,
                22
            )
            .is_err()
        );
    }
    assert_eq!(pool.free_bytes(), BYTES);
    pool.stop(&lease, MemoryStop::Cancel, 23).unwrap();
    assert!(pool.cleanup_request(&lease, 23).is_ok());
}

#[test]
fn same_named_pool_does_not_share_grants_work_or_cleanup() {
    let (node, mut pool, observer) = fixture(1);
    let (_, mut other, witness) = fixture(1);
    let id = identity();
    let original = grant(&id, &observer);
    let second = grant(&id, &witness);
    assert!(other.reserve(&witness, &node, &original, 22).is_err());
    assert!(other.reserve(&observer, &node, &second, 22).is_err());
    let lease = pool.reserve(&observer, &node, &original, 22).unwrap();
    let rebuilt = other.reserve(&witness, &node, &second, 22).unwrap();
    assert!(
        other
            .begin(&node, &rebuilt, &original, MemoryUse::Consumer, 22)
            .is_err()
    );
    assert!(
        other
            .begin(&node, &lease, &second, MemoryUse::Consumer, 22)
            .is_err()
    );
    let old = pool
        .begin(&node, &lease, &original, MemoryUse::Consumer, 22)
        .unwrap();
    let current = other
        .begin(&node, &rebuilt, &second, MemoryUse::Consumer, 22)
        .unwrap();
    assert!(other.stop(&lease, MemoryStop::Cancel, 22).is_err());
    assert!(other.settle(&old, 22).is_err());
    other.stop(&rebuilt, MemoryStop::Cancel, 22).unwrap();
    assert!(other.cleanup_request(&rebuilt, 22).is_err());
    pool.stop(&lease, MemoryStop::Cancel, 22).unwrap();
    pool.settle(&old, 22).unwrap();
    let request = pool.cleanup_request(&lease, 22).unwrap();
    assert!(
        witness
            .observe_cleanup(&node, &request, CleanupOutcome::Zeroed, 22)
            .is_err()
    );
    let proof = observer
        .observe_cleanup(&node, &request, CleanupOutcome::Zeroed, 22)
        .unwrap();
    other.settle(&current, 22).unwrap();
    let new_request = other.cleanup_request(&rebuilt, 22).unwrap();
    assert!(other.confirm(&proof, 22).is_err());
    assert_eq!(other.free_bytes(), 0);
    assert_eq!(pool.confirm(&proof, 22), Ok(BYTES));
    let new_proof = witness
        .observe_cleanup(&node, &new_request, CleanupOutcome::Zeroed, 22)
        .unwrap();
    assert_eq!(other.confirm(&new_proof, 22), Ok(BYTES));
}

#[test]
fn same_address_after_cross_domain_reuse_rejects_old_generation() {
    let (node, mut pool, observer) = fixture(1);
    let id = identity();
    let original = grant(&id, &observer);
    let lease = pool.reserve(&observer, &node, &original, 22).unwrap();
    let work = pool
        .begin(&node, &lease, &original, MemoryUse::Registration, 22)
        .unwrap();
    assert!(pool.settle(&work, 22).is_err());
    pool.stop(&lease, MemoryStop::Cancel, 22).unwrap();
    pool.settle(&work, 22).unwrap();
    let request = pool.cleanup_request(&lease, 22).unwrap();
    let proof = observer
        .observe_cleanup(&node, &request, CleanupOutcome::Zeroed, 22)
        .unwrap();
    let mut archived = MemoryGrant {
        generation: 2,
        ..original
    };
    archived.scope.project_id = "archive";
    archived.scope.isolation_domain = "archive-private";
    assert!(pool.reserve(&observer, &node, &archived, 22).is_err());
    assert_eq!(pool.confirm(&proof, 22), Ok(BYTES));
    assert!(pool.reserve(&observer, &node, &original, 22).is_err());
    let new = pool.reserve(&observer, &node, &archived, 22).unwrap();
    assert!(pool.stop(&lease, MemoryStop::Cancel, 22).is_err());
    assert!(pool.settle(&work, 22).is_err());
    assert!(pool.confirm(&proof, 22).is_err());
    assert!(
        pool.begin(&node, &new, &original, MemoryUse::Device, 22)
            .is_err()
    );
    assert_eq!(pool.state(&new), Ok(MemoryState::Active));
    assert_eq!(pool.free_bytes(), 0);
    let current = pool
        .begin(&node, &new, &archived, MemoryUse::Device, 22)
        .unwrap();
    pool.settle(&current, 22).unwrap();
}

#[test]
fn reconnected_pool_needs_new_evidence_and_fresh_authority() {
    let (node, mut pool, observer) = fixture(2);
    let id = identity();
    let g = grant(&id, &observer);
    let first = pool.reserve(&observer, &node, &g, 22).unwrap();
    let second_grant = MemoryGrant {
        lease_id: "memory-2",
        slot: 1,
        ..g
    };
    let second = pool.reserve(&observer, &node, &second_grant, 22).unwrap();
    let transfer = pool
        .begin(&node, &second, &second_grant, MemoryUse::Transfer, 22)
        .unwrap();
    pool.stop(&first, MemoryStop::Cancel, 22).unwrap();
    let request = pool.cleanup_request(&first, 22).unwrap();
    let proof = observer
        .observe_cleanup(&node, &request, CleanupOutcome::Zeroed, 22)
        .unwrap();
    pool.observe(&observer, &node, 1, 1, false, 23).unwrap();
    assert_eq!(
        pool.state(&second),
        Ok(MemoryState::Draining(MemoryStop::Disconnected))
    );
    assert!(pool.confirm(&proof, 23).is_err());
    assert!(pool.cleanup_request(&first, 23).is_err());
    assert_eq!(pool.free_bytes(), 0);
    pool.observe(&observer, &node, 1, 1, true, 24).unwrap();
    assert!(pool.confirm(&proof, 24).is_err());
    assert!(pool.cleanup_request(&second, 24).is_err());
    pool.settle(&transfer, 24).unwrap();
    assert_eq!(
        pool.state(&second),
        Ok(MemoryState::Quarantined(MemoryStop::Disconnected))
    );
    let fresh = pool.cleanup_request(&first, 24).unwrap();
    let receipt = observer
        .observe_cleanup(&node, &fresh, CleanupOutcome::Zeroed, 24)
        .unwrap();
    assert_eq!(pool.confirm(&receipt, 24), Ok(BYTES));
    let old_cursor = MemoryGrant { generation: 2, ..g };
    assert!(pool.reserve(&observer, &node, &old_cursor, 24).is_err());
    pool.observe(&observer, &node, 1, 2, true, 25).unwrap();
    let new = MemoryGrant {
        revocation_epoch: 2,
        ..old_cursor
    };
    let active = pool.reserve(&observer, &node, &new, 25).unwrap();
    assert!(pool.observe(&observer, &node, 1, 1, true, 25).is_err());
    assert!(pool.observe(&observer, &node, 1, 3, true, 24).is_err());
    assert_eq!(pool.state(&active), Ok(MemoryState::Active));
    let pending = pool.cleanup_request(&second, 25).unwrap();
    let receipt = observer
        .observe_cleanup(&node, &pending, CleanupOutcome::Zeroed, 25)
        .unwrap();
    pool.observe(&observer, &node, 1, 3, true, 25).unwrap();
    assert!(pool.confirm(&receipt, 25).is_err());
    assert!(
        pool.begin(&node, &active, &new, MemoryUse::Device, 25)
            .is_err()
    );
    assert_eq!(
        pool.state(&active),
        Ok(MemoryState::Quarantined(MemoryStop::Revoked))
    );
    assert_eq!(pool.free_bytes(), 0);
}

#[test]
fn device_or_environment_reset_destroys_only_after_drain_and_fresh_proof() {
    for (device_epoch, environment_epoch) in [(2, 1), (1, 2)] {
        let (node, mut pool, observer) = fixture(2);
        let id = identity();
        let original = grant(&id, &observer);
        let lease = pool.reserve(&observer, &node, &original, 22).unwrap();
        let second = MemoryGrant {
            lease_id: "memory-2",
            slot: 1,
            ..original
        };
        let active = pool.reserve(&observer, &node, &second, 22).unwrap();
        let work = pool
            .begin(&node, &active, &second, MemoryUse::Device, 22)
            .unwrap();
        pool.stop(&lease, MemoryStop::Complete, 22).unwrap();
        let pending = pool.cleanup_request(&lease, 22).unwrap();
        let pre_reset = observer
            .observe_cleanup(&node, &pending, CleanupOutcome::Destroyed, 22)
            .unwrap();
        let reset = NodeAgent::new("m6-local", environment_epoch);
        pool.observe(&observer, &reset, device_epoch, 1, true, 23)
            .unwrap();
        assert!(pool.observe(&observer, &node, 1, 1, true, 23).is_err());
        assert!(pool.confirm(&pre_reset, 23).is_err());
        assert!(pool.cleanup_request(&active, 23).is_err());
        assert_eq!(
            pool.state(&active),
            Ok(MemoryState::Draining(MemoryStop::DeviceReset))
        );
        pool.settle(&work, 23).unwrap();
        for target in [&active, &lease] {
            let request = pool.cleanup_request(target, 24).unwrap();
            let weak = observer
                .observe_cleanup(&reset, &request, CleanupOutcome::Zeroed, 24)
                .unwrap();
            assert!(pool.confirm(&weak, 24).is_err());
            let retry = pool.cleanup_request(target, 24).unwrap();
            let receipt = observer
                .observe_cleanup(&reset, &retry, CleanupOutcome::Destroyed, 24)
                .unwrap();
            assert_eq!(pool.confirm(&receipt, 24), Ok(BYTES));
        }
        assert_eq!(pool.free_bytes(), 2 * BYTES);
        let stale = MemoryGrant {
            generation: 2,
            ..original
        };
        assert!(pool.reserve(&observer, &reset, &stale, 24).is_err());
        let fresh = MemoryGrant {
            device_epoch,
            environment_epoch,
            ..stale
        };
        assert!(pool.reserve(&observer, &reset, &fresh, 24).is_ok());
    }
}

#[test]
fn missing_invalid_replaced_and_late_proofs_leave_charge_intact() {
    let (node, mut pool, observer) = fixture(1);
    let id = identity();
    let g = grant(&id, &observer);
    let lease = pool.reserve(&observer, &node, &g, 22).unwrap();
    pool.observe(&observer, &node, 1, 1, true, 30).unwrap();
    assert_eq!(
        pool.state(&lease),
        Ok(MemoryState::Quarantined(MemoryStop::Expired))
    );
    for outcome in [CleanupOutcome::Failed, CleanupOutcome::Unknown] {
        let request = pool.cleanup_request(&lease, 30).unwrap();
        for wrong in [NodeAgent::new("other", 1), NodeAgent::new("m6-local", 2)] {
            assert!(
                observer
                    .observe_cleanup(&wrong, &request, CleanupOutcome::Zeroed, 30)
                    .is_err()
            );
        }
        let report = observer
            .observe_cleanup(&node, &request, outcome, 30)
            .unwrap();
        assert!(
            observer
                .observe_cleanup(&node, &request, CleanupOutcome::Zeroed, 30)
                .is_err()
        );
        assert!(pool.confirm(&report, 30).is_err());
        assert_eq!(pool.free_bytes(), 0);
    }
    let old = pool.cleanup_request(&lease, 30).unwrap();
    let replaced = observer
        .observe_cleanup(&node, &old, CleanupOutcome::Zeroed, 30)
        .unwrap();
    let stale = pool.cleanup_request(&lease, 30).unwrap();
    let latest = pool.cleanup_request(&lease, 30).unwrap();
    assert!(pool.confirm(&replaced, 30).is_err());
    assert!(
        observer
            .observe_cleanup(&node, &stale, CleanupOutcome::Zeroed, 30)
            .is_err()
    );
    let deadline = 30 + CLEANUP_EVIDENCE_WINDOW_MS;
    let late = observer
        .observe_cleanup(&node, &latest, CleanupOutcome::Zeroed, deadline - 1)
        .unwrap();
    assert!(pool.confirm(&late, deadline).is_err());
    assert!(pool.confirm(&late, deadline - 1).is_err());
    let new = pool.cleanup_request(&lease, deadline).unwrap();
    let cutoff = deadline + CLEANUP_EVIDENCE_WINDOW_MS;
    assert!(
        observer
            .observe_cleanup(&node, &new, CleanupOutcome::Zeroed, cutoff)
            .is_err()
    );
    assert!(
        observer
            .observe_cleanup(&node, &new, CleanupOutcome::Zeroed, cutoff - 1)
            .is_err()
    );
    assert!(pool.cleanup_request(&lease, cutoff - 1).is_err());
    assert!(pool.cleanup_request(&lease, u64::MAX).is_err());
    assert_eq!(pool.free_bytes(), 0);
    assert_eq!(pool.generation(0), Ok(1));
}

#[test]
fn isolation_and_limits_fail_closed_before_slot_accounting() {
    let (node, mut pool, observer) = fixture(2);
    let id = identity();
    let g = grant(&id, &observer);
    for iso in [MemoryIsolation::Partitioned, MemoryIsolation::Dedicated] {
        assert!(matches!(
            ScopedMemoryPool::synthetic(&node, "device-0", 1, iso, BYTES, 1, 1),
            Err(ScopedMemoryError::UnsupportedIsolation)
        ));
        assert!(matches!(
            pool.reserve(
                &observer,
                &node,
                &MemoryGrant {
                    isolation: iso,
                    ..g
                },
                22
            ),
            Err(ScopedMemoryError::UnsupportedIsolation)
        ));
    }
    for (bytes, slots) in [
        (0, 1),
        (BYTES, 0),
        (BYTES, MAX_MEMORY_SLOTS + 1),
        (u64::MAX, 2),
    ] {
        assert!(
            ScopedMemoryPool::synthetic(
                &node,
                "device-0",
                1,
                MemoryIsolation::Shared,
                bytes,
                slots,
                1
            )
            .is_err()
        );
    }
    for invalid in [
        MemoryGrant {
            scope: ScopeRef {
                tenant_id: "tenant-b",
                ..g.scope
            },
            ..g
        },
        MemoryGrant {
            scope: ScopeRef {
                project_id: "",
                ..g.scope
            },
            ..g
        },
        MemoryGrant { slot: 2, ..g },
        MemoryGrant { generation: 0, ..g },
        MemoryGrant { lease_id: "", ..g },
        MemoryGrant {
            device_id: "other",
            ..g
        },
        MemoryGrant {
            lease_epoch: 0,
            ..g
        },
        MemoryGrant {
            device_epoch: 2,
            ..g
        },
        MemoryGrant {
            environment_epoch: 2,
            ..g
        },
        MemoryGrant {
            revocation_epoch: 2,
            ..g
        },
        MemoryGrant {
            expires_at_ms: 22,
            ..g
        },
    ] {
        assert!(pool.reserve(&observer, &node, &invalid, 22).is_err());
    }
    for wrong in [NodeAgent::new("x", 1), NodeAgent::new("m6-local", 2)] {
        assert!(pool.reserve(&observer, &wrong, &g, 22).is_err());
    }
    assert_eq!(pool.free_bytes(), 2 * BYTES);
    let lease = pool.reserve(&observer, &node, &g, 22).unwrap();
    for duplicate in [
        MemoryGrant { slot: 1, ..g },
        MemoryGrant {
            lease_id: "other",
            ..g
        },
    ] {
        assert!(pool.reserve(&observer, &node, &duplicate, 22).is_err());
    }
    assert_eq!(pool.state(&lease), Ok(MemoryState::Active));
    assert_eq!(pool.free_bytes(), BYTES);
}

#[test]
fn bounded_work_never_evicts_an_outstanding_reference() {
    let (node, mut pool, observer) = fixture(1);
    let id = identity();
    let g = grant(&id, &observer);
    let lease = pool.reserve(&observer, &node, &g, 22).unwrap();
    let all: Vec<_> = (0..MAX_MEMORY_USES)
        .map(|_| {
            pool.begin(&node, &lease, &g, MemoryUse::Device, 22)
                .unwrap()
        })
        .collect();
    assert!(matches!(
        pool.begin(&node, &lease, &g, MemoryUse::Device, 22),
        Err(ScopedMemoryError::Capacity)
    ));
    pool.stop(&lease, MemoryStop::Cancel, 22).unwrap();
    for work in &all[1..] {
        pool.settle(work, 22).unwrap();
    }
    assert!(pool.cleanup_request(&lease, 22).is_err());
    pool.settle(&all[0], 22).unwrap();
    assert!(pool.cleanup_request(&lease, 22).is_ok());
    assert_eq!(pool.free_bytes(), 0);
}

#[test]
fn same_lease_name_in_other_domains_is_independent_and_never_interchangeable() {
    let (node, mut pool, observer) = fixture(3);
    let id = identity();
    let tenant_b = ActivationIdentity {
        tenant_id: "tenant-b".into(),
        ..id.clone()
    };
    let a = grant(&id, &observer);
    let b = MemoryGrant {
        slot: 1,
        ..grant(&tenant_b, &observer)
    };
    let archive = MemoryGrant {
        slot: 2,
        scope: ScopeRef {
            project_id: "archive",
            isolation_domain: "archive-private",
            ..a.scope
        },
        ..a
    };
    let first = pool.reserve(&observer, &node, &a, 22).unwrap();
    let second = pool.reserve(&observer, &node, &b, 22).unwrap();
    let third = pool.reserve(&observer, &node, &archive, 22).unwrap();
    for wrong in [a, b] {
        assert!(
            pool.begin(&node, &third, &wrong, MemoryUse::Transfer, 22)
                .is_err()
        );
    }
    assert_eq!(pool.free_bytes(), 0);
    pool.stop(&first, MemoryStop::Complete, 22).unwrap();
    let request = pool.cleanup_request(&first, 22).unwrap();
    let receipt = observer
        .observe_cleanup(&node, &request, CleanupOutcome::Zeroed, 22)
        .unwrap();
    assert_eq!(pool.confirm(&receipt, 22), Ok(BYTES));
    assert_eq!(pool.state(&second), Ok(MemoryState::Active));
    assert_eq!(pool.state(&third), Ok(MemoryState::Active));
    assert_eq!(pool.free_bytes(), BYTES);
}

#[test]
fn observed_reset_invalidates_unanswered_challenges_and_cannot_be_local_stop() {
    let (node, mut pool, observer) = fixture(1);
    let id = identity();
    let g = grant(&id, &observer);
    let lease = pool.reserve(&observer, &node, &g, 22).unwrap();
    for event in [
        MemoryStop::Revoked,
        MemoryStop::Disconnected,
        MemoryStop::Expired,
        MemoryStop::DeviceReset,
    ] {
        assert!(pool.stop(&lease, event, 22).is_err());
        assert_eq!(pool.state(&lease), Ok(MemoryState::Active));
    }
    pool.stop(&lease, MemoryStop::Complete, 22).unwrap();
    let request = pool.cleanup_request(&lease, 22).unwrap();
    pool.observe(&observer, &node, 2, 1, true, 22).unwrap();
    assert!(
        observer
            .observe_cleanup(&node, &request, CleanupOutcome::Destroyed, 22)
            .is_err()
    );
    assert_eq!(pool.free_bytes(), 0);
}

#[test]
fn the_shared_observation_clock_expires_other_slots_without_granting_release() {
    for busy in [false, true] {
        let (node, mut pool, observer) = fixture(2);
        let id = identity();
        let grant = grant(&id, &observer);
        let later = MemoryGrant {
            slot: 1,
            lease_id: "lease-2",
            expires_at_ms: 35,
            ..grant
        };
        let first = pool.reserve(&observer, &node, &grant, 22).unwrap();
        let second = pool.reserve(&observer, &node, &later, 22).unwrap();
        let work = busy.then(|| {
            pool.begin(&node, &first, &grant, MemoryUse::Consumer, 23)
                .unwrap()
        });
        // Only the second slot has received work at the first slot's deadline.
        pool.begin(&node, &second, &later, MemoryUse::Device, 30)
            .unwrap();
        let expected = if busy {
            MemoryState::Draining(MemoryStop::Expired)
        } else {
            MemoryState::Quarantined(MemoryStop::Expired)
        };
        assert_eq!(pool.state(&first), Ok(expected));
        assert_eq!(pool.state(&second), Ok(MemoryState::Active));
        assert!(
            pool.begin(&node, &first, &grant, MemoryUse::Consumer, 29)
                .is_err()
        );
        assert_eq!(pool.state(&first), Ok(expected));
        assert_eq!(pool.free_bytes(), 0);
        if let Some(work) = work {
            assert!(pool.cleanup_request(&first, 30).is_err());
            pool.settle(&work, 30).unwrap();
        }
        let request = pool.cleanup_request(&first, 30).unwrap();
        let proof = observer
            .observe_cleanup(&node, &request, CleanupOutcome::Zeroed, 35)
            .unwrap();
        assert_eq!(
            pool.state(&second),
            Ok(MemoryState::Draining(MemoryStop::Expired))
        );
        assert_eq!(pool.free_bytes(), 0);
        assert_eq!(pool.confirm(&proof, 35), Ok(BYTES));
        assert_eq!(pool.generation(1), Ok(1));
    }
}

#[test]
fn only_the_original_tracked_slot_can_finish_the_debit() {
    let (node, mut pool, witness) = fixture(1);
    let id = identity();
    let g = grant(&id, &witness);
    assert!(pool.reserve_tracked(&witness, &node, &g, "", 22).is_err());
    assert_eq!(pool.free_bytes(), BYTES);
    let (lease, fence) = pool
        .reserve_tracked(&witness, &node, &g, "prefill", 22)
        .unwrap();
    let dispatch = MemoryDispatch {
        scope: g.scope,
        run_id: &id.run_id,
        run_epoch: id.run_epoch,
        quantum_id: "prefill",
        revocation_epoch: 1,
        lease_id: g.lease_id,
        expires_at_ms: 30,
    };
    assert!(fence.pending_for(dispatch, 22));
    assert!(!fence.pending_for(dispatch, 21));
    assert!(!fence.pending_for(
        MemoryDispatch {
            expires_at_ms: 29,
            ..dispatch
        },
        29
    ));
    assert!(!fence.pending_for(dispatch, 30));
    for wrong in [
        MemoryDispatch {
            expires_at_ms: 29,
            ..dispatch
        },
        MemoryDispatch {
            scope: ScopeRef {
                project_id: "other",
                ..g.scope
            },
            ..dispatch
        },
        MemoryDispatch {
            run_id: "another",
            ..dispatch
        },
        MemoryDispatch {
            run_epoch: 1,
            ..dispatch
        },
        MemoryDispatch {
            lease_id: "another",
            ..dispatch
        },
        MemoryDispatch {
            quantum_id: "decode",
            ..dispatch
        },
        MemoryDispatch {
            revocation_epoch: 2,
            ..dispatch
        },
        MemoryDispatch {
            expires_at_ms: 31,
            ..dispatch
        },
    ] {
        assert!(!fence.pending_for(wrong, 23));
    }
    let fence = fence.bind(dispatch, 24).unwrap();
    assert!(!fence.released());
    let work = pool
        .begin(&node, &lease, &g, MemoryUse::Device, 24)
        .unwrap();
    pool.stop(&lease, MemoryStop::Cancel, 25).unwrap();
    assert!(!fence.released());
    pool.settle(&work, 25).unwrap();
    let request = pool.cleanup_request(&lease, 25).unwrap();
    let proof = witness
        .observe_cleanup(&node, &request, CleanupOutcome::Unknown, 25)
        .unwrap();
    assert!(pool.confirm(&proof, 26).is_err());
    assert!(!fence.released());
    let (other, mut adjacent, observer) = fixture(1);
    let other_grant = grant(&id, &observer);
    let second = adjacent
        .reserve(&observer, &other, &other_grant, 22)
        .unwrap();
    adjacent.stop(&second, MemoryStop::Complete, 25).unwrap();
    let question = adjacent.cleanup_request(&second, 25).unwrap();
    let answer = observer
        .observe_cleanup(&other, &question, CleanupOutcome::Zeroed, 26)
        .unwrap();
    assert_eq!(adjacent.confirm(&answer, 26), Ok(BYTES));
    assert!(!fence.released());
    let request = pool.cleanup_request(&lease, 27).unwrap();
    let proof = witness
        .observe_cleanup(&node, &request, CleanupOutcome::Destroyed, 27)
        .unwrap();
    assert!(!fence.released());
    assert_eq!(pool.confirm(&proof, 27), Ok(BYTES));
    assert!(fence.released());
    let next = MemoryGrant { generation: 2, ..g };
    let (_, next_fence) = pool
        .reserve_tracked(&witness, &node, &next, "prefill", 28)
        .unwrap();
    assert!(pool.confirm(&proof, 28).is_err());
    assert!(next_fence.pending_for(dispatch, 28));
    drop(pool);
    assert!(!next_fence.pending_for(dispatch, 28));
    assert!(fence.released());
}

#[test]
fn tracked_work_must_wait_for_an_accountant_and_share_its_exact_window() {
    let (node, mut pool, witness) = fixture(1);
    let id = identity();
    let g = grant(&id, &witness);
    let (lease, fence) = pool.reserve_tracked(&witness, &node, &g, "q", 22).unwrap();
    let dispatch = MemoryDispatch {
        scope: g.scope,
        run_id: &id.run_id,
        run_epoch: id.run_epoch,
        quantum_id: "q",
        revocation_epoch: 1,
        lease_id: g.lease_id,
        expires_at_ms: 30,
    };
    for kind in USES {
        assert!(matches!(
            pool.begin(&node, &lease, &g, kind, 22),
            Err(ScopedMemoryError::Unauthorized)
        ));
    }
    assert!(fence.pending_for(dispatch, 22));
    let receipt = fence.bind(dispatch, 24).unwrap();
    assert!(matches!(
        pool.begin(&node, &lease, &g, MemoryUse::Device, 23),
        Err(ScopedMemoryError::ClockRollback)
    ));
    let work = pool
        .begin(&node, &lease, &g, MemoryUse::Device, 24)
        .unwrap();
    drop(receipt);
    assert!(matches!(
        pool.begin(&node, &lease, &g, MemoryUse::Device, 25),
        Err(ScopedMemoryError::Unauthorized)
    ));
    pool.stop(&lease, MemoryStop::Cancel, 25).unwrap();
    pool.settle(&work, 26).unwrap();
    let req = pool.cleanup_request(&lease, 27).unwrap();
    let proof = witness
        .observe_cleanup(&node, &req, CleanupOutcome::Zeroed, 27)
        .unwrap();
    assert_eq!(pool.confirm(&proof, 27), Ok(BYTES));
}

#[test]
fn stale_or_mismatched_registration_cannot_arm_device_work() {
    for action in 0..5 {
        let (node, mut pool, witness) = fixture(1);
        let id = identity();
        let g = grant(&id, &witness);
        let (lease, fence) = pool.reserve_tracked(&witness, &node, &g, "q", 22).unwrap();
        let mut req = MemoryDispatch {
            scope: g.scope,
            run_id: &id.run_id,
            run_epoch: id.run_epoch,
            quantum_id: "q",
            revocation_epoch: 1,
            lease_id: g.lease_id,
            expires_at_ms: 30,
        };
        match action {
            0 => req.quantum_id = "another",
            1 => pool.stop(&lease, MemoryStop::Cancel, 23).unwrap(),
            2 => pool.observe(&witness, &node, 1, 1, false, 23).unwrap(),
            3 => pool.observe(&witness, &node, 1, 2, true, 23).unwrap(),
            _ => req.expires_at_ms = 29,
        }
        assert!(!fence.pending_for(req, 23));
        assert!(fence.bind(req, 23).is_err());
        assert!(
            pool.begin(&node, &lease, &g, MemoryUse::Consumer, 24)
                .is_err()
        );
        assert_eq!(pool.free_bytes(), 0);
    }
}
