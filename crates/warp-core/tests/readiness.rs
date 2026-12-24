use warp_core::{ReadinessObservation, ReadinessReason};
fn sample(ready: bool) -> ReadinessObservation {
    ReadinessObservation {
        scope: "compute".into(),
        cluster: "c1".into(),
        domain: "kv6".into(),
        subject: "node-01".into(),
        source_revision: "fixture-v1".into(),
        generation: 7,
        observed_at_ms: 100,
        expires_at_ms: 200,
        ready,
        reasons: if ready {
            vec![]
        } else {
            vec![ReadinessReason::NotRegistered]
        },
    }
}
#[test]
fn current_generation_and_ttl_are_required() {
    let x = sample(true);
    assert!(x.valid_at(7, 199));
    assert!(!x.valid_at(6, 199));
    assert!(!x.valid_at(7, 200));
    assert!(!x.valid_at(7, 99));
    assert!(!x.valid_for("other", "node-01", "fixture-v1", 7, 150));
    assert!(!x.valid_for("compute", "node-01", "old-revision", 7, 150));
}
#[test]
fn unknown_ready_is_rejected_without_synthetic_reason() {
    let mut x = sample(true);
    x.reject(ReadinessReason::Unknown);
    assert!(!x.ready);
    assert!(x.valid_at(7, 150));
    assert_eq!(x.reasons, vec![ReadinessReason::Unknown]);
}
