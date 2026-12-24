use warp_core::provider::budget::*;

const GIB: u64 = 1 << 30;
fn frame() -> Budget {
    let affinity = |n| Affinity {
        numa: n,
        nic: n,
        port: 1,
    };
    Budget {
        numa: (0..2)
            .map(|id| Numa {
                id,
                ordinary: 320 * GIB,
                huge: 128 * GIB,
                locked: 160 * GIB,
                nodev: 96 * GIB,
                reserve: 32 * GIB,
                load_peak: 128 * GIB,
                engine: 8 * GIB,
                other_locked: 8 * GIB,
                available_cores: vec![2 * id, 2 * id + 1],
                compute_cores: vec![2 * id],
                poll_cores: vec![2 * id + 1],
            })
            .collect(),
        cards: (0..8)
            .map(|card| Card {
                card,
                affinity: affinity(card / 4),
                usable: 80 * GIB,
                weights: 47 * GIB,
                kv: 16 * GIB,
                work: 6 * GIB,
                margin: 5 * GIB,
            })
            .collect(),
        ports: (0..2)
            .map(|nic| Port {
                nic,
                port: 1,
                numa: nic,
                sessions: 30,
            })
            .collect(),
        schedulers: vec![affinity(0)],
        max_put_batch: 63,
    }
}
fn inspect(b: &Budget) -> Result<Report, Issue> {
    b.inspect(6, &[0, 1, 2, 3, 4, 5, 6, 7], 1, Some(192 * GIB))
}
#[test]
fn check_each_peak_in_the_actual_location() {
    let b = frame();
    let r = inspect(&b).unwrap();
    assert!(r.fits);
    assert_eq!(r.channels.worker_device, 1_612_210_176);
    assert_eq!(r.channels.scheduler_host, 103_179_878_784);
    assert_eq!(r.channels.worker_host, 6 * 63 * 4_198_400);
    let mut b = b;
    b.numa[0].ordinary = 255 * GIB;
    let r = inspect(&b).unwrap();
    let normal: Vec<_> = r
        .checks
        .iter()
        .filter(|c| c.resource == Resource::Memory)
        .collect();
    assert!(
        normal.iter().map(|c| c.available).sum::<u64>()
            > normal.iter().map(|c| c.needed).sum::<u64>()
    );
    assert!(!r.fits && !normal[0].fits && normal[1].fits);
    b.schedulers[0] = Affinity {
        numa: 1,
        nic: 1,
        port: 1,
    };
    assert!(inspect(&b).unwrap().fits);
    b.ports[1].sessions = 29;
    b.cards[3].weights = 74 * GIB;
    b.numa[0].locked = 8 * GIB;
    b.numa[0].huge = 95 * GIB;
    let r = inspect(&b).unwrap();
    assert!(!r.fits);
    assert_eq!(r.checks.iter().filter(|c| !c.fits).count(), 4);
    assert!(
        r.checks
            .iter()
            .any(|c| c.resource == Resource::Device && c.card == Some(3) && !c.fits)
    );
    assert!(
        r.checks
            .iter()
            .any(|c| c.resource == Resource::Sessions && c.nic == Some(1) && !c.fits)
    );
}
#[test]
fn no_substitution_or_overflow() {
    for (issue, mutate) in [
        (
            Issue::Topology,
            (|b: &mut Budget| b.numa[1].id = 0) as fn(&mut Budget),
        ),
        (Issue::Cpu, |b| b.numa[1].poll_cores = vec![2]),
        (Issue::DeviceSet, |b| b.cards[1].card = 0),
        (Issue::PortAffinity, |b| b.cards[1].affinity.nic = 1),
        (Issue::Topology, |b| b.schedulers.clear()),
        (Issue::PoolMismatch, |b| b.numa[0].nodev = 0),
        (Issue::Overflow, |b| b.numa[0].load_peak = u64::MAX),
    ] {
        let mut b = frame();
        mutate(&mut b);
        assert_eq!(inspect(&b).unwrap_err(), issue);
    }
}

#[test]
fn approved_capacity_is_capped_by_disjoint_physical_totals() {
    let mut budget = frame();
    let mut hardware = Physical {
        ram: Some(896 * GIB),
        devices: (0..8).map(|i| (i, 80 * GIB)).collect(),
    };
    let rows = budget.physical_limits(&hardware).unwrap();
    assert_eq!(rows.len(), 9);
    assert!(rows.iter().all(|r| r.fits == Some(true)));
    assert_eq!(rows[0].approved, 896 * GIB);
    hardware.ram = Some(896 * GIB - 1);
    hardware.devices.insert(1, 81 * GIB);
    hardware.devices.insert(2, 79 * GIB);
    hardware.devices.remove(&4);
    assert!(inspect(&budget).unwrap().fits);
    let rows = budget.physical_limits(&hardware).unwrap();
    assert_eq!(rows[0].fits, Some(false));
    assert_eq!(rows[3].fits, Some(false));
    assert_eq!(rows[3].card, Some(2));
    assert!(rows[5].fits.is_none());
    assert!(
        budget
            .physical_limits(&Physical::default())
            .unwrap()
            .iter()
            .all(|r| r.fits.is_none())
    );
    budget.numa[0].huge = u64::MAX;
    assert_eq!(
        budget.physical_limits(&hardware).unwrap_err(),
        Issue::Overflow
    );
}

#[test]
fn hardware_affinity_including_disabled_and_unknown_ports() {
    use warp_core::provider::topology::{Gpu, Issue::*, Node, Port, Topology};
    let budget = frame();
    let mut sample = Topology {
        environment: 8,
        until_ms: 50,
        nodes: budget
            .numa
            .iter()
            .map(|n| Node {
                numa: n.id,
                total: Some(n.ordinary + n.huge),
                huge: Some(n.huge),
                online: Some(n.available_cores.clone()),
            })
            .collect(),
        devices: (0..8)
            .map(|i| Gpu {
                card: i,
                numa: Some(i / 4),
            })
            .collect(),
        ports: (0..2)
            .map(|i| Port {
                nic: i,
                port: 1,
                numa: Some(i),
                active: Some(true),
            })
            .collect(),
    };
    assert!(sample.valid(49));
    assert!(!sample.valid(50));
    assert!(sample.inspect(&budget).matches);
    sample.nodes[0].total = Some(447 * GIB);
    sample.nodes[1].total = Some(449 * GIB);
    sample.nodes[1].huge = Some(127 * GIB);
    sample.nodes[0].online = Some(vec![1]);
    sample.devices[3].numa = Some(1);
    sample.ports[1].active = Some(false);
    sample.ports[0].numa = None;
    assert!(sample.valid(1));
    let report = sample.inspect(&budget);
    assert!(!report.matches);
    assert_eq!(report.nodes[0].issues, [NumaOrdinary, CpuOffline]);
    assert_eq!(report.nodes[1].issues, [NumaHuge]);
    assert_eq!(report.placements[3].issues, [AffinityMismatch]);
    assert_eq!(report.placements[8].issues, [AffinityUnknown]);
    assert_eq!(report.placements[9].issues, [PortInactive]);
    sample.nodes[0].online = Some(vec![1, 2]);
    assert!(!sample.valid(2));
}
