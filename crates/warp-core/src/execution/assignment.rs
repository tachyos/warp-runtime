//! A trusted local dispatcher binds its approved transfer before handing the
//! attempt to the node. This is not a wire format or a way to verify a grant.
//! No raw fencing token, model data or device pointer is retained here.

use super::{ExecutionGrant, PublicationReceipt};
use crate::{ActivationIdentity, RoutedActivationRequest, WarpError};
use std::sync::{Arc, Mutex};
use tachy_contract_ref::{is_sha256, valid_identifier};

/// One confirmed local-reuse decision, backed by separate CT1 observations.
pub struct AssignedPrefix<'a> {
    pub node_id: &'a str,
    pub profile_id: &'a str,
    pub profile_revision: &'a str,
    pub model_revision: &'a str,
    pub demand_ref: &'a str,
    pub completion_id: &'a str,
    pub transfer_digest: &'a str,
    pub tokens: u32,
    pub revocation_epoch: u64,
    pub confirmed_at_ms: u64,
}

/// A single whole-result slot owned by an admitted Run. Its dispatcher
/// must retain this same instance across all attempts, retries and handovers.
/// Independent Runs never share one, even if the user-visible names match.
#[derive(Clone, Default, Debug)]
pub struct RunPublication(Arc<Mutex<bool>>);

impl RunPublication {
    pub fn is_open(&self) -> bool {
        self.0.lock().is_ok_and(|published| !*published)
    }

    // The caller holds the attempt lock. Only the final state transition
    // runs under the Run lock. All verification and computation precede it.
    #[cfg(feature = "verified-inference")]
    fn commit(&self, transition: impl FnOnce() -> Result<(), WarpError>) -> Result<(), WarpError> {
        let mut published = self.0.lock().map_err(|_| WarpError::PermissionDenied)?;
        if *published {
            return Err(WarpError::PermissionDenied);
        }
        transition()?;
        *published = true;
        Ok(())
    }
}

#[derive(Default, Debug)]
struct Progress {
    execution: Option<String>,
    #[cfg(feature = "verified-inference")]
    started: bool,
    fenced: bool,
    published: bool,
}

#[derive(Debug)]
struct Instance {
    activation_id: String,
    attempt: u32,
    completion_id: String,
    publication: RunPublication,
    progress: Mutex<Progress>,
}

/// In-process correlation held by the issuer. No serialization or execution
/// authority. Equal field values from another dispatch are not this instance.
#[derive(Clone, Debug)]
pub struct AssignmentId(Arc<Instance>);

impl AssignmentId {
    pub fn activation_id(&self) -> &str {
        &self.0.activation_id
    }
    pub fn attempt(&self) -> u32 {
        self.0.attempt
    }
    pub fn completion_id(&self) -> &str {
        &self.0.completion_id
    }
    /// Register the exact execution on the issuer's live, funded ticket.
    /// Only one registration is possible. Idempotent replay belongs to the
    /// issuer, which also knows the reservation and attempt identities.
    pub fn bind_execution(&self, digest: &str) -> Result<(), WarpError> {
        if !is_sha256(digest) {
            return Err(WarpError::BindingUnavailable);
        }
        let mut p = self
            .0
            .progress
            .lock()
            .map_err(|_| WarpError::PermissionDenied)?;
        if p.fenced || p.execution.is_some() || !self.0.publication.is_open() {
            return Err(WarpError::PermissionDenied);
        }
        p.execution = Some(digest.to_owned());
        Ok(())
    }

    /// Final cost can be settled without a publication only after the issuer
    /// has fenced this instance. Never classify a committed output as a miss.
    pub fn stopped_without_publication(&self) -> bool {
        self.0
            .progress
            .lock()
            .is_ok_and(|p| p.fenced && !p.published)
    }

    /// Stop new work, including a previously prepared publication. Returns
    /// false if output was already committed. This never confirms cleanup.
    pub fn fence(&self) -> bool {
        let mut p = self.0.progress.lock().unwrap_or_else(|e| e.into_inner());
        if p.published {
            return false;
        }
        p.fenced = true;
        true
    }

    // Serialize only the small in-process state transitions, never inference,
    // hashing token sequences, network access, or an external provider call.
    #[cfg(feature = "verified-inference")]
    pub(super) fn advance(
        &self,
        publish: bool,
        transition: impl FnOnce() -> Result<(), WarpError>,
    ) -> Result<(), WarpError> {
        let mut p = self
            .0
            .progress
            .lock()
            .map_err(|_| WarpError::PermissionDenied)?;
        if !p.started || p.fenced || p.published {
            return Err(WarpError::PermissionDenied);
        }
        if publish {
            self.0.publication.commit(transition)?;
            p.published = true;
            Ok(())
        } else if self.0.publication.is_open() {
            transition()
        } else {
            Err(WarpError::PermissionDenied)
        }
    }

    pub fn matches(&self, receipt: &PublicationReceipt) -> bool {
        Arc::ptr_eq(&self.0, &receipt.assignment.0)
    }
}

pub struct LocalAssignment {
    route: RoutedActivationRequest,
    id: AssignmentId,
    node_id: String,
    profile_id: String,
    profile_revision: String,
    model_revision: String,
    demand_ref: String,
    transfer_digest: String,
    tokens: u32,
    revocation_epoch: u64,
    confirmed_at_ms: u64,
}

impl LocalAssignment {
    /// Only the dispatcher may supply these facts. Construct from the
    /// admitted Run, confirmed route and materialization, never the node's
    /// ExecutionGrant or a Prefill callback. A retry needs a new assignment.
    pub fn new(
        route: RoutedActivationRequest,
        identity: &ActivationIdentity,
        prefix: AssignedPrefix<'_>,
        publication: &RunPublication,
    ) -> Result<Self, WarpError> {
        if ![
            &identity.activation_id,
            prefix.node_id,
            prefix.profile_id,
            prefix.profile_revision,
            prefix.model_revision,
            prefix.demand_ref,
            prefix.completion_id,
        ]
        .iter()
        .all(|v| valid_identifier(v))
            || !is_sha256(prefix.transfer_digest)
            || prefix.tokens == 0
            || identity.attempt == 0
            || route.run_id != identity.run_id
            || route.run_epoch != identity.run_epoch
            || route.tenant_id != identity.tenant_id
            || route.activation_fencing_digest != crate::fencing_digest(&identity.fencing_token)?
            || prefix.confirmed_at_ms >= route.expires_at_ms
        {
            return Err(WarpError::BindingUnavailable);
        }
        Ok(Self {
            route,
            id: AssignmentId(Arc::new(Instance {
                activation_id: identity.activation_id.clone(),
                attempt: identity.attempt,
                completion_id: prefix.completion_id.into(),
                publication: publication.clone(),
                progress: Mutex::default(),
            })),
            node_id: prefix.node_id.into(),
            profile_id: prefix.profile_id.into(),
            profile_revision: prefix.profile_revision.into(),
            model_revision: prefix.model_revision.into(),
            demand_ref: prefix.demand_ref.into(),
            transfer_digest: prefix.transfer_digest.into(),
            tokens: prefix.tokens,
            revocation_epoch: prefix.revocation_epoch,
            confirmed_at_ms: prefix.confirmed_at_ms,
        })
    }

    pub fn id(&self) -> &AssignmentId {
        &self.id
    }
    pub fn route(&self) -> &RoutedActivationRequest {
        &self.route
    }
    pub fn node_id(&self) -> &str {
        &self.node_id
    }
    pub fn model_revision(&self) -> &str {
        &self.model_revision
    }
    pub fn demand_ref(&self) -> &str {
        &self.demand_ref
    }

    /// Check all facts pinned by this stage in addition to the node's
    /// independent checks of the route, deployment and current execution.
    pub fn check(&self, grant: &ExecutionGrant<'_>, now_ms: u64) -> Result<(), WarpError> {
        let id = grant.identity;
        if now_ms < self.confirmed_at_ms
            || now_ms >= self.route.expires_at_ms
            || now_ms < grant.not_before_ms
            || now_ms >= grant.expires_at_ms
        {
            return Err(WarpError::RouteDecisionExpired);
        }
        if self.id.activation_id() != id.activation_id
            || self.id.attempt() != id.attempt
            || self.profile_id != grant.profile.profile_id
            || self.profile_revision != grant.profile.profile_revision
            || self.revocation_epoch != grant.revocation_epoch
            || self.tokens != grant.token_count
            || grant.transfer_digest != Some(&self.transfer_digest)
        {
            return Err(WarpError::BindingUnavailable);
        }
        Ok(())
    }

    #[cfg(feature = "verified-inference")]
    pub(super) fn claim<T>(
        &self,
        start: impl FnOnce(&str) -> Result<T, crate::ProviderError>,
    ) -> Result<T, crate::ProviderError> {
        let mut progress = self
            .id
            .0
            .progress
            .lock()
            .map_err(|_| crate::ProviderError::NotActive)?;
        if progress.fenced || !self.id.0.publication.is_open() {
            return Err(crate::ProviderError::NotActive);
        }
        if progress.started {
            return Err(crate::ProviderError::AlreadyStarted);
        }
        let digest = progress
            .execution
            .as_deref()
            .ok_or(crate::ProviderError::NotActive)?;
        let result = start(digest)?;
        progress.started = true;
        Ok(result)
    }
}
