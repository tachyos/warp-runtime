use warp_core::member::stage::receive::audit::*;

fn event() -> Transfer {
    let binding = Binding {
        environment: 1,
        process: 3,
        allocation: 5,
        registration: 7,
    };
    Transfer {
        binding,
        reserved_ms: 2,
        expires_ms: 12,
        bytes_expected: 64,
        bytes_received: Some(64),
        received_ms: Some(5),
        visible_ms: Some(7),
        read_ms: Some(9),
        stopped_ms: Some(10),
        terminal_ms: Some(6),
        last_reader_ms: Some(13),
        release: Some(Release { at_ms: 14, binding }),
    }
}

#[test]
fn cancellation_and_rebound_charge_only_original_and_wait_for_quiescence() {
    let mut v = event();
    let b = Some(v.binding);
    assert_eq!(v.assess(b, 1, None, 20).unwrap().hold, None);
    assert_eq!(
        v.assess(b, 1, Some(10), 20).unwrap().discarded_bytes,
        Some(0)
    );
    assert_eq!(v.assess(b, 1, Some(9), 20), Err(Reject::IllegalRead));
    v.read_ms = None;
    v.visible_ms = None;
    v.stopped_ms = Some(4);
    let a = v.assess(b, 1, Some(4), 20).unwrap();
    assert_eq!(a.hold, Some(Hold::Cancelled));
    assert_eq!(a.discarded_bytes, Some(64));
    assert!(a.released);
    let mut new = v.binding;
    new.registration += 1;
    assert_eq!(
        v.assess(Some(new), 1, None, 20).unwrap().hold,
        Some(Hold::Rebound)
    );
    v.release.as_mut().unwrap().binding = new;
    assert_eq!(v.assess(Some(new), 1, None, 20), Err(Reject::WrongRelease));
}

#[test]
fn no_read_without_visibility_or_release_without_reader_exit() {
    let v = event();
    let b = Some(v.binding);
    for item in [
        Transfer {
            terminal_ms: None,
            ..v
        },
        Transfer {
            last_reader_ms: None,
            ..v
        },
        Transfer {
            release: Some(Release {
                binding: v.binding,
                at_ms: 11,
            }),
            ..v
        },
    ] {
        assert_eq!(item.assess(b, 1, None, 20), Err(Reject::PrematureRelease));
    }
    assert_eq!(
        Transfer {
            visible_ms: None,
            ..v
        }
        .assess(b, 1, None, 20),
        Err(Reject::Order)
    );
    assert_eq!(
        Transfer {
            bytes_received: Some(3),
            ..v
        }
        .assess(b, 1, None, 20),
        Err(Reject::Length)
    );
    assert_eq!(v.assess(None, 1, None, 20), Err(Reject::IllegalRead));
    assert_eq!(
        Transfer { expires_ms: 9, ..v }.assess(b, 1, None, 20),
        Err(Reject::IllegalRead)
    );
    assert_eq!(
        Transfer {
            read_ms: None,
            stopped_ms: None,
            release: None,
            last_reader_ms: None,
            ..v
        }
        .assess(b, 1, None, 10)
        .unwrap()
        .discarded_bytes,
        None
    );
}

fn shifted(by_ms: u64) -> Transfer {
    let mut v = event();
    v.reserved_ms += by_ms;
    v.expires_ms += by_ms;
    for t in [
        &mut v.received_ms,
        &mut v.visible_ms,
        &mut v.read_ms,
        &mut v.stopped_ms,
        &mut v.terminal_ms,
        &mut v.last_reader_ms,
    ]
    .into_iter()
    .flatten()
    {
        *t += by_ms;
    }
    v.release.as_mut().unwrap().at_ms += by_ms;
    v
}

fn reservation(id: u64, v: &Transfer) -> Reservation<'_> {
    Reservation {
        id,
        transfer: v,
        opened_ms: 1,
        cancelled_ms: None,
    }
}

#[test]
fn occupancy_needs_valid_quiescence_and_strict_time_order() {
    let mut a = event();
    let b = shifted(13);
    let c = shifted(12);
    let later = shifted(26);
    let sample = |a: &Transfer, v: &Transfer, cap| {
        excesses(
            a.binding,
            cap,
            60,
            &[reservation(3, &later), reservation(2, v), reservation(1, a)],
        )
        .unwrap()
    };
    assert!(sample(&a, &b, 64).is_empty());
    assert!(sample(&a, &c, 128).is_empty());
    let both = sample(&a, &c, 127);
    assert_eq!(both.len(), 2);
    assert_eq!(
        both[&1],
        Excess {
            at_ms: 14,
            reserved_bytes: 128
        }
    );
    assert_eq!(both[&2], both[&1]);
    a.release.as_mut().unwrap().at_ms = 12;
    assert_eq!(sample(&a, &b, 64).len(), 3);
    a.release = None;
    assert_eq!(sample(&a, &b, 64).len(), 3);
}

#[test]
fn sweep_agrees_with_a_direct_resident_set_in_any_order() {
    for skew in 0..=17 {
        let claims: Vec<_> = (0..21).map(|i| shifted((i * skew + 7) % 65)).collect();
        let entries: Vec<_> = claims
            .iter()
            .enumerate()
            .rev()
            .map(|(i, v)| reservation(i as u64, v))
            .collect();
        for cap in [63, 64, 128, 192, 256, 384, 4096] {
            let excess = excesses(event().binding, cap, 80, &entries).unwrap();
            let resident = |t: u64| {
                claims
                    .iter()
                    .filter(|v| v.reserved_ms <= t && t <= v.release.unwrap().at_ms)
                    .count() as u64
                    * 64
            };
            for entry in &entries {
                let v = entry.transfer;
                let direct =
                    (v.reserved_ms..=v.release.unwrap().at_ms).find(|&t| resident(t) > cap);
                assert_eq!(
                    excess.get(&entry.id).copied(),
                    direct.map(|at_ms| Excess {
                        at_ms,
                        reserved_bytes: resident(at_ms)
                    })
                );
            }
        }
    }
}

#[test]
fn mixed_binding_overflow_duplicate_and_future_are_refused() {
    let a = event();
    let probe = |id, v: &Transfer| {
        excesses(
            a.binding,
            1024,
            15,
            &[reservation(1, &a), reservation(id, v)],
        )
    };
    assert_eq!(probe(1, &a), Err(WindowError::Duplicate));
    let mut v = a;
    v.binding.allocation += 1;
    assert_eq!(probe(2, &v), Err(WindowError::Binding));
    assert_eq!(probe(2, &shifted(14)), Err(WindowError::Clock));
    assert_eq!(
        probe(
            2,
            &Transfer {
                bytes_expected: u64::MAX,
                ..a
            }
        ),
        Err(WindowError::Quantity)
    );
}
