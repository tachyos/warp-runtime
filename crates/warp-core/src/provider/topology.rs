//! Local observations for checking declared placement. Permission, actual
//! pinning, memlock, routing and network capacity require independent evidence.
use super::budget::Budget;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Topology {
    pub environment: u64,
    pub until_ms: u64,
    pub nodes: Vec<Node>,
    pub devices: Vec<Gpu>,
    pub ports: Vec<Port>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub numa: u16,
    pub total: Option<u64>,
    pub huge: Option<u64>,
    pub online: Option<Vec<u16>>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gpu {
    pub card: u16,
    pub numa: Option<u16>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Port {
    pub nic: u16,
    pub port: u16,
    pub numa: Option<u16>,
    pub active: Option<bool>,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Issue {
    NumaUnknown,
    NumaOrdinary,
    NumaHuge,
    CpuOffline,
    AffinityUnknown,
    AffinityMismatch,
    PortInactive,
}

#[derive(Debug, Serialize)]
pub struct Domain {
    pub numa: u16,
    pub total: Option<u64>,
    pub huge: Option<u64>,
    pub online: Option<usize>,
    pub issues: Vec<Issue>,
}

#[derive(Debug, Serialize)]
pub struct Placement {
    pub card: Option<u16>,
    pub nic: Option<u16>,
    pub port: Option<u16>,
    pub expected: u16,
    pub observed: Option<u16>,
    pub active: Option<bool>,
    pub issues: Vec<Issue>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub matches: bool,
    pub nodes: Vec<Domain>,
    pub placements: Vec<Placement>,
}
fn distinct<T: Ord>(mut iter: impl Iterator<Item = T>) -> bool {
    let mut seen = BTreeSet::new();
    iter.all(|k| seen.insert(k))
}

impl Topology {
    pub fn valid(&self, observed_ms: u64) -> bool {
        self.environment > 0
            && observed_ms > 0
            && self.until_ms > observed_ms
            && (1..=64).contains(&self.nodes.len())
            && self.devices.len() <= 256
            && self.ports.len() <= 256
            && distinct(self.nodes.iter().map(|n| n.numa))
            && distinct(self.devices.iter().map(|n| n.card))
            && distinct(self.ports.iter().map(|p| (p.nic, p.port)))
            && self.ports.iter().all(|p| p.port != 0)
            && self.nodes.iter().all(|n| {
                n.total != Some(0)
                    && n.total.zip(n.huge).is_none_or(|(t, h)| h <= t)
                    && n.online.as_ref().is_none_or(|s| s.len() <= 4096)
            })
            && distinct(self.nodes.iter().flat_map(|n| n.online.iter().flatten()))
    }

    /// Validate inputs before inspecting. These are ceilings. They do not
    /// prove MemAvailable or that any huge pages are currently free.
    pub fn inspect(&self, b: &Budget) -> Report {
        use Issue::*;
        let nodes: Vec<_> = b
            .numa
            .iter()
            .map(|n| {
                let v = self.nodes.iter().find(|e| e.numa == n.id);
                let total = v.and_then(|s| s.total);
                let huge = v.and_then(|s| s.huge);
                let online = v.and_then(|s| s.online.as_ref());
                let mut issues = vec![];
                if total.is_none() || huge.is_none() || online.is_none() {
                    issues.push(NumaUnknown);
                }
                if huge.is_some_and(|v| v < n.huge) {
                    issues.push(NumaHuge);
                }
                if let Some((total, huge)) = total.zip(huge)
                    && total.saturating_sub(huge) < n.ordinary
                {
                    issues.push(NumaOrdinary);
                }
                if online.is_some_and(|cores| n.available_cores.iter().any(|c| !cores.contains(c)))
                {
                    issues.push(CpuOffline);
                }
                Domain {
                    numa: n.id,
                    total,
                    huge,
                    online: online.map(Vec::len),
                    issues,
                }
            })
            .collect();
        let mut placements = vec![];
        let mut check = |expected: u16,
                         observed: Option<u16>,
                         card,
                         nic,
                         port: Option<u16>,
                         active: Option<bool>| {
            let mut issues = vec![];
            if observed.is_none() || (port.is_some() && active.is_none()) {
                issues.push(AffinityUnknown);
            }
            if observed.is_some_and(|n| n != expected) {
                issues.push(AffinityMismatch);
            }
            if active == Some(false) {
                issues.push(PortInactive);
            }
            placements.push(Placement {
                card,
                nic,
                port,
                expected,
                observed,
                active,
                issues,
            });
        };
        for v in &b.cards {
            let device = self.devices.iter().find(|d| v.card == d.card);
            check(
                v.affinity.numa,
                device.and_then(|d| d.numa),
                Some(v.card),
                None,
                None,
                None,
            );
        }
        for v in &b.ports {
            let link = self
                .ports
                .iter()
                .find(|d| (v.nic, v.port) == (d.nic, d.port));
            check(
                v.numa,
                link.and_then(|d| d.numa),
                None,
                Some(v.nic),
                Some(v.port),
                link.and_then(|d| d.active),
            );
        }
        Report {
            matches: nodes.iter().all(|n| n.issues.is_empty())
                && placements.iter().all(|n| n.issues.is_empty()),
            nodes,
            placements,
        }
    }
}
