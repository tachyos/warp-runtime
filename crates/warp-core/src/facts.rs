//! Warp-side logical facts emitted after Provider execution.

use crate::{FencedWrite, InvokeReceipt, RuntimeActivation, WarpError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletionOutcome {
    Succeeded,
    Failed,
    Canceled,
    Uncertain,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    None,
    ProviderCrash,
    GpuReset,
    NodeLost,
    StateMiss,
    PartialStateHit,
    ChecksumFailure,
    PermissionDenied,
    LeaseExpired,
    StaleEpoch,
    DuplicateCompletion,
    ControlPlaneUnavailable,
    ObservationUnavailable,
    UnknownExternalOutcome,
    InvalidContract,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ResourceUsage {
    pub cpu_millis: u64,
    pub gpu_millis: u64,
    pub hbm_bytes: u64,
    pub dram_bytes: u64,
    pub network_bytes: u64,
    pub nvme_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Completion {
    pub completion_id: String,
    pub run_id: String,
    pub activation_id: String,
    pub quantum_id: String,
    pub run_epoch: u64,
    pub attempt: u32,
    pub outcome: CompletionOutcome,
    pub failure_class: FailureClass,
    pub output_ref: Option<String>,
    pub state_ref: Option<String>,
    pub provider_revision: String,
    pub fencing_token: String,
    pub resource_usage: ResourceUsage,
    pub accepted_output_units: u64,
    pub idempotency_key: String,
    pub observed_at_ms: u64,
}

impl Completion {
    pub fn succeeded(
        activation: &RuntimeActivation,
        quantum_id: impl Into<String>,
        receipt: &InvokeReceipt,
        observed_at_ms: u64,
    ) -> Self {
        Self {
            completion_id: format!("completion:{}", receipt.request_id),
            run_id: activation.identity.run_id.clone(),
            activation_id: activation.identity.activation_id.clone(),
            quantum_id: quantum_id.into(),
            run_epoch: activation.identity.run_epoch,
            attempt: activation.identity.attempt,
            outcome: CompletionOutcome::Succeeded,
            failure_class: FailureClass::None,
            output_ref: Some(format!("digest:{}", receipt.output_digest)),
            state_ref: None,
            provider_revision: receipt.provider_revision.clone(),
            fencing_token: activation.identity.fencing_token.clone(),
            resource_usage: ResourceUsage::default(),
            accepted_output_units: 1,
            idempotency_key: format!("completion-key:{}", receipt.request_id),
            observed_at_ms,
        }
    }

    pub fn failed(
        activation: &RuntimeActivation,
        quantum_id: impl Into<String>,
        failure_class: FailureClass,
        observed_at_ms: u64,
    ) -> Self {
        Self {
            completion_id: format!(
                "failure:{}:{}",
                activation.identity.activation_id, observed_at_ms
            ),
            run_id: activation.identity.run_id.clone(),
            activation_id: activation.identity.activation_id.clone(),
            quantum_id: quantum_id.into(),
            run_epoch: activation.identity.run_epoch,
            attempt: activation.identity.attempt,
            outcome: CompletionOutcome::Failed,
            failure_class,
            output_ref: None,
            state_ref: None,
            provider_revision: "mock-v1".into(),
            fencing_token: activation.identity.fencing_token.clone(),
            resource_usage: ResourceUsage::default(),
            accepted_output_units: 0,
            idempotency_key: format!(
                "failure-key:{}:{}",
                activation.identity.activation_id, observed_at_ms
            ),
            observed_at_ms,
        }
    }

    pub fn assert_fenced(&self, guard: &FencedWrite) -> Result<(), WarpError> {
        if self.activation_id != guard.activation_id {
            return Err(WarpError::ActivationMismatch);
        }
        if self.run_epoch != guard.run_epoch {
            return Err(WarpError::EpochMismatch {
                expected: self.run_epoch,
                actual: guard.run_epoch,
            });
        }
        if self.attempt != guard.attempt {
            return Err(WarpError::AttemptMismatch {
                expected: self.attempt,
                actual: guard.attempt,
            });
        }
        if self.fencing_token != guard.fencing_token {
            return Err(WarpError::FencingMismatch);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolIntent {
    pub tool_run_id: String,
    pub run_id: String,
    pub run_epoch: u64,
    pub idempotency_key: String,
    pub capability_grant_ref: String,
    pub input_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutcome {
    Succeeded,
    Failed,
    Uncertain,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolReceipt {
    pub tool_run_id: String,
    pub idempotency_key: String,
    pub outcome: ToolOutcome,
    pub result_ref: Option<String>,
    pub failure_class: Option<FailureClass>,
    pub observed_at_ms: u64,
}

impl ToolReceipt {
    pub fn validate(&self, intent: &ToolIntent) -> Result<(), WarpError> {
        if self.tool_run_id != intent.tool_run_id || self.idempotency_key != intent.idempotency_key
        {
            return Err(WarpError::ActivationMismatch);
        }
        match self.outcome {
            ToolOutcome::Succeeded if self.result_ref.is_none() || self.failure_class.is_some() => {
                Err(WarpError::BindingUnavailable)
            }
            ToolOutcome::Failed | ToolOutcome::Uncertain if self.failure_class.is_none() => {
                Err(WarpError::BindingUnavailable)
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ActivationIdentity, ActivationState, InvokeReceipt};

    fn activation() -> RuntimeActivation {
        RuntimeActivation {
            identity: ActivationIdentity {
                activation_id: "a-1".into(),
                run_id: "r-1".into(),
                tenant_id: "tenant-a".into(),
                run_epoch: 2,
                attempt: 1,
                fencing_token: "f-2".into(),
            },
            provider_id: "infer".into(),
            node_id: "node-a".into(),
            state: ActivationState::Active,
        }
    }

    #[test]
    fn successful_receipt_emits_logical_completion() {
        let receipt = InvokeReceipt {
            activation_id: "a-1".into(),
            request_id: "req-1".into(),
            provider_revision: "mock-v1".into(),
            output_digest: "sha256:x".into(),
            output_sequence: 0,
        };
        let completion = Completion::succeeded(&activation(), "q-1", &receipt, 10);
        assert_eq!(completion.outcome, CompletionOutcome::Succeeded);
        assert_eq!(completion.run_epoch, 2);
        assert!(completion.output_ref.is_some());
    }

    #[test]
    fn stale_completion_is_rejected_by_fence() {
        let mut completion =
            Completion::failed(&activation(), "q-1", FailureClass::ProviderCrash, 10);
        completion.run_epoch = 1;
        let guard = FencedWrite {
            activation_id: "a-1".into(),
            run_epoch: 2,
            attempt: 1,
            fencing_token: "f-2".into(),
        };
        assert!(matches!(
            completion.assert_fenced(&guard),
            Err(WarpError::EpochMismatch { .. })
        ));
    }

    #[test]
    fn fencing_token_is_part_of_completion_identity() {
        let completion = Completion::succeeded(
            &activation(),
            "q-1",
            &InvokeReceipt {
                activation_id: "a-1".into(),
                request_id: "req-1".into(),
                provider_revision: "mock-v1".into(),
                output_digest: "sha256:x".into(),
                output_sequence: 0,
            },
            10,
        );
        let guard = FencedWrite {
            activation_id: "a-1".into(),
            run_epoch: 2,
            attempt: 1,
            fencing_token: "other-fence".into(),
        };
        assert_eq!(
            completion.assert_fenced(&guard),
            Err(WarpError::FencingMismatch)
        );
    }

    #[test]
    fn tool_receipt_must_match_intent_and_outcome_fields() {
        let intent = ToolIntent {
            tool_run_id: "tool-1".into(),
            run_id: "r-1".into(),
            run_epoch: 2,
            idempotency_key: "key-1".into(),
            capability_grant_ref: "grant-1".into(),
            input_ref: "data:input".into(),
        };
        let mut receipt = ToolReceipt {
            tool_run_id: "tool-1".into(),
            idempotency_key: "key-1".into(),
            outcome: ToolOutcome::Succeeded,
            result_ref: Some("data:result".into()),
            failure_class: None,
            observed_at_ms: 1,
        };
        receipt.validate(&intent).unwrap();
        receipt.result_ref = None;
        assert_eq!(
            receipt.validate(&intent),
            Err(WarpError::BindingUnavailable)
        );
        receipt.result_ref = Some("data:result".into());
        receipt.tool_run_id = "other-tool".into();
        assert_eq!(
            receipt.validate(&intent),
            Err(WarpError::ActivationMismatch)
        );
    }
}
