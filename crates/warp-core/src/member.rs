//! In-process member of a Cell deployment. The embedding Cell owns the
//! reservation table and supplies verified local observations. Local activation
//! alone never opens an endpoint or grants a request access to data.

pub mod stage;

use std::sync::Arc;
use tachy_contract_ref::valid_identifier;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub node: u16,
    pub generation: u64,
    /// Exclusive device mask on this node.
    pub devices: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub cell: u64,
    pub term: u64,
    pub group: u64,
    pub generation: u64,
    pub attempt: u64,
    pub layout: String,
    pub slots: u32,
    pub expires_ms: u64,
    /// One entry per required node, in ascending node order.
    pub members: Vec<Placement>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberError {
    InvalidManifest,
    WrongBinding,
    ClockRollback,
    Expired,
    WrongPhase,
    CleanupPending,
}

/// A handle to exactly one local reservation. Recreating even a byte-for-byte
/// copy of its manifest cannot obtain the original handle.
#[derive(Clone, Debug)]
pub struct Lease(Arc<Manifest>);

impl Lease {
    /// Mint one member per placement together with the lease. A cloned
    /// lease cannot recreate a lost, fenced or released state machine.
    pub fn reserve(plan: Manifest) -> Result<(Self, Vec<Member>), MemberError> {
        if [
            plan.cell,
            plan.term,
            plan.group,
            plan.generation,
            plan.attempt,
            plan.expires_ms,
        ]
        .contains(&0)
            || plan.slots == 0
            || !valid_identifier(&plan.layout)
            || plan.members.is_empty()
            || plan
                .members
                .iter()
                .any(|p| p.node == 0 || p.generation == 0 || p.devices == 0)
            || !plan.members.windows(2).all(|w| w[0].node < w[1].node)
        {
            return Err(MemberError::InvalidManifest);
        }
        let lease = Self(Arc::new(plan));
        let members = lease
            .manifest()
            .members
            .iter()
            .map(|&placement| Member {
                lease: lease.clone(),
                placement,
                phase: Phase::Reserved,
                last_ms: 0,
            })
            .collect();
        Ok((lease, members))
    }

    /// Attach at the origin of the observation, before callbacks are queued.
    pub fn cleanup(&self, facts: Cleanup) -> CleanupReceipt<'_> {
        CleanupReceipt { lease: self, facts }
    }

    pub fn manifest(&self) -> &Manifest {
        &self.0
    }

    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Reserved,
    Prepared,
    Active,
    Fenced,
    Released,
}

/// Terminal local observations supplied by the trusted runtime for this lease.
/// A timeout, disconnect or internal buffer return is insufficient.
#[derive(Clone, Copy, Debug)]
pub struct Cleanup {
    pub member: Placement,
    pub stopped: bool,
    pub transfers_done: bool,
    pub readers_gone: bool,
    pub devices_returned: bool,
}

/// A late receipt stays bound to its original lease even if a later attempt
/// uses the same node, device mask and registration generation.
#[derive(Clone, Copy, Debug)]
pub struct CleanupReceipt<'a> {
    lease: &'a Lease,
    facts: Cleanup,
}

impl CleanupReceipt<'_> {
    pub fn member(&self) -> Placement {
        self.facts.member
    }
}

#[derive(Debug)]
pub struct Member {
    lease: Lease,
    placement: Placement,
    phase: Phase,
    last_ms: u64,
}

impl Member {
    pub fn phase(&self) -> Phase {
        self.phase
    }

    fn check(&mut self, lease: &Lease, local: Placement, now_ms: u64) -> Result<(), MemberError> {
        if !self.lease.same(lease) || self.placement != local {
            return Err(MemberError::WrongBinding);
        }
        if now_ms < self.last_ms {
            return Err(MemberError::ClockRollback);
        }
        self.last_ms = now_ms;
        if now_ms >= self.lease.manifest().expires_ms {
            self.fence();
            return Err(MemberError::Expired);
        }
        Ok(())
    }

    pub fn prepare(
        &mut self,
        lease: &Lease,
        local: Placement,
        now_ms: u64,
    ) -> Result<Phase, MemberError> {
        self.check(lease, local, now_ms)?;
        match self.phase {
            Phase::Reserved => self.phase = Phase::Prepared,
            Phase::Prepared | Phase::Active => (),
            _ => return Err(MemberError::WrongPhase),
        }
        Ok(Phase::Prepared)
    }

    /// Called only by the decision owner after committing this exact lease.
    pub fn activate(
        &mut self,
        committed: &Lease,
        local: Placement,
        now_ms: u64,
    ) -> Result<Phase, MemberError> {
        self.check(committed, local, now_ms)?;
        if !matches!(self.phase, Phase::Prepared | Phase::Active) {
            return Err(MemberError::WrongPhase);
        }
        self.phase = Phase::Active;
        Ok(Phase::Active)
    }

    pub fn fence(&mut self) {
        if self.phase != Phase::Released {
            self.phase = Phase::Fenced;
        }
    }

    pub fn release(
        &mut self,
        lease: &Lease,
        receipt: CleanupReceipt<'_>,
    ) -> Result<Phase, MemberError> {
        let proof = receipt.facts;
        if !self.lease.same(lease)
            || !self.lease.same(receipt.lease)
            || proof.member != self.placement
        {
            return Err(MemberError::WrongBinding);
        }
        if !matches!(self.phase, Phase::Fenced | Phase::Released) {
            return Err(MemberError::WrongPhase);
        }
        if !proof.stopped || !proof.transfers_done || !proof.readers_gone || !proof.devices_returned
        {
            return Err(MemberError::CleanupPending);
        }
        self.phase = Phase::Released;
        Ok(Phase::Released)
    }
}
