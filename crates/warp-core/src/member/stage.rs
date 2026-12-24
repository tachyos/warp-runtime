//! One member's local view of a committed service. The parent owns the group
//! decision, the all-member barrier, admission and any whole-result publication.
//! A ticket, reader or lease here never authorizes work in another process.

pub mod receive;

use super::{Cleanup, Lease, Manifest, Member, MemberError as Error, Phase, Placement};
use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};
use tachy_contract_ref::valid_identifier;

/// The local host supplies these facts from the admitted stage and current
/// destination registration. They are not an authorization or wire format.
#[derive(Clone, Copy, Debug)]
pub struct StageKey<'a> {
    pub tenant: &'a str,
    pub project: &'a str,
    pub run: &'a str,
    /// Loom RunEpoch, initially 0. Independent of nonzero lease generations.
    pub epoch: u64,
    pub attempt: u64,
    pub phase: u64,
    pub registration: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Ord, PartialOrd)]
struct Series {
    tenant: String,
    project: String,
    run: String,
    phase: u64,
}

#[derive(Debug)]
struct Address {
    series: Series,
    version: (u64, u64),
    registration: u64,
}

/// Keep the original ticket at the source of asynchronous callbacks. An equal
/// key, including one from an identical reservation, cannot reconstruct it.
#[derive(Debug)]
pub struct StageTicket(Arc<Address>);

/// Keep this guard alive until the local consumer actually exits. Forgetting
/// the guard leaves its slot occupied. This is independent of page readers.
#[must_use = "retain the local reader for the entire use"]
#[derive(Debug)]
pub struct LocalReader {
    _pin: Arc<()>,
}

#[derive(Debug, PartialEq, Eq)]
enum Transfer {
    Pending,
    Visible,
    Stopped,
}

#[derive(Debug, PartialEq, Eq)]
enum State {
    Open,
    Stopping,
    Finished,
}

#[derive(Debug)]
struct Work {
    address: Arc<Address>,
    transfer: Transfer,
    state: State,
    // None means consumption has never happened. A dead Weak is still
    // evidence that this attempt already took its one execution opportunity.
    reader: Option<Weak<()>>,
}

impl Work {
    fn readers_gone(&self) -> bool {
        self.reader
            .as_ref()
            .is_none_or(|reader| reader.upgrade().is_none())
    }
}

/// One process-local reservation. Keep the last attempt of each admitted
/// series until the lease is retired so a retry cannot reopen an old attempt.
#[derive(Debug)]
pub struct LocalMember {
    member: Member,
    lease: Lease,
    local: Placement,
    work: BTreeMap<Series, Work>,
    occupied: usize,
}

impl LocalMember {
    pub fn new(manifest: Manifest, local: Placement) -> Result<Self, Error> {
        let (lease, members) = Lease::reserve(manifest)?;
        let member = members
            .into_iter()
            .find(|m| m.placement == local)
            .ok_or(Error::WrongBinding)?;
        Ok(Self {
            member,
            lease,
            local,
            work: BTreeMap::new(),
            occupied: 0,
        })
    }

    pub fn prepare(&mut self, now_ms: u64) -> Result<Phase, Error> {
        self.member.prepare(&self.lease, self.local, now_ms)
    }

    /// The trusted decision owner sends this only after committing this manifest.
    pub fn activate(&mut self, now_ms: u64) -> Result<Phase, Error> {
        self.member.activate(&self.lease, self.local, now_ms)
    }

    pub fn phase(&self) -> Phase {
        self.member.phase()
    }

    pub fn occupied(&self) -> usize {
        self.occupied
    }

    pub fn held(&self, ticket: &StageTicket) -> bool {
        self.lookup(ticket)
            .is_ok_and(|w| w.state != State::Finished)
    }

    fn lookup(&self, ticket: &StageTicket) -> Result<&Work, Error> {
        self.work
            .get(&ticket.0.series)
            .filter(|w| Arc::ptr_eq(&w.address, &ticket.0))
            .ok_or(Error::WrongBinding)
    }

    // After expiry or fencing, only terminal observations may make progress.
    fn tick(&mut self, now_ms: u64, cleanup: bool) -> Result<(), Error> {
        match self.member.check(&self.lease, self.local, now_ms) {
            Ok(()) if cleanup || self.phase() == Phase::Active => Ok(()),
            Err(Error::Expired) if cleanup => Ok(()),
            Ok(()) => Err(Error::WrongPhase),
            Err(e) => Err(e),
        }
    }

    fn current(
        &mut self,
        ticket: &StageTicket,
        now_ms: u64,
        cleanup: bool,
    ) -> Result<&mut Work, Error> {
        self.lookup(ticket)?;
        self.tick(now_ms, cleanup)?;
        self.work
            .get_mut(&ticket.0.series)
            .ok_or(Error::WrongBinding)
    }

    /// Pin a local destination before its transfer starts. This does not
    /// claim a compute slot from the parent or start a consumer.
    pub fn begin(&mut self, key: StageKey<'_>, now_ms: u64) -> Result<StageTicket, Error> {
        if ![key.tenant, key.project, key.run]
            .into_iter()
            .all(valid_identifier)
            || [key.attempt, key.phase, key.registration].contains(&0)
        {
            return Err(Error::WrongBinding);
        }
        self.tick(now_ms, false)?;
        let series = Series {
            tenant: key.tenant.into(),
            project: key.project.into(),
            run: key.run.into(),
            phase: key.phase,
        };
        let version = (key.epoch, key.attempt);
        if let Some(previous) = self.work.get(&series) {
            if version <= previous.address.version {
                return Err(Error::WrongBinding);
            }
            if previous.state != State::Finished {
                return Err(Error::CleanupPending);
            }
        }
        if self.occupied >= self.lease.manifest().slots as usize {
            return Err(Error::CleanupPending);
        }
        let address = Arc::new(Address {
            series: series.clone(),
            version,
            registration: key.registration,
        });
        self.work.insert(
            series,
            Work {
                address: address.clone(),
                transfer: Transfer::Pending,
                state: State::Open,
                reader: None,
            },
        );
        self.occupied += 1;
        Ok(StageTicket(address))
    }

    /// Record a synchronized completion at this target. A late completion
    /// after cancellation ends the transfer without making data visible.
    pub fn visible(
        &mut self,
        ticket: &StageTicket,
        registration: u64,
        now_ms: u64,
    ) -> Result<bool, Error> {
        self.transfer(ticket, registration, now_ms, true)
    }

    /// Independent terminal evidence for a transfer that did not become
    /// visible. Never call this solely because a cancel or timeout occurred.
    pub fn transfer_done(
        &mut self,
        ticket: &StageTicket,
        registration: u64,
        now_ms: u64,
    ) -> Result<(), Error> {
        self.transfer(ticket, registration, now_ms, false)
            .map(|_| ())
    }

    fn transfer(
        &mut self,
        ticket: &StageTicket,
        registration: u64,
        now_ms: u64,
        synchronized: bool,
    ) -> Result<bool, Error> {
        if registration != ticket.0.registration {
            return Err(Error::WrongBinding);
        }
        let w = self.current(ticket, now_ms, !synchronized)?;
        if w.transfer != Transfer::Pending {
            return Err(Error::WrongPhase);
        }
        let visible = synchronized && w.state == State::Open;
        w.transfer = if visible {
            Transfer::Visible
        } else {
            Transfer::Stopped
        };
        Ok(visible)
    }

    /// Called once after group admission, with the latest local observation.
    pub fn consume(&mut self, ticket: &StageTicket, now_ms: u64) -> Result<LocalReader, Error> {
        let w = self.current(ticket, now_ms, false)?;
        if w.state != State::Open || w.transfer != Transfer::Visible || w.reader.is_some() {
            return Err(Error::WrongPhase);
        }
        let pin = Arc::new(());
        w.reader = Some(Arc::downgrade(&pin));
        Ok(LocalReader { _pin: pin })
    }

    pub fn cancel(&mut self, ticket: &StageTicket, now_ms: u64) -> Result<(), Error> {
        let w = self.current(ticket, now_ms, true)?;
        if w.state == State::Finished {
            return Err(Error::WrongPhase);
        }
        w.state = State::Stopping;
        Ok(())
    }

    /// A trusted stop observation blocks any new consumer. It is not a
    /// transfer receipt or evidence of reader exit. Retry after those arrive.
    pub fn finish(&mut self, ticket: &StageTicket, now_ms: u64) -> Result<(), Error> {
        let w = self.current(ticket, now_ms, true)?;
        if w.state == State::Finished {
            return Ok(());
        }
        w.state = State::Stopping;
        if w.transfer == Transfer::Pending || !w.readers_gone() {
            return Err(Error::CleanupPending);
        }
        w.state = State::Finished;
        self.occupied -= 1;
        Ok(())
    }

    pub fn fence(&mut self) {
        self.member.fence();
    }

    /// Require separate device-return evidence after every stage has drained.
    /// A dropped process or a lost connection is not that evidence.
    pub fn release(&mut self, devices_returned: bool, now_ms: u64) -> Result<Phase, Error> {
        self.tick(now_ms, true)?;
        if self.occupied != 0 {
            return Err(Error::CleanupPending);
        }
        let proof = self.lease.cleanup(Cleanup {
            member: self.local,
            stopped: self.work.values().all(|w| w.state == State::Finished),
            transfers_done: self.work.values().all(|w| w.transfer != Transfer::Pending),
            readers_gone: self.work.values().all(Work::readers_gone),
            devices_returned,
        });
        self.member.release(&self.lease, proof)
    }
}
