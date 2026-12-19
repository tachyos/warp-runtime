//! In-memory Node Agent and Provider Mock for M1 local integration.

use crate::{
    ActivationIdentity, ActivationState, FencedWrite, ProviderCapabilities, RequiredCapabilities,
    RuntimeActivation, StateBinding, WarpError,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeFacts {
    pub node_id: String,
    pub environment_epoch: u64,
    pub provider_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    Warp(WarpError),
    UnknownActivation,
    AlreadyStarted,
    NotActive,
    RequestIdempotencyConflict,
}

impl From<WarpError> for ProviderError {
    fn from(value: WarpError) -> Self {
        Self::Warp(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvokeReceipt {
    pub activation_id: String,
    pub request_id: String,
    pub provider_revision: String,
    pub output_digest: String,
    pub output_sequence: u64,
}

#[derive(Debug, Clone)]
pub struct MockInferenceProvider {
    pub provider_id: String,
    pub capabilities: ProviderCapabilities,
    outputs: HashMap<(String, String), InvokeReceipt>,
}

impl MockInferenceProvider {
    pub fn new(provider_id: impl Into<String>, environment_epoch: u64) -> Self {
        let provider_id = provider_id.into();
        Self {
            capabilities: ProviderCapabilities {
                provider_id: provider_id.clone(),
                provider_revision: "mock-v1".into(),
                cancellable: true,
                checkpointable: true,
                continuable: true,
                migratable: true,
                forkable: true,
                external_execution: false,
                supported_layouts: vec!["paged-kv-v1".into(), "contiguous-kv-v1".into()],
                environment_epoch,
            },
            provider_id,
            outputs: HashMap::new(),
        }
    }

    pub fn invoke(
        &mut self,
        activation: &RuntimeActivation,
        guard: &FencedWrite,
        request_id: impl Into<String>,
        input_digest: &str,
    ) -> Result<InvokeReceipt, ProviderError> {
        activation.assert_fenced(guard)?;
        if activation.state != ActivationState::Active {
            return Err(ProviderError::NotActive);
        }
        let request_id = request_id.into();
        let key = (
            activation.identity.activation_id.clone(),
            request_id.clone(),
        );
        let digest = format!(
            "sha256:mock:{}:{}",
            input_digest, activation.identity.run_epoch
        );
        if let Some(existing) = self.outputs.get(&key) {
            if existing.output_digest != digest {
                return Err(ProviderError::RequestIdempotencyConflict);
            }
            return Ok(existing.clone());
        }
        let receipt = InvokeReceipt {
            activation_id: activation.identity.activation_id.clone(),
            request_id: request_id.clone(),
            provider_revision: self.capabilities.provider_revision.clone(),
            output_digest: digest,
            output_sequence: self.outputs.len() as u64,
        };
        self.outputs.insert(key, receipt.clone());
        Ok(receipt)
    }

    pub fn validate_required(&self, required: &RequiredCapabilities) -> Result<(), WarpError> {
        self.capabilities.validate(required)
    }
}

#[derive(Debug, Clone)]
pub struct NodeAgent {
    pub facts: NodeFacts,
    pub activations: HashMap<String, RuntimeActivation>,
}

impl NodeAgent {
    pub fn new(node_id: impl Into<String>, environment_epoch: u64) -> Self {
        Self {
            facts: NodeFacts {
                node_id: node_id.into(),
                environment_epoch,
                provider_ids: Vec::new(),
            },
            activations: HashMap::new(),
        }
    }

    pub fn register_provider(&mut self, provider_id: impl Into<String>) {
        let provider_id = provider_id.into();
        if !self.facts.provider_ids.contains(&provider_id) {
            self.facts.provider_ids.push(provider_id);
        }
    }

    pub fn start_activation(
        &mut self,
        identity: ActivationIdentity,
        provider_id: impl Into<String>,
        required: &RequiredCapabilities,
        provider: &MockInferenceProvider,
    ) -> Result<(), ProviderError> {
        let provider_id = provider_id.into();
        if self.activations.contains_key(&identity.activation_id) {
            return Err(ProviderError::AlreadyStarted);
        }
        if provider.provider_id != provider_id || !self.facts.provider_ids.contains(&provider_id) {
            return Err(ProviderError::Warp(WarpError::CapabilityMissing(
                provider_id,
            )));
        }
        if provider.capabilities.environment_epoch != self.facts.environment_epoch {
            return Err(ProviderError::Warp(WarpError::EpochMismatch {
                expected: self.facts.environment_epoch,
                actual: provider.capabilities.environment_epoch,
            }));
        }
        provider.validate_required(required)?;
        let mut activation =
            RuntimeActivation::proposed(identity, provider_id, self.facts.node_id.clone());
        activation.transition(ActivationState::Validating)?;
        activation.transition(ActivationState::Starting)?;
        activation.transition(ActivationState::Active)?;
        self.activations
            .insert(activation.identity.activation_id.clone(), activation);
        Ok(())
    }

    pub fn activation(&self, activation_id: &str) -> Option<&RuntimeActivation> {
        self.activations.get(activation_id)
    }

    pub fn bind_state(
        &self,
        activation_id: &str,
        binding: &StateBinding,
        tenant_id: &str,
        expected_layout: Option<&str>,
    ) -> Result<(), ProviderError> {
        let activation = self
            .activations
            .get(activation_id)
            .ok_or(ProviderError::UnknownActivation)?;
        binding.validate_for(tenant_id, expected_layout, activation.identity.run_epoch)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BindingResult, StateRef};

    fn identity() -> ActivationIdentity {
        ActivationIdentity {
            activation_id: "a-1".into(),
            run_id: "r-1".into(),
            run_epoch: 1,
            attempt: 1,
            fencing_token: "f-1".into(),
        }
    }

    #[test]
    fn node_agent_starts_only_capable_provider() {
        let mut node = NodeAgent::new("node-a", 3);
        let provider = MockInferenceProvider::new("infer", 3);
        node.register_provider("infer");
        node.start_activation(
            identity(),
            "infer",
            &RequiredCapabilities {
                layout: Some("paged-kv-v1".into()),
                ..Default::default()
            },
            &provider,
        )
        .unwrap();
        assert_eq!(
            node.activation("a-1").unwrap().state,
            ActivationState::Active
        );
    }

    #[test]
    fn mock_provider_is_idempotent_and_fenced() {
        let mut node = NodeAgent::new("node-a", 3);
        let mut provider = MockInferenceProvider::new("infer", 3);
        node.register_provider("infer");
        node.start_activation(
            identity(),
            "infer",
            &RequiredCapabilities::default(),
            &provider,
        )
        .unwrap();
        let activation = node.activation("a-1").unwrap().clone();
        let guard = FencedWrite {
            activation_id: "a-1".into(),
            run_epoch: 1,
            attempt: 1,
            fencing_token: "f-1".into(),
        };
        let first = provider
            .invoke(&activation, &guard, "req-1", "input-a")
            .unwrap();
        let second = provider
            .invoke(&activation, &guard, "req-1", "input-a")
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(first.provider_revision, "mock-v1");
        let stale = FencedWrite {
            run_epoch: 0,
            ..guard
        };
        assert!(matches!(
            provider.invoke(&activation, &stale, "req-2", "input-a"),
            Err(ProviderError::Warp(WarpError::EpochMismatch { .. }))
        ));
    }

    #[test]
    fn node_agent_rejects_cross_tenant_binding() {
        let mut node = NodeAgent::new("node-a", 1);
        let provider = MockInferenceProvider::new("infer", 1);
        node.register_provider("infer");
        node.start_activation(
            identity(),
            "infer",
            &RequiredCapabilities::default(),
            &provider,
        )
        .unwrap();
        let binding = StateBinding {
            state: StateRef {
                id: "s".into(),
                revision: "1".into(),
                layout_fingerprint: None,
                tenant_id: "tenant-a".into(),
            },
            result: BindingResult::Complete,
            bound_epoch: 1,
        };
        assert!(matches!(
            node.bind_state("a-1", &binding, "tenant-b", None),
            Err(ProviderError::Warp(WarpError::PermissionDenied))
        ));
    }
}
