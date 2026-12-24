//! Warp Runtime reference state machine.
//!
//! This crate intentionally implements only deterministic, in-memory contracts.
//! It does not expose GPU pointers, file descriptors, network queues, or secrets.
//! Every business write is checked against activation identity, run epoch, attempt,
//! and fencing token before a caller can reach a real provider implementation.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::fmt;

pub mod artifact;
pub mod execution;
pub mod facts;
pub mod member;
pub use artifact::{
    ArtifactRef, ArtifactVerifier, RequiredCapabilitiesContract, RuntimeKind, RuntimeProfile,
    VerificationError, WarpCapsule,
};
pub mod tool;
pub use facts::{
    Completion, CompletionOutcome, FailureClass, ResourceUsage, ToolIntent, ToolOutcome,
    ToolReceipt,
};
pub use tool::{MockToolProvider, ToolMode};

pub mod provider;
pub mod readiness;
pub use provider::{InvokeReceipt, MockInferenceProvider, NodeAgent, NodeFacts, ProviderError};
pub use readiness::{ReadinessObservation, ReadinessReason};
pub mod memory;
pub use memory::{DeviceMemoryPool, MemoryError, MemoryLease};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActivationState {
    Proposed,
    Validating,
    Starting,
    Active,
    Pausing,
    Suspended,
    Canceling,
    Stopping,
    Completing,
    Failed,
    Released,
}

impl ActivationState {
    fn can_transition_to(&self, next: &Self) -> bool {
        use ActivationState::*;
        matches!(
            (self, next),
            (Proposed, Validating)
                | (Validating, Starting)
                | (Validating, Failed)
                | (Starting, Active)
                | (Starting, Failed)
                | (Active, Pausing)
                | (Active, Canceling)
                | (Active, Completing)
                | (Active, Failed)
                | (Pausing, Suspended)
                | (Pausing, Failed)
                | (Suspended, Starting)
                | (Suspended, Canceling)
                | (Suspended, Failed)
                | (Canceling, Stopping)
                | (Canceling, Failed)
                | (Stopping, Released)
                | (Stopping, Failed)
                | (Completing, Released)
                | (Completing, Failed)
                | (Failed, Released)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WarpError {
    InvalidTransition {
        from: ActivationState,
        to: ActivationState,
    },
    FencingMismatch,
    EpochMismatch {
        expected: u64,
        actual: u64,
    },
    AttemptMismatch {
        expected: u32,
        actual: u32,
    },
    ActivationMismatch,
    CapabilityMissing(String),
    LayoutUnsupported(String),
    LayoutMismatch {
        expected: String,
        actual: Option<String>,
    },
    PermissionDenied,
    BindingUnavailable,
    RouteDecisionExpired,
    RouteDecisionMismatch(String),
    LeaseEpochMismatch,
    ProviderRevisionMismatch,
}

impl fmt::Display for WarpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTransition { from, to } => {
                write!(f, "invalid activation transition: {from:?} -> {to:?}")
            }
            Self::FencingMismatch => write!(f, "fencing token mismatch"),
            Self::EpochMismatch { expected, actual } => {
                write!(f, "run epoch mismatch: expected {expected}, got {actual}")
            }
            Self::AttemptMismatch { expected, actual } => {
                write!(f, "attempt mismatch: expected {expected}, got {actual}")
            }
            Self::ActivationMismatch => write!(f, "activation identity mismatch"),
            Self::CapabilityMissing(name) => write!(f, "provider capability missing: {name}"),
            Self::LayoutUnsupported(layout) => write!(f, "unsupported state layout: {layout}"),
            Self::LayoutMismatch { expected, actual } => write!(
                f,
                "state layout mismatch: expected {expected}, got {actual:?}"
            ),
            Self::PermissionDenied => write!(f, "state permission denied"),
            Self::BindingUnavailable => write!(f, "state binding unavailable"),
            Self::RouteDecisionExpired => write!(f, "route decision expired"),
            Self::RouteDecisionMismatch(field) => write!(f, "route decision mismatch: {field}"),
            Self::LeaseEpochMismatch => write!(f, "lease epoch is invalid"),
            Self::ProviderRevisionMismatch => write!(f, "provider revision mismatch"),
        }
    }
}

impl std::error::Error for WarpError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivationIdentity {
    pub activation_id: String,
    pub run_id: String,
    pub tenant_id: String,
    pub run_epoch: u64,
    pub attempt: u32,
    pub fencing_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutedActivationRequest {
    #[serde(default)]
    pub authorization_scope_digest: Option<String>,
    #[serde(default)]
    pub inference_plan_ref: Option<String>,
    #[serde(default)]
    pub backend_variant_ref: Option<String>,
    pub decision_id: String,
    pub scope_id: String,
    pub namespace_digest: String,
    pub policy_revision: String,
    pub selected_endpoint: String,
    pub run_id: String,
    pub tenant_id: String,
    pub run_epoch: u64,
    /// Opaque epoch identifier carried from the routing layer. The numeric
    /// `environment_epoch` below is the local Warp fence. Adapters must bind
    /// both values explicitly instead of relying on an implicit conversion.
    pub environment_epoch_ref: String,
    pub environment_epoch: u64,
    pub lease_epoch: u64,
    pub fencing_token_digest: String,
    pub activation_fencing_digest: String,
    pub provider_revision: String,
    pub layout_fingerprint: String,
    pub expires_at_ms: u64,
}

/// Local activation check. Only the digest may leave the node boundary.
pub fn fencing_digest(token: &str) -> Result<String, WarpError> {
    if !tachy_contract_ref::valid_identifier(token) {
        return Err(WarpError::FencingMismatch);
    }
    tachy_contract_ref::canonical_digest("warp/fencing/v1", &[token.as_bytes()])
        .map_err(|_| WarpError::FencingMismatch)
}

impl RoutedActivationRequest {
    pub fn validate_at(
        &self,
        identity: &ActivationIdentity,
        provider_id: &str,
        node_environment_epoch: u64,
        provider: &ProviderCapabilities,
        now_ms: u64,
    ) -> Result<(), WarpError> {
        if identity.activation_id.is_empty()
            || identity.attempt == 0
            || identity.run_id.is_empty()
            || self.decision_id.is_empty()
            || self.scope_id.is_empty()
            || self.namespace_digest.is_empty()
            || self.policy_revision.is_empty()
            || self.tenant_id.is_empty()
            || self.environment_epoch_ref.is_empty()
        {
            return Err(WarpError::RouteDecisionMismatch("identity metadata".into()));
        }
        if now_ms >= self.expires_at_ms {
            return Err(WarpError::RouteDecisionExpired);
        }
        if self.selected_endpoint != provider_id || provider.provider_id != provider_id {
            return Err(WarpError::RouteDecisionMismatch("selected_endpoint".into()));
        }
        if self.tenant_id != identity.tenant_id
            || self.run_id != identity.run_id
            || self.run_epoch != identity.run_epoch
        {
            return Err(WarpError::RouteDecisionMismatch(
                if self.tenant_id != identity.tenant_id {
                    "tenant identity"
                } else {
                    "run identity"
                }
                .into(),
            ));
        }
        if self.environment_epoch != node_environment_epoch
            || self.environment_epoch != provider.environment_epoch
        {
            return Err(WarpError::EpochMismatch {
                expected: node_environment_epoch,
                actual: self.environment_epoch,
            });
        }
        if self.lease_epoch == 0
            || self.fencing_token_digest.is_empty()
            || self.fencing_token_digest != self.activation_fencing_digest
            || self.fencing_token_digest != fencing_digest(&identity.fencing_token)?
        {
            return Err(WarpError::LeaseEpochMismatch);
        }
        if self.provider_revision.is_empty() || self.provider_revision != provider.provider_revision
        {
            return Err(WarpError::ProviderRevisionMismatch);
        }
        if self.layout_fingerprint.is_empty()
            || !provider
                .supported_layouts
                .iter()
                .any(|layout| layout == &self.layout_fingerprint)
        {
            return Err(WarpError::LayoutMismatch {
                expected: self.layout_fingerprint.clone(),
                actual: None,
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeActivation {
    pub identity: ActivationIdentity,
    pub provider_id: String,
    pub node_id: String,
    pub state: ActivationState,
}

impl RuntimeActivation {
    pub fn proposed(
        identity: ActivationIdentity,
        provider_id: impl Into<String>,
        node_id: impl Into<String>,
    ) -> Self {
        Self {
            identity,
            provider_id: provider_id.into(),
            node_id: node_id.into(),
            state: ActivationState::Proposed,
        }
    }

    pub fn transition(&mut self, next: ActivationState) -> Result<(), WarpError> {
        if self.state.can_transition_to(&next) {
            self.state = next;
            Ok(())
        } else {
            Err(WarpError::InvalidTransition {
                from: self.state.clone(),
                to: next,
            })
        }
    }

    pub fn assert_fenced(&self, guard: &FencedWrite) -> Result<(), WarpError> {
        if self.identity.activation_id != guard.activation_id {
            return Err(WarpError::ActivationMismatch);
        }
        if self.identity.run_epoch != guard.run_epoch {
            return Err(WarpError::EpochMismatch {
                expected: self.identity.run_epoch,
                actual: guard.run_epoch,
            });
        }
        if self.identity.attempt != guard.attempt {
            return Err(WarpError::AttemptMismatch {
                expected: self.identity.attempt,
                actual: guard.attempt,
            });
        }
        if self.identity.fencing_token != guard.fencing_token {
            return Err(WarpError::FencingMismatch);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FencedWrite {
    pub activation_id: String,
    pub run_epoch: u64,
    pub attempt: u32,
    pub fencing_token: String,
}

pub type FencedWriteGuard = FencedWrite;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub provider_id: String,
    pub provider_revision: String,
    pub cancellable: bool,
    pub checkpointable: bool,
    pub continuable: bool,
    pub migratable: bool,
    pub forkable: bool,
    pub external_execution: bool,
    pub supported_layouts: Vec<String>,
    pub environment_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RequiredCapabilities {
    pub cancellable: bool,
    pub checkpointable: bool,
    pub continuable: bool,
    pub migratable: bool,
    pub forkable: bool,
    pub external_execution: bool,
    pub layout: Option<String>,
}

impl ProviderCapabilities {
    pub fn validate(&self, required: &RequiredCapabilities) -> Result<(), WarpError> {
        let checks = [
            (required.cancellable, self.cancellable, "cancellable"),
            (
                required.checkpointable,
                self.checkpointable,
                "checkpointable",
            ),
            (required.continuable, self.continuable, "continuable"),
            (required.migratable, self.migratable, "migratable"),
            (required.forkable, self.forkable, "forkable"),
            (
                required.external_execution,
                self.external_execution,
                "external_execution",
            ),
        ];
        for (needed, available, name) in checks {
            if needed && !available {
                return Err(WarpError::CapabilityMissing(name.to_owned()));
            }
        }
        if let Some(layout) = &required.layout
            && !self
                .supported_layouts
                .iter()
                .any(|candidate| candidate == layout)
        {
            return Err(WarpError::LayoutUnsupported(layout.clone()));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateRef {
    pub id: String,
    pub revision: String,
    pub layout_fingerprint: Option<String>,
    pub tenant_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingResult {
    Complete,
    Partial,
    Miss,
    Stale,
    ChecksumFailure,
    PermissionFailure,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateBinding {
    pub state: StateRef,
    pub result: BindingResult,
    pub bound_epoch: u64,
}

impl StateBinding {
    pub fn publishable(&self) -> Result<(), WarpError> {
        match self.result {
            BindingResult::Complete => Ok(()),
            BindingResult::PermissionFailure => Err(WarpError::PermissionDenied),
            BindingResult::Partial
            | BindingResult::Miss
            | BindingResult::Stale
            | BindingResult::ChecksumFailure => Err(WarpError::BindingUnavailable),
        }
    }

    pub fn validate_for(
        &self,
        requesting_tenant: &str,
        expected_layout: Option<&str>,
        expected_epoch: u64,
    ) -> Result<(), WarpError> {
        if self.state.tenant_id != requesting_tenant {
            return Err(WarpError::PermissionDenied);
        }
        if self.bound_epoch != expected_epoch {
            return Err(WarpError::EpochMismatch {
                expected: expected_epoch,
                actual: self.bound_epoch,
            });
        }
        if let Some(expected) = expected_layout
            && self.state.layout_fingerprint.as_deref() != Some(expected)
        {
            return Err(WarpError::LayoutMismatch {
                expected: expected.to_owned(),
                actual: self.state.layout_fingerprint.clone(),
            });
        }
        self.publishable()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryPath {
    Replay,
    GenericBackend,
    SpecializedBackend,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionPlan {
    pub plan_id: String,
    pub proof_status: String,
    pub recovery_path: RecoveryPath,
    pub required_layout: Option<String>,
}

impl ExecutionPlan {
    pub fn select_path(
        &self,
        guards_hold: bool,
        requesting_tenant: &str,
        binding: &StateBinding,
        expected_epoch: u64,
    ) -> RecoveryPath {
        if !guards_hold
            || binding
                .validate_for(
                    requesting_tenant,
                    self.required_layout.as_deref(),
                    expected_epoch,
                )
                .is_err()
        {
            return RecoveryPath::Replay;
        }
        self.recovery_path.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> ActivationIdentity {
        ActivationIdentity {
            activation_id: "a-1".into(),
            run_id: "run-1".into(),
            tenant_id: "tenant-a".into(),
            run_epoch: 7,
            attempt: 1,
            fencing_token: "f-7".into(),
        }
    }

    #[test]
    fn lifecycle_reaches_released_only_through_safe_states() {
        let mut activation = RuntimeActivation::proposed(identity(), "infer", "node-a");
        for state in [
            ActivationState::Validating,
            ActivationState::Starting,
            ActivationState::Active,
            ActivationState::Completing,
            ActivationState::Released,
        ] {
            activation.transition(state).unwrap();
        }
        assert_eq!(activation.state, ActivationState::Released);
        assert!(activation.transition(ActivationState::Active).is_err());
    }

    #[test]
    fn stale_epoch_is_rejected_before_business_write() {
        let activation = RuntimeActivation::proposed(identity(), "infer", "node-a");
        let guard = FencedWrite {
            activation_id: "a-1".into(),
            run_epoch: 6,
            attempt: 1,
            fencing_token: "f-6".into(),
        };
        assert!(matches!(
            activation.assert_fenced(&guard),
            Err(WarpError::EpochMismatch { .. })
        ));
    }

    #[test]
    fn provider_capability_and_layout_are_hard_constraints() {
        let caps = ProviderCapabilities {
            provider_id: "infer".into(),
            provider_revision: "r1".into(),
            cancellable: true,
            checkpointable: false,
            continuable: true,
            migratable: false,
            forkable: false,
            external_execution: false,
            supported_layouts: vec!["paged-kv-v1".into()],
            environment_epoch: 3,
        };
        let required = RequiredCapabilities {
            checkpointable: true,
            layout: Some("paged-kv-v1".into()),
            ..Default::default()
        };
        assert!(matches!(
            caps.validate(&required),
            Err(WarpError::CapabilityMissing(_))
        ));
    }

    #[test]
    fn partial_binding_cannot_be_published() {
        let binding = StateBinding {
            state: StateRef {
                id: "s-1".into(),
                revision: "r1".into(),
                layout_fingerprint: None,
                tenant_id: "t-1".into(),
            },
            result: BindingResult::Partial,
            bound_epoch: 7,
        };
        assert_eq!(binding.publishable(), Err(WarpError::BindingUnavailable));
        let plan = ExecutionPlan {
            plan_id: "p-1".into(),
            proof_status: "proven".into(),
            recovery_path: RecoveryPath::SpecializedBackend,
            required_layout: None,
        };
        assert_eq!(
            plan.select_path(true, "t-1", &binding, 7),
            RecoveryPath::Replay
        );
    }

    #[test]
    fn cross_tenant_or_stale_layout_binding_falls_back() {
        let binding = StateBinding {
            state: StateRef {
                id: "s-2".into(),
                revision: "r1".into(),
                layout_fingerprint: Some("layout-a".into()),
                tenant_id: "tenant-a".into(),
            },
            result: BindingResult::Complete,
            bound_epoch: 7,
        };
        assert_eq!(
            binding.validate_for("tenant-b", Some("layout-a"), 7),
            Err(WarpError::PermissionDenied)
        );
        assert!(matches!(
            binding.validate_for("tenant-a", Some("layout-b"), 7),
            Err(WarpError::LayoutMismatch { .. })
        ));
        assert!(matches!(
            binding.validate_for("tenant-a", Some("layout-a"), 6),
            Err(WarpError::EpochMismatch { .. })
        ));
    }

    #[test]
    fn contracts_round_trip_as_json() {
        let activation = RuntimeActivation::proposed(identity(), "infer", "node-a");
        let value = serde_json::to_value(&activation).unwrap();
        assert_eq!(value["identity"]["run_epoch"], 7);
    }
}
