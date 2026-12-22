//! Device-memory lease accounting without exposing physical GPU handles.
//!
//! The reference pool models the lifecycle boundary that a Metal or CUDA
//! implementation must preserve. It accounts bytes and ownership only. A real
//! backend may attach an opaque allocation internally, but that handle must
//! never enter a Warp capsule, schedule decision, or Console payload.

// The single-domain simulator below intentionally has no conversion to or
// from a scoped pool. Its clone, release and expiry paths cannot operate on
// scoped allocations or on an alias of their accounting state.
mod scoped;
pub use scoped::*;

use crate::{ActivationIdentity, FencedWrite, WarpError};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLease {
    pub lease_id: String,
    pub activation_id: String,
    pub tenant_id: String,
    pub bytes: u64,
    pub run_epoch: u64,
    pub attempt: u32,
    pub expires_at_ms: u64,
    pub released: bool,
    #[serde(skip)]
    fencing_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryError {
    InvalidSize,
    InvalidTtl,
    DuplicateLease,
    CapacityExceeded { requested: u64, available: u64 },
    UnknownLease,
    AlreadyReleased,
    TenantMismatch,
    Fencing(WarpError),
}

impl std::fmt::Display for MemoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSize => f.write_str("memory lease size must be positive"),
            Self::InvalidTtl => f.write_str("memory lease expiry must be in the future"),
            Self::DuplicateLease => f.write_str("memory lease id already exists"),
            Self::CapacityExceeded {
                requested,
                available,
            } => write!(
                f,
                "memory capacity exceeded: requested {requested}, available {available}"
            ),
            Self::UnknownLease => f.write_str("unknown memory lease"),
            Self::AlreadyReleased => f.write_str("memory lease is already released"),
            Self::TenantMismatch => f.write_str("memory lease tenant does not match"),
            Self::Fencing(error) => write!(f, "memory lease fencing failed: {error}"),
        }
    }
}

impl std::error::Error for MemoryError {}

#[derive(Debug, Clone)]
pub struct DeviceMemoryPool {
    pub device_id: String,
    pub capacity_bytes: u64,
    pub environment_epoch: u64,
    free_bytes: u64,
    leases: HashMap<String, MemoryLease>,
}

impl DeviceMemoryPool {
    pub fn new(device_id: impl Into<String>, capacity_bytes: u64, environment_epoch: u64) -> Self {
        Self {
            device_id: device_id.into(),
            capacity_bytes,
            environment_epoch,
            free_bytes: capacity_bytes,
            leases: HashMap::new(),
        }
    }

    pub fn free_bytes(&self) -> u64 {
        self.free_bytes
    }

    pub fn lease(
        &mut self,
        identity: &ActivationIdentity,
        tenant_id: &str,
        lease_id: impl Into<String>,
        bytes: u64,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<MemoryLease, MemoryError> {
        if tenant_id != identity.tenant_id || !tachy_contract_ref::valid_identifier(tenant_id) {
            return Err(MemoryError::TenantMismatch);
        }
        if bytes == 0 {
            return Err(MemoryError::InvalidSize);
        }
        let lease_id = lease_id.into();
        if self.leases.contains_key(&lease_id) {
            return Err(MemoryError::DuplicateLease);
        }
        let expires_at_ms = now_ms.checked_add(ttl_ms).ok_or(MemoryError::InvalidTtl)?;
        if expires_at_ms <= now_ms {
            return Err(MemoryError::InvalidTtl);
        }
        if bytes > self.free_bytes {
            return Err(MemoryError::CapacityExceeded {
                requested: bytes,
                available: self.free_bytes,
            });
        }
        let lease = MemoryLease {
            lease_id: lease_id.clone(),
            activation_id: identity.activation_id.clone(),
            tenant_id: tenant_id.into(),
            bytes,
            run_epoch: identity.run_epoch,
            attempt: identity.attempt,
            expires_at_ms,
            released: false,
            fencing_token: identity.fencing_token.clone(),
        };
        self.free_bytes -= bytes;
        self.leases.insert(lease_id, lease.clone());
        Ok(lease)
    }

    pub fn release(
        &mut self,
        lease_id: &str,
        guard: &FencedWrite,
        tenant_id: &str,
    ) -> Result<u64, MemoryError> {
        let lease = self
            .leases
            .get_mut(lease_id)
            .ok_or(MemoryError::UnknownLease)?;
        if lease.tenant_id != tenant_id {
            return Err(MemoryError::TenantMismatch);
        }
        if lease.activation_id != guard.activation_id {
            return Err(MemoryError::Fencing(WarpError::ActivationMismatch));
        }
        if lease.run_epoch != guard.run_epoch {
            return Err(MemoryError::Fencing(WarpError::EpochMismatch {
                expected: lease.run_epoch,
                actual: guard.run_epoch,
            }));
        }
        if lease.attempt != guard.attempt {
            return Err(MemoryError::Fencing(WarpError::AttemptMismatch {
                expected: lease.attempt,
                actual: guard.attempt,
            }));
        }
        if lease.fencing_token != guard.fencing_token {
            return Err(MemoryError::Fencing(WarpError::FencingMismatch));
        }
        if lease.released {
            return Err(MemoryError::AlreadyReleased);
        }
        lease.released = true;
        self.free_bytes = self
            .free_bytes
            .saturating_add(lease.bytes)
            .min(self.capacity_bytes);
        Ok(lease.bytes)
    }

    pub fn reclaim_expired(&mut self, now_ms: u64) -> u64 {
        let mut reclaimed: u64 = 0;
        for lease in self.leases.values_mut() {
            if !lease.released && now_ms >= lease.expires_at_ms {
                lease.released = true;
                reclaimed = reclaimed.saturating_add(lease.bytes);
            }
        }
        self.free_bytes = self
            .free_bytes
            .saturating_add(reclaimed)
            .min(self.capacity_bytes);
        reclaimed
    }

    pub fn get_lease(&self, lease_id: &str) -> Option<&MemoryLease> {
        self.leases.get(lease_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> ActivationIdentity {
        ActivationIdentity {
            activation_id: "activation-1".into(),
            run_id: "run-1".into(),
            tenant_id: "tenant-a".into(),
            run_epoch: 7,
            attempt: 2,
            fencing_token: "fence-1".into(),
        }
    }

    fn guard() -> FencedWrite {
        FencedWrite {
            activation_id: "activation-1".into(),
            run_epoch: 7,
            attempt: 2,
            fencing_token: "fence-1".into(),
        }
    }

    #[test]
    fn memory_pool_accounts_capacity_and_fenced_release() {
        let mut pool = DeviceMemoryPool::new("metal-0", 1024, 7);
        let lease = pool
            .lease(&identity(), "tenant-a", "mem-1", 768, 10, 100)
            .unwrap();
        assert_eq!(lease.bytes, 768);
        assert_eq!(pool.free_bytes(), 256);
        assert_eq!(pool.release("mem-1", &guard(), "tenant-a"), Ok(768));
        assert_eq!(pool.free_bytes(), 1024);
        assert_eq!(
            pool.release("mem-1", &guard(), "tenant-a"),
            Err(MemoryError::AlreadyReleased)
        );
    }

    #[test]
    fn stale_or_cross_tenant_release_cannot_reclaim_memory() {
        let mut pool = DeviceMemoryPool::new("cuda-0", 512, 3);
        assert_eq!(
            pool.lease(&identity(), "tenant-b", "mem-1", 128, 10, 100),
            Err(MemoryError::TenantMismatch)
        );
        assert_eq!(pool.free_bytes(), 512);
        assert!(pool.get_lease("mem-1").is_none());
        pool.lease(&identity(), "tenant-a", "mem-1", 128, 10, 100)
            .unwrap();
        assert_eq!(
            pool.release("mem-1", &guard(), "tenant-b"),
            Err(MemoryError::TenantMismatch)
        );
        let stale = FencedWrite {
            run_epoch: 6,
            ..guard()
        };
        assert!(matches!(
            pool.release("mem-1", &stale, "tenant-a"),
            Err(MemoryError::Fencing(WarpError::EpochMismatch { .. }))
        ));
        let wrong_token = FencedWrite {
            fencing_token: "wrong".into(),
            ..guard()
        };
        assert_eq!(
            pool.release("mem-1", &wrong_token, "tenant-a"),
            Err(MemoryError::Fencing(WarpError::FencingMismatch))
        );
        assert_eq!(pool.free_bytes(), 384);
    }

    #[test]
    fn expired_lease_is_reclaimed_once() {
        let mut pool = DeviceMemoryPool::new("cuda-0", 256, 3);
        pool.lease(&identity(), "tenant-a", "mem-1", 64, 10, 5)
            .unwrap();
        assert_eq!(pool.reclaim_expired(14), 0);
        assert_eq!(pool.reclaim_expired(15), 64);
        assert_eq!(pool.reclaim_expired(16), 0);
        assert_eq!(pool.free_bytes(), 256);
    }

    #[test]
    fn capacity_and_invalid_inputs_are_hard_failures() {
        let mut pool = DeviceMemoryPool::new("metal-0", 64, 1);
        assert_eq!(
            pool.lease(&identity(), "tenant-a", "zero", 0, 1, 1),
            Err(MemoryError::InvalidSize)
        );
        assert!(matches!(
            pool.lease(&identity(), "tenant-a", "large", 65, 1, 1),
            Err(MemoryError::CapacityExceeded { .. })
        ));
        assert_eq!(
            pool.lease(&identity(), "tenant-a", "overflow", 1, u64::MAX, 1),
            Err(MemoryError::InvalidTtl)
        );
    }
}
