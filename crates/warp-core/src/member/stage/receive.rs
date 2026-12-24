//! Optional destination barrier for a *local* activated member. The trusted
//! embedding supplies current lock/registration and device observations.
//! No network deserialization, allocation of device buffers or group grant.
pub mod audit;
use super::{Error, LocalMember, LocalReader, Phase, Placement, StageKey, StageTicket};
use std::collections::BTreeMap;
use tachy_contract_ref::{ScopeRef, valid_identifier};

/// The legal receiving endpoint, independent of the member's execution slot
/// count. A port number identifies exclusive storage on this member, including
/// any aliases. Never put a raw device address or key here.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Endpoint<'a> {
    pub scope: ScopeRef<'a>,
    pub authorization: u64,
    pub member: Placement,
    pub device: u8,
    pub port: u32,
    pub generation: u64,
    pub registration: u64,
    pub backend: &'a str,
    pub memory: &'a str,
    pub route: &'a str,
    pub layout: &'a str,
}

/// Positive observation for the current compute slot, not a forecast.
#[derive(Debug, Copy, Clone)]
pub struct Compute {
    pub generation: u64,
    pub since_ms: u64,
}

/// From the local owner of write/read permission, not a lifetime extension.
#[derive(Debug, Copy, Clone)]
pub struct Window<'a> {
    pub destination: Endpoint<'a>,
    pub bytes: u64,
    pub storage: Storage,
    pub compute: Option<Compute>,
    pub opens_ms: u64,
    pub expires_ms: u64,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Storage {
    /// Independent landing bytes come from the member's incremental budget.
    Staging,
    /// The engine already owns the receiving storage. Wait for that slot.
    Compute,
}

#[derive(Debug, Copy, Clone)]
pub struct Need<'a> {
    pub destination: Endpoint<'a>,
    pub storage: Storage,
    pub bytes: u64,
    /// Additional bytes required by a mandatory materialization, if any.
    pub materialize: Option<u64>,
    pub compute_generation: u64,
    pub compute_ms: u64,
    pub expires_ms: u64,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Block {
    Member(Error),
    Binding,
    Window,
    Capacity,
    Occupied,
    Compute,
    Order,
    Extent,
    Stopped,
}

impl From<Error> for Block {
    fn from(e: Error) -> Self {
        Self::Member(e)
    }
}

impl Need<'_> {
    fn compute(&self, window: Window<'_>, now: u64) -> Result<(), Block> {
        let slot = window.compute.ok_or(Block::Compute)?;
        if slot.generation != self.compute_generation {
            return Err(Block::Binding);
        }
        if now < slot.since_ms.max(self.compute_ms) {
            return Err(Block::Compute);
        }
        Ok(())
    }

    fn check(&self, window: Window<'_>, now: u64) -> Result<(), Block> {
        if self.destination != window.destination
            || self.storage != window.storage
            || window
                .compute
                .is_some_and(|s| s.generation != self.compute_generation)
        {
            return Err(Block::Binding);
        }
        if now < window.opens_ms || now >= window.expires_ms.min(self.expires_ms) {
            return Err(Block::Window);
        }
        if self.bytes > window.bytes {
            return Err(Block::Capacity);
        }
        Ok(())
    }
}

/// The source callback must retain the original Reception. The target write
/// and materialization observations are whole extents, not packet counters.
#[derive(Debug, Copy, Clone)]
pub enum Event {
    Sent(u64),
    Written(u64),
    Materialized(u64),
    Synchronized,
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct Timeline {
    pub opened_ms: u64,
    pub sent_ms: Option<u64>,
    pub written_ms: Option<u64>,
    pub materialized_ms: Option<u64>,
    pub synchronized_ms: Option<u64>,
    pub visible_ms: Option<u64>,
    pub read_ms: Option<u64>,
    pub stopped_ms: Option<u64>,
    pub released_ms: Option<u64>,
}

/// Deliberately non-Clone. Losing an unresolved callback pins its reservation.
#[derive(Debug)]
pub struct Reception<'a> {
    ticket: StageTicket,
    need: Need<'a>,
    timeline: Timeline,
    terminal: bool,
}

impl Reception<'_> {
    pub fn timeline(&self) -> Timeline {
        self.timeline
    }
}

/// Single owner for the member. The budget excludes the engine's own pool and
/// is never replenished by a timeout, a send completion or a dropped ticket.
#[derive(Debug)]
pub struct Receiver {
    member: LocalMember,
    free: u64,
    ports: BTreeMap<u32, u64>,
}

impl Receiver {
    pub fn attach(member: LocalMember, extra_bytes: u64) -> Result<Self, Box<LocalMember>> {
        if member.phase() != Phase::Active || member.occupied() != 0 {
            return Err(Box::new(member));
        }
        Ok(Self {
            member,
            free: extra_bytes,
            ports: BTreeMap::new(),
        })
    }

    pub fn extra_free(&self) -> u64 {
        self.free
    }

    pub fn occupied(&self) -> usize {
        self.ports.len()
    }

    /// Call before issuing the first transfer, under the local owner's
    /// admission lock. A future observation cannot reserve a busy compute slot.
    pub fn open<'a>(
        &mut self,
        key: StageKey<'_>,
        mut need: Need<'a>,
        window: Window<'_>,
        now: u64,
    ) -> Result<Reception<'a>, Block> {
        let dst = need.destination;
        if dst.member != self.member.local
            || dst.device >= 64
            || dst.member.devices & (1u64 << dst.device) == 0
            || dst.layout != self.member.lease.manifest().layout
            || dst.scope.validate().is_err()
            || dst.scope.tenant_id != key.tenant
            || dst.scope.project_id != key.project
            || dst.registration != key.registration
            || [
                dst.authorization,
                dst.generation,
                dst.registration,
                need.compute_generation,
                need.bytes,
            ]
            .contains(&0)
            || need.materialize == Some(0)
            || ![dst.backend, dst.memory, dst.route]
                .into_iter()
                .all(valid_identifier)
        {
            return Err(Block::Binding);
        }
        need.check(window, now)?;
        need.expires_ms = need
            .expires_ms
            .min(window.expires_ms)
            .min(self.member.lease.manifest().expires_ms);
        if need.compute_ms >= need.expires_ms {
            return Err(Block::Window);
        }
        if need.storage == Storage::Compute {
            need.compute(window, now)?;
        }
        if self.ports.contains_key(&dst.port) {
            return Err(Block::Occupied);
        }
        let landing = if need.storage == Storage::Staging {
            need.bytes
        } else {
            0
        };
        let debit = landing
            .checked_add(need.materialize.unwrap_or(0))
            .ok_or(Block::Capacity)?;
        let remaining = self.free.checked_sub(debit).ok_or(Block::Capacity)?;
        let ticket = self.member.begin(key, now)?;
        self.free = remaining;
        self.ports.insert(dst.port, debit);
        Ok(Reception {
            ticket,
            need,
            timeline: Timeline {
                opened_ms: now,
                ..Timeline::default()
            },
            terminal: false,
        })
    }

    /// A stale callback is inert. A late one for this exact attempt may
    /// settle the transfer but must not restart a stopped consumer.
    pub fn observe(
        &mut self,
        rx: &mut Reception<'_>,
        destination: Endpoint<'_>,
        event: Event,
        now: u64,
    ) -> Result<(), Block> {
        if destination != rx.need.destination {
            return Err(Block::Binding);
        }
        self.member.current(&rx.ticket, now, true)?;
        let t = &mut rx.timeline;
        if t.released_ms.is_some() || rx.terminal && t.synchronized_ms.is_none() {
            return Err(Block::Stopped);
        }
        let expected = rx.need.bytes;
        match event {
            Event::Sent(n) if t.sent_ms.is_none() => {
                if n != expected {
                    return Err(Block::Extent);
                }
                t.sent_ms = Some(now);
            }
            Event::Written(n) if t.written_ms.is_none() => {
                if n != expected {
                    return Err(Block::Extent);
                }
                t.written_ms = Some(now);
            }
            Event::Materialized(n) if t.written_ms.is_some() && t.materialized_ms.is_none() => {
                if Some(n) != rx.need.materialize {
                    return Err(Block::Extent);
                }
                t.materialized_ms = Some(now);
            }
            Event::Synchronized
                if t.written_ms.is_some()
                    && t.synchronized_ms.is_none()
                    && (rx.need.materialize.is_none() || t.materialized_ms.is_some()) =>
            {
                let reg = destination.registration;
                if now >= rx.need.expires_ms
                    || self.member.phase() != Phase::Active
                    || t.stopped_ms.is_some()
                {
                    self.member.cancel(&rx.ticket, now)?;
                    t.stopped_ms.get_or_insert(now);
                    self.member.transfer_done(&rx.ticket, reg, now)?;
                } else if self.member.visible(&rx.ticket, reg, now)? {
                    t.visible_ms = Some(now);
                }
                t.synchronized_ms = Some(now);
                rx.terminal = true;
            }
            _ => return Err(Block::Order),
        }
        Ok(())
    }

    /// Revalidate *all* members under the parent's barrier lock before the
    /// first read. A withdrawn or changed binding stops this attempt for good.
    pub fn ready(
        &mut self,
        rx: &mut Reception<'_>,
        current: Option<Window<'_>>,
        now: u64,
    ) -> Result<(), Block> {
        self.member.current(&rx.ticket, now, false)?;
        let t = rx.timeline;
        if t.stopped_ms.is_some() || t.released_ms.is_some() || t.read_ms.is_some() {
            return Err(Block::Stopped);
        }
        if let Err(reason) = current.ok_or(Block::Window).and_then(|w| {
            rx.need.check(w, now)?;
            // A narrower observation remains binding even while waiting.
            rx.need.expires_ms = rx.need.expires_ms.min(w.expires_ms);
            if rx.need.compute_ms >= rx.need.expires_ms {
                return Err(Block::Window);
            }
            // A current grant cannot retroactively authorize an earlier
            // write. Only an independent landing may predate the compute slot.
            if w.opens_ms > t.opened_ms
                || (rx.need.storage == Storage::Compute
                    && w.compute.is_some_and(|slot| slot.since_ms > t.opened_ms))
            {
                return Err(Block::Window);
            }
            rx.need.compute(w, now)
        }) {
            if reason != Block::Compute || rx.need.storage == Storage::Compute {
                self.cancel(rx, now)?;
            }
            return Err(reason);
        }
        if t.visible_ms.is_none() {
            return Err(Block::Order);
        }

        Ok(())
    }

    /// Admission and the all-member decision still belong to the parent.
    pub fn read(
        &mut self,
        rx: &mut Reception<'_>,
        current: Option<Window<'_>>,
        now: u64,
    ) -> Result<LocalReader, Block> {
        self.ready(rx, current, now)?;
        let pin = self.member.consume(&rx.ticket, now)?;
        rx.timeline.read_ms = Some(now);
        Ok(pin)
    }

    pub fn cancel(&mut self, rx: &mut Reception<'_>, now: u64) -> Result<(), Block> {
        self.member.cancel(&rx.ticket, now)?;
        rx.timeline.stopped_ms.get_or_insert(now);
        Ok(())
    }

    /// Independent terminal evidence for an aborted transfer. Cancellation
    /// alone is insufficient. Never use a receipt from a newer registration.
    pub fn aborted(
        &mut self,
        rx: &mut Reception<'_>,
        original: Endpoint<'_>,
        now: u64,
    ) -> Result<(), Block> {
        if original != rx.need.destination {
            return Err(Block::Binding);
        }
        if rx.timeline.stopped_ms.is_none() || rx.terminal {
            return Err(Block::Order);
        }
        self.member
            .transfer_done(&rx.ticket, original.registration, now)?;
        rx.terminal = true;
        Ok(())
    }

    /// Trusted stop observation. Return true only on the unique credit.
    pub fn finish(&mut self, rx: &mut Reception<'_>, now: u64) -> Result<bool, Block> {
        self.member.current(&rx.ticket, now, true)?;
        if rx.timeline.released_ms.is_some() {
            return Ok(false);
        }
        rx.timeline.stopped_ms.get_or_insert(now);
        self.member.finish(&rx.ticket, now)?;
        let debit = self
            .ports
            .remove(&rx.need.destination.port)
            .ok_or(Block::Binding)?;
        self.free += debit;
        rx.timeline.released_ms = Some(now);
        Ok(true)
    }

    pub fn fence(&mut self) {
        self.member.fence();
    }

    pub fn release(&mut self, devices_returned: bool, now: u64) -> Result<Phase, Block> {
        Ok(self.member.release(devices_returned, now)?)
    }
}
