//! Reconcile a bounded observation of a single Reception after the fact.
//! Deliberately no capability to read memory or return a slot to Receiver.
use super::Timeline;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub environment: u64,
    pub process: u64,
    pub allocation: u64,
    pub registration: u64,
}

impl Binding {
    pub fn valid(self) -> bool {
        ![
            self.environment,
            self.process,
            self.allocation,
            self.registration,
        ]
        .contains(&0)
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    pub at_ms: u64,
    pub binding: Binding,
}

/// Times on the receiver's normalized clock. terminal_ms is a positive
/// transfer terminal event, not the time the caller stopped waiting.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transfer {
    pub binding: Binding,
    pub reserved_ms: u64,
    pub expires_ms: u64,
    pub bytes_expected: u64,
    pub bytes_received: Option<u64>,
    pub received_ms: Option<u64>,
    pub visible_ms: Option<u64>,
    pub read_ms: Option<u64>,
    pub stopped_ms: Option<u64>,
    pub terminal_ms: Option<u64>,
    pub last_reader_ms: Option<u64>,
    pub release: Option<Release>,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Hold {
    Missing,
    Rebound,
    Cancelled,
    Expired,
    Partial,
    InFlight,
    NotVisible,
    NoReader,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Serialize)]
pub struct Assessment {
    pub hold: Option<Hold>,
    pub released: bool,
    /// No terminal evidence or no observation of last reader -> unknown.
    pub discarded_bytes: Option<u64>,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Reject {
    Window,
    Length,
    Order,
    WrongRelease,
    PrematureRelease,
    IllegalRead,
}

impl Transfer {
    pub fn timeline(&self) -> Timeline {
        Timeline {
            opened_ms: self.reserved_ms,
            written_ms: self.received_ms,
            visible_ms: self.visible_ms,
            read_ms: self.read_ms,
            stopped_ms: self.stopped_ms,
            released_ms: self.release.map(|r| r.at_ms),
            ..Timeline::default()
        }
    }

    pub fn assess(
        &self,
        at_read: Option<Binding>,
        opened: u64,
        cancelled: Option<u64>,
        observed: u64,
    ) -> Result<Assessment, Reject> {
        let t = self.timeline();
        if !self.binding.valid()
            || opened == 0
            || opened > self.reserved_ms
            || self.expires_ms <= self.reserved_ms
            || observed < self.reserved_ms
            || cancelled.is_some_and(|v| v <= self.reserved_ms || v > observed)
        {
            return Err(Reject::Window);
        }
        if self.bytes_expected == 0
            || self.received_ms.is_some() != self.bytes_received.is_some()
            || self.bytes_received.is_some_and(|n| n > self.bytes_expected)
            || (t.visible_ms.is_some() && self.bytes_received != Some(self.bytes_expected))
        {
            return Err(Reject::Length);
        }
        let before = |a: Option<u64>, b: Option<u64>| b.is_none_or(|v| a.is_some_and(|u| u <= v));
        if [
            t.written_ms,
            t.visible_ms,
            t.read_ms,
            t.stopped_ms,
            self.last_reader_ms,
            self.terminal_ms,
            t.released_ms,
        ]
        .into_iter()
        .flatten()
        .any(|ms| ms < t.opened_ms || ms > observed)
            || !before(t.written_ms, t.visible_ms)
            || !before(t.visible_ms, t.read_ms)
            || (t.written_ms.is_some() && !before(t.written_ms, self.terminal_ms))
            || (t.read_ms.is_some() && !before(t.read_ms, self.last_reader_ms))
            || (t.read_ms.is_some() && !before(t.read_ms, t.stopped_ms))
        {
            return Err(Reject::Order);
        }
        if let Some(release) = self.release {
            if release.binding != self.binding {
                return Err(Reject::WrongRelease);
            }
            if [self.terminal_ms, self.last_reader_ms, t.stopped_ms]
                .into_iter()
                .any(|v| !before(v, t.released_ms))
                || (t.visible_ms.is_some() && !before(t.visible_ms, t.released_ms))
            {
                return Err(Reject::PrematureRelease);
            }
        }
        // A cancellation after a legitimate read does not rewrite that history.
        let check_at = t.read_ms.unwrap_or(observed);
        let hold = if at_read.is_none() {
            Some(Hold::Missing)
        } else if at_read != Some(self.binding) {
            Some(Hold::Rebound)
        } else if cancelled.is_some_and(|v| v <= check_at) {
            Some(Hold::Cancelled)
        } else if check_at >= self.expires_ms {
            Some(Hold::Expired)
        } else if self.bytes_received.is_some_and(|n| n < self.bytes_expected) {
            Some(Hold::Partial)
        } else if !before(self.terminal_ms, Some(check_at)) {
            Some(Hold::InFlight)
        } else if self.visible_ms.is_none() {
            Some(Hold::NotVisible)
        } else if self.read_ms.is_none() {
            Some(Hold::NoReader)
        } else {
            None
        };
        if t.read_ms.is_some() && hold.is_some() {
            return Err(Reject::IllegalRead);
        }
        let discarded_bytes = if t.read_ms.is_some() {
            Some(0)
        } else if self.last_reader_ms.is_some()
            && self.terminal_ms.is_some()
            && t.stopped_ms.is_some()
        {
            self.bytes_received
        } else {
            None
        };
        Ok(Assessment {
            hold,
            released: t.released_ms.is_some(),
            discarded_bytes,
        })
    }
}

/// One claim on a physical (instance, rank, state group, binding) extent.
/// The caller groups only authorized observations of this same extent.
pub struct Reservation<'a> {
    pub id: u64,
    pub transfer: &'a Transfer,
    pub opened_ms: u64,
    pub cancelled_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Excess {
    pub at_ms: u64,
    pub reserved_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowError {
    Binding,
    Duplicate,
    Clock,
    Quantity,
}

/// First over-capacity instant for each affected receipt in a bounded trace.
/// Space is charged before same-millisecond releases: those coarse timestamps
/// do not establish that the old reader exited before the new reservation.
/// A bad or missing release stays charged until the observation cutoff.
/// Absence of excess cannot prove that byte ranges do not alias, or grant
/// a new reservation. Only the owning Receiver can make such a decision.
pub fn excesses(
    binding: Binding,
    capacity: u64,
    at_ms: u64,
    entries: &[Reservation<'_>],
) -> Result<std::collections::BTreeMap<u64, Excess>, WindowError> {
    use std::collections::BTreeMap;
    if capacity == 0 || entries.len() > 4096 {
        return Err(WindowError::Quantity);
    }
    let mut times = BTreeMap::<u64, (u64, u64)>::new();
    let mut intervals = BTreeMap::new();
    for claim in entries {
        let v = claim.transfer;
        if !binding.valid() || v.binding != binding {
            return Err(WindowError::Binding);
        }
        if v.reserved_ms == 0 || v.reserved_ms > at_ms {
            return Err(WindowError::Clock);
        }
        let size = v.bytes_expected;
        if size == 0 {
            return Err(WindowError::Quantity);
        }
        let release = v
            .assess(Some(binding), claim.opened_ms, claim.cancelled_ms, at_ms)
            .ok()
            .filter(|a| a.released)
            .and(v.release)
            .map(|r| r.at_ms)
            .unwrap_or(at_ms);
        if intervals
            .insert(claim.id, (v.reserved_ms, release))
            .is_some()
        {
            return Err(WindowError::Duplicate);
        }
        let start = &mut times.entry(v.reserved_ms).or_default().0;
        *start = start.checked_add(size).ok_or(WindowError::Quantity)?;
        let end = &mut times.entry(release).or_default().1;
        *end = end.checked_add(size).ok_or(WindowError::Quantity)?;
    }
    let mut occupied = 0_u64;
    let mut over = BTreeMap::new();
    for (t, (add, sub)) in times {
        occupied = occupied.checked_add(add).ok_or(WindowError::Quantity)?;
        if occupied > capacity {
            over.insert(
                t,
                Excess {
                    at_ms: t,
                    reserved_bytes: occupied,
                },
            );
        }
        occupied = occupied.checked_sub(sub).ok_or(WindowError::Clock)?;
    }
    Ok(intervals
        .into_iter()
        .filter_map(|(id, (start, stop))| over.range(start..=stop).next().map(|(_, v)| (id, *v)))
        .collect())
}
