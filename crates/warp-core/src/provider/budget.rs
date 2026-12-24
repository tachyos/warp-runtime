//! One ledger per physical host for the full-size 4 MiB compatibility path.
//! All capacities here are approved envelopes, in bytes, at the same peak.
//! They are not RSS, MemAvailable or additional permissions.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const STRIDE: u64 = 4_198_400;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Channels {
    pub worker_device: u64,
    pub worker_host: u64,
    pub scheduler_host: u64,
}

pub fn channels(members: u16, max_put_batch: u16) -> Option<Channels> {
    if !(1..=64).contains(&members) || max_put_batch > 4096 {
        return None;
    }
    let m = u64::from(members);
    Some(Channels {
        worker_device: m * (64 * STRIDE + 4096),
        worker_host: m * u64::from(max_put_batch) * STRIDE,
        scheduler_host: m * (4096 * STRIDE + 64),
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Numa {
    pub id: u16,
    /// Disjoint general and huge-page allowances. The nodev allocation is
    /// charged once, against huge pages, and never added to ordinary capacity.
    pub ordinary: u64,
    pub huge: u64,
    pub locked: u64,
    pub nodev: u64,
    pub reserve: u64,
    pub load_peak: u64,
    pub engine: u64,
    /// Other pinned allocations are part of reserve/load_peak/engine/huge.
    pub other_locked: u64,
    pub available_cores: Vec<u16>,
    pub compute_cores: Vec<u16>,
    pub poll_cores: Vec<u16>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Port {
    pub nic: u16,
    pub port: u16,
    pub numa: u16,
    /// Client-side per-port allowance after other users and recovery reserve.
    pub sessions: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Affinity {
    pub numa: u16,
    pub nic: u16,
    pub port: u16,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    pub card: u16,
    pub affinity: Affinity,
    pub usable: u64,
    pub weights: u64,
    pub kv: u64,
    pub work: u64,
    pub margin: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub numa: Vec<Numa>,
    pub cards: Vec<Card>,
    pub ports: Vec<Port>,
    pub schedulers: Vec<Affinity>,
    pub max_put_batch: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Resource {
    Memory,
    HugePages,
    Locked,
    Device,
    Sessions,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    pub numa: u16,
    pub card: Option<u16>,
    pub nic: Option<u16>,
    pub port: Option<u16>,
    pub resource: Resource,
    pub available: u64,
    pub needed: u64,
    pub fits: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Issue {
    Topology,
    Cpu,
    DeviceSet,
    MissingPool,
    PortAffinity,
    PoolMismatch,
    Overflow,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub fits: bool,
    pub checks: Vec<Check>,
    pub pool_bytes: u64,
    pub channels: Channels,
}

fn sum(values: &[u64]) -> Result<u64, Issue> {
    values
        .iter()
        .try_fold(0_u64, |a, b| a.checked_add(*b))
        .ok_or(Issue::Overflow)
}

impl Budget {
    /// Callers supply the independently registered physical placement,
    /// never inferred from the set of cards that happened to report.
    pub fn inspect(
        &self,
        members: u16,
        assigned: &[u16],
        scheduler_count: usize,
        pool_bytes: Option<u64>,
    ) -> Result<Report, Issue> {
        let channels = channels(members, self.max_put_batch).ok_or(Issue::Topology)?;
        if self.numa.is_empty()
            || self.numa.len() > 64
            || self.ports.len() > 256
            || assigned.len() > 256
            || scheduler_count > 128
            || self.schedulers.len() != scheduler_count
        {
            return Err(Issue::Topology);
        }
        let mut cores = BTreeSet::new();
        let mut ids = BTreeSet::new();
        let mut pool = 0;
        for n in &self.numa {
            if !ids.insert(n.id)
                || n.available_cores.len() > 4096
                || n.available_cores.iter().any(|c| !cores.insert(*c))
            {
                return Err(Issue::Topology);
            }
            let mut used = BTreeSet::new();
            if n.compute_cores
                .iter()
                .chain(&n.poll_cores)
                .any(|c| !n.available_cores.contains(c) || !used.insert(*c))
                || (n.nodev > 0 && n.poll_cores.is_empty())
            {
                return Err(Issue::Cpu);
            }
            pool = sum(&[pool, n.nodev])?;
        }
        if pool == 0 {
            return Err(Issue::MissingPool);
        }
        if pool_bytes.is_some_and(|planned| planned != pool) {
            return Err(Issue::PoolMismatch);
        }
        let mut ports = BTreeMap::new();
        for p in &self.ports {
            if p.port == 0
                || !ids.contains(&p.numa)
                || ports.insert((p.nic, p.port), (p, 0_u64)).is_some()
            {
                return Err(Issue::Topology);
            }
        }
        let mut pinned = BTreeMap::new();
        let mut charge = |loc: &Affinity, bytes: u64| -> Result<(), Issue> {
            let (port, count) = ports
                .get_mut(&(loc.nic, loc.port))
                .ok_or(Issue::PortAffinity)?;
            if port.numa != loc.numa {
                return Err(Issue::PortAffinity);
            }
            if !self
                .numa
                .iter()
                .any(|n| n.id == loc.numa && !n.compute_cores.is_empty())
            {
                return Err(Issue::Cpu);
            }
            *count += u64::from(members);
            let cost = pinned.entry(loc.numa).or_default();
            *cost = sum(&[*cost, bytes])?;
            Ok(())
        };
        let mut checks = Vec::new();
        let mut record = |resource, numa, card, port: Option<&Port>, available, needed| {
            checks.push(Check {
                resource,
                numa,
                card,
                nic: port.map(|p| p.nic),
                port: port.map(|p| p.port),
                available,
                needed,
                fits: needed <= available,
            });
        };
        let mut wanted: BTreeSet<_> = assigned.iter().copied().collect();
        if wanted.len() != assigned.len() || self.cards.len() != wanted.len() {
            return Err(Issue::DeviceSet);
        }
        for c in &self.cards {
            if !wanted.remove(&c.card) || c.weights == 0 || c.usable == 0 {
                return Err(Issue::DeviceSet);
            }
            charge(&c.affinity, channels.worker_host)?;
            let peak = sum(&[c.weights, c.kv, c.work, c.margin, channels.worker_device])?;
            record(
                Resource::Device,
                c.affinity.numa,
                Some(c.card),
                None,
                c.usable,
                peak,
            );
        }
        for scheduler in &self.schedulers {
            charge(scheduler, channels.scheduler_host)?;
        }
        for n in &self.numa {
            let added = pinned.get(&n.id).copied().unwrap_or_default();
            record(
                Resource::Memory,
                n.id,
                None,
                None,
                n.ordinary,
                sum(&[n.reserve, n.load_peak, n.engine, added])?,
            );
            record(Resource::HugePages, n.id, None, None, n.huge, n.nodev);
            record(
                Resource::Locked,
                n.id,
                None,
                None,
                n.locked,
                sum(&[n.other_locked, added])?,
            );
        }
        for (p, needed) in ports.into_values() {
            record(
                Resource::Sessions,
                p.numa,
                None,
                Some(p),
                u64::from(p.sessions),
                needed,
            );
        }
        Ok(Report {
            fits: checks.iter().all(|c| c.fits),
            checks,
            pool_bytes: pool,
            channels,
        })
    }
}

/// Physical totals from an independent inventory, with no peak/load assumptions.
/// Empty entries denote absent or stale data. Each card is a separate limit.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Physical {
    pub ram: Option<u64>,
    pub devices: BTreeMap<u16, u64>,
}

#[derive(Debug, Serialize)]
pub struct Limit {
    pub card: Option<u16>,
    pub approved: u64,
    pub measured: Option<u64>,
    pub fits: Option<bool>,
}

impl Budget {
    /// Cross-check totals as well as doing inspect(). A pinned byte is
    /// already in RAM. Don't charge it twice, nor borrow from another GPU.
    /// A host total is a ceiling, never evidence of a particular NUMA split.
    pub fn physical_limits(&self, physical: &Physical) -> Result<Vec<Limit>, Issue> {
        let limit = |card, approved, actual: Option<u64>| {
            let measured = actual.filter(|&n| n > 0);
            Limit {
                card,
                approved,
                measured,
                fits: measured.map(|n| approved <= n),
            }
        };
        let total = self
            .numa
            .iter()
            .try_fold(0_u64, |n, cell| sum(&[n, cell.ordinary, cell.huge]))?;
        let mut checks = vec![limit(None, total, physical.ram)];
        checks.extend(self.cards.iter().map(|gpu| {
            limit(
                Some(gpu.card),
                gpu.usable,
                physical.devices.get(&gpu.card).copied(),
            )
        }));
        Ok(checks)
    }
}
