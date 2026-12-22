//! WR4 fixed-slot, in-memory device accounting. This does not allocate memory,
//! contact a driver, attest hardware isolation, or mint an execution grant.
//! The trusted host supplies fresh snapshots and a separate NodeAgent witness.
//! Outside this synthetic process the evidence must come from the actual device.

use crate::{ActivationIdentity, NodeAgent, fencing_digest};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use tachy_contract_ref::{ScopeRef, canonical_digest, valid_identifier};

/// Synthetic limits. Exceeding them never evicts a live lease or proof.
pub const MAX_MEMORY_SLOTS: u16 = 1024;
pub const MAX_MEMORY_USES: usize = 4096;
pub const CLEANUP_EVIDENCE_WINDOW_MS: u64 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryIsolation {
    Shared,
    Partitioned,
    Dedicated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryUse {
    Device,
    Transfer,
    Consumer,
    Mapping,
    Registration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryStop {
    Complete,
    Cancel,
    ProcessExit,
    Expired,
    Disconnected,
    Revoked,
    DeviceReset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryState {
    Active,
    Draining(MemoryStop),
    Quarantined(MemoryStop),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupOutcome {
    Zeroed,
    Destroyed,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopedMemoryError {
    InvalidConfiguration,
    UnsupportedIsolation,
    Unauthorized,
    ClockRollback,
    Stale,
    Capacity,
    Fenced,
    InFlight,
    CleanupUnproven,
}

use ScopedMemoryError as Error;

/// The approved local projection for one fixed-size extent. Construct only
/// from the authenticated host view of the admitted attempt and memory lease.
/// The host intersects all lease and execution windows before passing it in.
/// Never deserialize a client request as a grant.
#[derive(Clone, Copy)]
pub struct MemoryGrant<'a> {
    pub instance: MemoryInstance<'a>,
    pub scope: ScopeRef<'a>,
    pub identity: &'a ActivationIdentity,
    pub device_id: &'a str,
    pub device_epoch: u64,
    pub environment_epoch: u64,
    pub isolation: MemoryIsolation,
    pub lease_id: &'a str,
    pub lease_epoch: u64,
    pub slot: u16,
    pub generation: u64,
    pub revocation_epoch: u64,
    pub not_before_ms: u64,
    pub expires_at_ms: u64,
}

impl MemoryGrant<'_> {
    fn digest(&self) -> Result<(String, String), Error> {
        let id = self.identity;
        if self.scope.tenant_id != id.tenant_id
            || !valid_identifier(&id.run_id)
            || !valid_identifier(&id.activation_id)
            || !valid_identifier(self.lease_id)
            || self.lease_epoch == 0
        {
            return Err(Error::Unauthorized);
        }
        let scope = self.scope.digest().map_err(|_| Error::Unauthorized)?;
        let fence = fencing_digest(&id.fencing_token).map_err(|_| Error::Unauthorized)?;
        let digest = canonical_digest(
            "warp/memory-grant/v1",
            &[
                scope.as_bytes(),
                id.run_id.as_bytes(),
                id.activation_id.as_bytes(),
                &id.run_epoch.to_be_bytes(),
                &id.attempt.to_be_bytes(),
                fence.as_bytes(),
                self.device_id.as_bytes(),
                &self.device_epoch.to_be_bytes(),
                &self.environment_epoch.to_be_bytes(),
                self.lease_id.as_bytes(),
                &self.lease_epoch.to_be_bytes(),
                &self.slot.to_be_bytes(),
                &self.generation.to_be_bytes(),
                &self.revocation_epoch.to_be_bytes(),
                &self.not_before_ms.to_be_bytes(),
                &self.expires_at_ms.to_be_bytes(),
            ],
        )
        .map_err(|_| Error::Unauthorized)?;
        Ok((scope, digest))
    }
}

// Pointer identity never escapes this module. Unlike names, every instance
// remains unique as long as a ticket or observation from it still exists.
struct Instance {
    node_id: String,
    device_id: String,
    last_ms: AtomicU64,
}

impl Instance {
    fn tick(&self, now_ms: u64) -> Result<(), Error> {
        if now_ms < self.last_ms.fetch_max(now_ms, Ordering::AcqRel) {
            return Err(Error::ClockRollback);
        }
        Ok(())
    }
}

/// Separate non-clonable capability held by the synthetic NodeAgent witness.
/// The accounting pool alone cannot construct a cleanup proof.
pub struct MemoryObserver(Arc<Instance>);

/// Names an individual synthetic pool without granting access to its witness.
/// The host binds the instance during admission, never during replay.
#[derive(Clone, Copy)]
pub struct MemoryInstance<'a>(&'a Instance);

#[derive(Clone)]
struct Address {
    instance: Arc<Instance>,
    slot: u16,
    generation: u64,
}

/// Opaque handles are process-local. No pointer, driver handle, or raw
/// activation token is exported, logged or persisted.
pub struct ScopedMemoryLease(Address);

/// Trusted local projection of a single committed execution quantum.
#[derive(Clone, Copy)]
pub struct MemoryDispatch<'a> {
    pub scope: ScopeRef<'a>,
    pub run_id: &'a str,
    pub run_epoch: u64,
    pub revocation_epoch: u64,
    pub quantum_id: &'a str,
    pub lease_id: &'a str,
    pub expires_at_ms: u64,
}

struct LiveDebit {
    registered: AtomicBool,
    pool: Arc<Instance>,
    scope_digest: String,
    run_id: String,
    run_epoch: u64,
    revocation_epoch: u64,
    quantum_id: String,
    lease_id: String,
    expires_at_ms: u64,
}

struct ReleaseLink {
    // Only the allocated slot owns this capability. Dropping the pool or
    // fencing the slot retires eligibility without manufacturing a receipt.
    live: Option<Arc<LiveDebit>>,
    released: Weak<AtomicBool>,
}

/// Optional, single-use in-process link to one allocation's post-drain
/// confirmation. Move it to the accountant before dispatch. It cannot issue
/// work, identify a buffer on the wire, or release the slot by itself.
pub struct MemoryFence {
    live: Weak<LiveDebit>,
    released: Arc<AtomicBool>,
}

/// Kept exclusively by the trusted accountant. Dropping it disallows
/// additional uses. It cannot authorize work or fabricate a release.
pub struct MemoryReceipt(Arc<AtomicBool>);

impl MemoryReceipt {
    /// Only successful confirmation of this particular slot generation sets it.
    pub fn released(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

impl std::fmt::Debug for MemoryReceipt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryReceipt")
            .field("released", &self.released())
            .finish()
    }
}

impl MemoryFence {
    /// Read-only match at the accountant's current time. The host serializes
    /// registration with dispatch. Warp still checks the lease per operation.
    pub fn pending_for(&self, request: MemoryDispatch<'_>, now_ms: u64) -> bool {
        let Some(live) = self.live.upgrade() else {
            return false;
        };
        now_ms >= live.pool.last_ms.load(Ordering::Acquire)
            && now_ms < request.expires_at_ms
            && request.expires_at_ms == live.expires_at_ms
            && live.run_id == request.run_id
            && live.run_epoch == request.run_epoch
            && live.revocation_epoch == request.revocation_epoch
            && live.lease_id == request.lease_id
            && live.quantum_id == request.quantum_id
            && request.scope.digest().is_ok_and(|d| d == live.scope_digest)
    }

    /// Last fallible step of the local accountant's serialized admission.
    /// A rejected admission consumes the link. Cancel and drain the extent
    /// normally. Never hand this capability to an untrusted client.
    pub fn bind(self, request: MemoryDispatch<'_>, now_ms: u64) -> Result<MemoryReceipt, Error> {
        if !self.pending_for(request, now_ms) {
            return Err(Error::Unauthorized);
        }
        let live = self.live.upgrade().ok_or(Error::Fenced)?;
        live.pool.tick(now_ms)?;
        // The unique input is consumed by value, so there is only one writer.
        live.registered.store(true, Ordering::Release);
        Ok(MemoryReceipt(self.released))
    }
}

pub struct MemoryWork {
    address: Address,
    serial: u64,
}

struct Challenge {
    address: Address,
    environment_epoch: u64,
    issued_ms: u64,
    deadline_ms: u64,
    closed: AtomicBool,
}

pub struct CleanupRequest(Arc<Challenge>);

pub struct CleanupProof {
    challenge: Arc<Challenge>,
    outcome: CleanupOutcome,
    observed_ms: u64,
}

impl MemoryObserver {
    pub fn instance(&self) -> MemoryInstance<'_> {
        MemoryInstance(&self.0)
    }

    /// Inject a single independently observed outcome for a post-drain
    /// challenge. Even a failed observation consumes that challenge.
    pub fn observe_cleanup(
        &self,
        node: &NodeAgent,
        request: &CleanupRequest,
        outcome: CleanupOutcome,
        now_ms: u64,
    ) -> Result<CleanupProof, Error> {
        let challenge = &request.0;
        if !Arc::ptr_eq(&self.0, &challenge.address.instance)
            || node.facts.node_id != self.0.node_id
            || node.facts.environment_epoch != challenge.environment_epoch
            || challenge.closed.load(Ordering::Acquire)
        {
            return Err(Error::CleanupUnproven);
        }
        self.0.tick(now_ms)?;
        if now_ms < challenge.issued_ms
            || now_ms >= challenge.deadline_ms
            || challenge.closed.swap(true, Ordering::AcqRel)
        {
            return Err(Error::CleanupUnproven);
        }
        Ok(CleanupProof {
            challenge: challenge.clone(),
            outcome,
            observed_ms: now_ms,
        })
    }
}

struct Allocation {
    debit: Option<ReleaseLink>,
    lease_id: String,
    scope: String,
    digest: String,
    expires_at_ms: u64,
    stopped: Option<MemoryStop>,
    uses: BTreeMap<u64, MemoryUse>,
    in_flight: usize,
    challenge: Option<Arc<Challenge>>,
}

impl Allocation {
    fn fence(&mut self, reason: MemoryStop) {
        if let Some(link) = &mut self.debit {
            link.live = None;
        }
        if reason == MemoryStop::DeviceReset || self.stopped.is_none() {
            self.stopped = Some(reason);
        }
        self.invalidate_request();
    }

    fn invalidate_request(&mut self) {
        if let Some(old) = self.challenge.take() {
            old.closed.store(true, Ordering::Release);
        }
    }
}

struct Slot {
    generation: u64,
    allocation: Option<Allocation>,
}

/// Unique authority over an isolated logical slot set. Deliberately not
/// Clone. Use state(), generation() and free_bytes() for read-only snapshots.
/// A slot is charged until a current post-drain proof is confirmed.
pub struct ScopedMemoryPool {
    instance: Arc<Instance>,
    device_epoch: u64,
    environment_epoch: u64,
    revocation_epoch: u64,
    connected: bool,
    disconnected_at: Option<u64>,
    slot_bytes: u64,
    slots: Vec<Slot>,
    free_bytes: u64,
    work_count: usize,
    next_serial: u64,
}

impl ScopedMemoryPool {
    pub fn synthetic(
        node: &NodeAgent,
        device_id: &str,
        device_epoch: u64,
        isolation: MemoryIsolation,
        slot_bytes: u64,
        slot_count: u16,
        revocation_epoch: u64,
    ) -> Result<(Self, MemoryObserver), Error> {
        if isolation != MemoryIsolation::Shared {
            return Err(Error::UnsupportedIsolation);
        }
        if !valid_identifier(&node.facts.node_id)
            || !valid_identifier(device_id)
            || !(1..=MAX_MEMORY_SLOTS).contains(&slot_count)
            || slot_bytes == 0
        {
            return Err(Error::InvalidConfiguration);
        }
        let free_bytes = slot_bytes
            .checked_mul(u64::from(slot_count))
            .ok_or(Error::InvalidConfiguration)?;
        let instance = Arc::new(Instance {
            node_id: node.facts.node_id.clone(),
            device_id: device_id.into(),
            last_ms: AtomicU64::new(0),
        });
        let slots = (0..slot_count)
            .map(|_| Slot {
                generation: 1,
                allocation: None,
            })
            .collect();
        Ok((
            Self {
                instance: instance.clone(),
                device_epoch,
                environment_epoch: node.facts.environment_epoch,
                revocation_epoch,
                connected: true,
                disconnected_at: None,
                slot_bytes,
                slots,
                free_bytes,
                work_count: 0,
                next_serial: 0,
            },
            MemoryObserver(instance),
        ))
    }

    pub fn free_bytes(&self) -> u64 {
        self.free_bytes
    }

    pub fn generation(&self, slot: u16) -> Result<u64, Error> {
        self.slots
            .get(usize::from(slot))
            .map(|s| s.generation)
            .ok_or(Error::Stale)
    }

    fn index(&self, address: &Address) -> Result<usize, Error> {
        if !Arc::ptr_eq(&self.instance, &address.instance)
            || self.generation(address.slot)? != address.generation
        {
            return Err(Error::Stale);
        }
        Ok(usize::from(address.slot))
    }

    /// Snapshot at the last trusted clock observation for the whole pool.
    /// Another slot or the observer may have advanced the clock since this
    /// lease was touched. Never scan unrelated slots or grant a release here.
    pub fn state(&self, lease: &ScopedMemoryLease) -> Result<MemoryState, Error> {
        let alloc = self.slots[self.index(&lease.0)?]
            .allocation
            .as_ref()
            .ok_or(Error::Stale)?;
        let expired = self.instance.last_ms.load(Ordering::Acquire) >= alloc.expires_at_ms;
        Ok(
            match alloc.stopped.or(expired.then_some(MemoryStop::Expired)) {
                None => MemoryState::Active,
                Some(reason) if alloc.uses.is_empty() => MemoryState::Quarantined(reason),
                Some(reason) => MemoryState::Draining(reason),
            },
        )
    }

    fn current(&mut self, address: &Address, now_ms: u64) -> Result<&mut Allocation, Error> {
        let index = self.index(address)?;
        self.instance.tick(now_ms)?;
        let alloc = self.slots[index].allocation.as_mut().ok_or(Error::Stale)?;
        if alloc.stopped.is_none() && now_ms >= alloc.expires_at_ms {
            alloc.fence(MemoryStop::Expired);
        }
        Ok(alloc)
    }

    /// Apply an authenticated NodeAgent snapshot or timer tick. A reset,
    /// revocation or link change invalidates all pending proofs, including
    /// those for already fenced leases. Reconnection permits cleanup; new
    /// work additionally requires a fresh revocation cursor.
    pub fn observe(
        &mut self,
        observer: &MemoryObserver,
        node: &NodeAgent,
        device_epoch: u64,
        revocation_epoch: u64,
        connected: bool,
        now_ms: u64,
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(&self.instance, &observer.0)
            || node.facts.node_id != self.instance.node_id
            || device_epoch < self.device_epoch
            || node.facts.environment_epoch < self.environment_epoch
            || revocation_epoch < self.revocation_epoch
        {
            return Err(Error::Stale);
        }
        self.instance.tick(now_ms)?;
        let change = if device_epoch != self.device_epoch
            || node.facts.environment_epoch != self.environment_epoch
        {
            Some(MemoryStop::DeviceReset)
        } else if revocation_epoch != self.revocation_epoch {
            Some(MemoryStop::Revoked)
        } else if connected != self.connected {
            Some(MemoryStop::Disconnected)
        } else {
            None
        };
        self.device_epoch = device_epoch;
        self.environment_epoch = node.facts.environment_epoch;
        self.revocation_epoch = revocation_epoch;
        self.connected = connected;
        if !connected {
            self.disconnected_at = Some(revocation_epoch);
        }
        for slot in &mut self.slots {
            if let Some(alloc) = slot.allocation.as_mut() {
                if let Some(reason) = change {
                    alloc.fence(reason);
                } else if alloc.stopped.is_none() && now_ms >= alloc.expires_at_ms {
                    alloc.fence(MemoryStop::Expired);
                }
            }
        }
        Ok(())
    }

    fn validate(
        &self,
        node: &NodeAgent,
        grant: &MemoryGrant<'_>,
        now_ms: u64,
    ) -> Result<(String, String), Error> {
        if grant.isolation != MemoryIsolation::Shared {
            return Err(Error::UnsupportedIsolation);
        }
        if !self.connected
            || !std::ptr::eq(grant.instance.0, self.instance.as_ref())
            || self.disconnected_at == Some(self.revocation_epoch)
            || node.facts.node_id != self.instance.node_id
            || node.facts.environment_epoch != self.environment_epoch
            || grant.device_id != self.instance.device_id
            || grant.device_epoch != self.device_epoch
            || grant.environment_epoch != self.environment_epoch
            || grant.revocation_epoch != self.revocation_epoch
            || grant.generation != self.generation(grant.slot)?
            || now_ms < grant.not_before_ms
            || now_ms >= grant.expires_at_ms
        {
            return Err(Error::Unauthorized);
        }
        grant.digest()
    }

    pub fn reserve(
        &mut self,
        observer: &MemoryObserver,
        node: &NodeAgent,
        grant: &MemoryGrant<'_>,
        now_ms: u64,
    ) -> Result<ScopedMemoryLease, Error> {
        if !Arc::ptr_eq(&self.instance, &observer.0) {
            return Err(Error::Unauthorized);
        }
        self.instance.tick(now_ms)?;
        let (scope, digest) = self.validate(node, grant, now_ms)?;
        if self
            .slots
            .iter()
            .filter_map(|s| s.allocation.as_ref())
            .any(|a| a.scope == scope && a.lease_id == grant.lease_id)
        {
            return Err(Error::Capacity);
        }
        let slot = &mut self.slots[usize::from(grant.slot)];
        if slot.allocation.is_some() {
            return Err(Error::Capacity);
        }
        slot.allocation = Some(Allocation {
            debit: None,
            lease_id: grant.lease_id.into(),
            scope,
            digest,
            expires_at_ms: grant.expires_at_ms,
            stopped: None,
            uses: BTreeMap::new(),
            in_flight: 0,
            challenge: None,
        });
        self.free_bytes -= self.slot_bytes;
        Ok(ScopedMemoryLease(Address {
            instance: self.instance.clone(),
            slot: grant.slot,
            generation: grant.generation,
        }))
    }

    /// Reserve one tracked extent. A failed subsequent accounting admission
    /// leaves the lease with the host for normal cancellation and cleanup.
    /// Ordinary untracked slots do not allocate any of these objects.
    pub fn reserve_tracked(
        &mut self,
        observer: &MemoryObserver,
        node: &NodeAgent,
        grant: &MemoryGrant<'_>,
        quantum_id: &str,
        now_ms: u64,
    ) -> Result<(ScopedMemoryLease, MemoryFence), Error> {
        if !valid_identifier(quantum_id) {
            return Err(Error::Unauthorized);
        }
        let lease = self.reserve(observer, node, grant, now_ms)?;
        // reserve succeeded under this exclusive borrow. No external operation
        // or fallible state transition is allowed between allocation and link.
        let alloc = self.slots[usize::from(grant.slot)]
            .allocation
            .as_mut()
            .expect("freshly reserved slot");
        let live = Arc::new(LiveDebit {
            registered: AtomicBool::new(false),
            pool: self.instance.clone(),
            scope_digest: alloc.scope.clone(),
            run_id: grant.identity.run_id.clone(),
            run_epoch: grant.identity.run_epoch,
            revocation_epoch: grant.revocation_epoch,
            quantum_id: quantum_id.to_owned(),
            lease_id: alloc.lease_id.clone(),
            expires_at_ms: alloc.expires_at_ms,
        });
        let released = Arc::new(AtomicBool::new(false));
        let fence = MemoryFence {
            live: Arc::downgrade(&live),
            released: released.clone(),
        };
        alloc.debit = Some(ReleaseLink {
            live: Some(live),
            released: Arc::downgrade(&released),
        });
        Ok((lease, fence))
    }

    pub fn begin(
        &mut self,
        node: &NodeAgent,
        lease: &ScopedMemoryLease,
        grant: &MemoryGrant<'_>,
        kind: MemoryUse,
        now_ms: u64,
    ) -> Result<MemoryWork, Error> {
        if self.current(&lease.0, now_ms)?.stopped.is_some() {
            return Err(Error::Fenced);
        }
        let (_, digest) = self.validate(node, grant, now_ms)?;
        if self.work_count >= MAX_MEMORY_USES {
            return Err(Error::Capacity);
        }
        let serial = self.next_serial.checked_add(1).ok_or(Error::Capacity)?;
        let alloc = self.current(&lease.0, now_ms)?;
        if alloc.digest != digest
            || alloc.debit.as_ref().is_some_and(|link| {
                link.live
                    .as_ref()
                    .is_none_or(|live| !live.registered.load(Ordering::Acquire))
                    || link.released.strong_count() == 0
            })
        {
            return Err(Error::Unauthorized);
        }
        if !matches!(kind, MemoryUse::Mapping | MemoryUse::Registration) {
            alloc.in_flight += 1;
        }
        alloc.uses.insert(serial, kind);
        self.next_serial = serial;
        self.work_count += 1;
        Ok(MemoryWork {
            address: lease.0.clone(),
            serial,
        })
    }

    pub fn stop(
        &mut self,
        lease: &ScopedMemoryLease,
        reason: MemoryStop,
        now_ms: u64,
    ) -> Result<(), Error> {
        if !matches!(
            reason,
            MemoryStop::Complete | MemoryStop::Cancel | MemoryStop::ProcessExit
        ) {
            return Err(Error::Unauthorized);
        }
        let alloc = self.current(&lease.0, now_ms)?;
        if alloc.stopped.is_some() {
            return Err(Error::Fenced);
        }
        alloc.fence(reason);
        Ok(())
    }

    /// A late completion may retire only its own outstanding reference. It
    /// cannot grant work, publish results, or release the allocation.
    pub fn settle(&mut self, work: &MemoryWork, now_ms: u64) -> Result<(), Error> {
        let alloc = self.current(&work.address, now_ms)?;
        let kind = alloc.uses.get(&work.serial).ok_or(Error::Stale)?;
        if matches!(kind, MemoryUse::Mapping | MemoryUse::Registration) {
            if alloc.stopped.is_none() || alloc.in_flight != 0 {
                return Err(Error::InFlight);
            }
        } else {
            alloc.in_flight -= 1;
        }
        alloc.uses.remove(&work.serial);
        self.work_count -= 1;
        Ok(())
    }

    /// A replacement challenge invalidates all earlier answers. Missing
    /// evidence leaves the slot quarantined and fully charged.
    pub fn cleanup_request(
        &mut self,
        lease: &ScopedMemoryLease,
        now_ms: u64,
    ) -> Result<CleanupRequest, Error> {
        if !self.connected {
            return Err(Error::CleanupUnproven);
        }
        let environment_epoch = self.environment_epoch;
        let alloc = self.current(&lease.0, now_ms)?;
        if alloc.stopped.is_none() || !alloc.uses.is_empty() {
            return Err(Error::InFlight);
        }
        let challenge = Arc::new(Challenge {
            address: lease.0.clone(),
            environment_epoch,
            issued_ms: now_ms,
            deadline_ms: now_ms
                .checked_add(CLEANUP_EVIDENCE_WINDOW_MS)
                .ok_or(Error::CleanupUnproven)?,
            closed: AtomicBool::new(false),
        });
        alloc.invalidate_request();
        alloc.challenge = Some(challenge.clone());
        Ok(CleanupRequest(challenge))
    }

    pub fn confirm(&mut self, proof: &CleanupProof, now_ms: u64) -> Result<u64, Error> {
        let challenge = &proof.challenge;
        let index = self.index(&challenge.address)?;
        self.instance.tick(now_ms)?;
        let slot = &mut self.slots[index];
        let alloc = slot.allocation.as_ref().ok_or(Error::Stale)?;
        if !self.connected
            || !alloc
                .challenge
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, challenge))
            || alloc.stopped.is_none()
            || !alloc.uses.is_empty()
            || now_ms < proof.observed_ms
            || now_ms >= challenge.deadline_ms
            || !matches!(
                proof.outcome,
                CleanupOutcome::Zeroed | CleanupOutcome::Destroyed
            )
            || (alloc.stopped == Some(MemoryStop::DeviceReset)
                && proof.outcome != CleanupOutcome::Destroyed)
        {
            return Err(Error::CleanupUnproven);
        }
        let generation = slot.generation.checked_add(1).ok_or(Error::Capacity)?;
        let free_bytes = self
            .free_bytes
            .checked_add(self.slot_bytes)
            .ok_or(Error::Capacity)?;
        let debit = slot.allocation.take().and_then(|a| a.debit);
        slot.generation = generation;
        self.free_bytes = free_bytes;
        if let Some(flag) = debit.and_then(|link| link.released.upgrade()) {
            flag.store(true, Ordering::Release);
        }
        Ok(self.slot_bytes)
    }
}
