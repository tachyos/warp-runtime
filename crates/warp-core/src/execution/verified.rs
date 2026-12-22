//! CT2 whole-result execution. The deployment was verified once by Infer.
//! Recheck only local observations and the current grant at stage boundaries.

use super::{
    AssignmentId, ExecutionGrant, InferenceExecution, LocalAssignment, PrefillReceipt,
    PublicationReceipt,
};
use crate::{
    ArtifactRef, MockInferenceProvider, NodeAgent, ProviderError, RuntimeProfile, WarpError,
};
use tachy_contract_ref::valid_identifier;
use tachy_infer_contracts::{
    BackendVariant,
    correctness::{VerifiedOutput, VerifiedPlan},
};

/// The host supplies two independent sources, never a client assertion.
/// The approved profile comes from the control-plane catalog. Its artifact
/// digests resolve the model ID and revision covered by the signed v1 plan.
/// The remaining fields are fresh local observations of the loaded instance.
/// The host must advance the environment epoch on replacement or reset.
#[derive(Clone, Copy)]
pub struct DeploymentFacts<'a> {
    pub approved_profile: &'a RuntimeProfile,
    pub node_id: &'a str,
    pub provider: &'a MockInferenceProvider,
    pub variant: &'a BackendVariant,
    pub layer_count: u32,
    pub model: &'a ArtifactRef,
    pub environment_epoch: u64,
    pub observed_at_ms: u64,
    pub expires_at_ms: u64,
}

impl DeploymentFacts<'_> {
    fn check(
        &self,
        node_id: &str,
        plan: &VerifiedPlan,
        grant: &ExecutionGrant<'_>,
        now_ms: u64,
    ) -> Result<(), WarpError> {
        plan.check_scope(grant.scope, grant.revocation_epoch, now_ms)
            .map_err(|_| WarpError::PermissionDenied)?;
        if now_ms < self.observed_at_ms || now_ms >= self.expires_at_ms {
            return Err(WarpError::RouteDecisionExpired);
        }
        let profile = grant.profile;
        let contract = plan.contract();
        let refs = plan.refs();
        // One StateBinding is all this host-side path can establish. Never
        // infer coverage of additional state contracts from a partial match.
        if !valid_identifier(node_id)
            || self.node_id != node_id
            || profile.artifact_closure.len() > 256
            || profile != self.approved_profile
            || profile.inference_plan_ref.as_ref() != Some(&refs.inference_plan_ref)
            || profile.backend_variant_ref.as_ref() != Some(&refs.backend_variant_ref)
            || profile.layout_fingerprint.as_ref() != Some(&contract.layout_fingerprint)
            || self.layer_count != grant.layer_count
            || self.model.id != plan.graph_artifact_id()
            || self.model.revision != contract.model_revision
            || !profile.artifact_closure.contains(self.model)
            || plan.state_contract_refs() != std::slice::from_ref(&grant.expected_state.id)
            || grant.expected_state.revision != contract.state_semantics_revision
        {
            return Err(WarpError::BindingUnavailable);
        }
        let capabilities = &self.provider.capabilities;
        // This mock implements only the CPU reference backend. A real engine
        // needs its own capability and execution evidence.
        if self.variant != plan.variant()
            || self.variant.backend != "reference"
            || self.variant.device_arch != "reference-cpu"
            || self.variant.runtime_abi != "warp-abi-v0"
            || self.variant.environment_epoch != grant.environment_epoch_ref
            || self.environment_epoch != profile.environment_epoch
            || self.environment_epoch != capabilities.environment_epoch
            || self.variant.provider_revision != profile.provider_revision
            || self.variant.provider_revision != capabilities.provider_revision
            || !valid_identifier(&profile.provider_id)
            || self.provider.provider_id != profile.provider_id
            || capabilities.provider_id != profile.provider_id
            || !capabilities
                .supported_layouts
                .contains(&contract.layout_fingerprint)
        {
            return Err(WarpError::BindingUnavailable);
        }
        self.provider
            .validate_required(&(&profile.required_capabilities).into())
    }
}

/// The inner scoped attempt is never exposed. Legacy publication by digest
/// cannot yield a receipt, even in a build with both entry points.
pub struct VerifiedExecution<'a> {
    inner: InferenceExecution,
    assignment: AssignmentId,
    plan: &'a VerifiedPlan,
    scope_digest: String,
    observed_at_ms: u64,
}

impl NodeAgent {
    pub fn start_verified_activation<'a>(
        &mut self,
        assignment: &LocalAssignment,
        grant: &ExecutionGrant<'_>,
        plan: &'a VerifiedPlan,
        facts: &DeploymentFacts<'_>,
        now_ms: u64,
    ) -> Result<VerifiedExecution<'a>, ProviderError> {
        let route = assignment.route();
        assignment.check(grant, now_ms)?;
        if assignment.node_id() != self.facts.node_id
            || assignment.model_revision() != plan.contract().model_revision
            || !matches!(plan.data_demand_refs(),[d] if d==assignment.demand_ref())
        {
            return Err(WarpError::BindingUnavailable.into());
        }
        facts.check(&self.facts.node_id, plan, grant, now_ms)?;
        if route.expires_at_ms > plan.expires_at_ms().min(facts.expires_at_ms) {
            return Err(WarpError::RouteDecisionExpired.into());
        }
        let scope_digest = route
            .authorization_scope_digest
            .as_ref()
            .ok_or(WarpError::PermissionDenied)?;
        // The scoped path verifies the scope, route, grant, fence and profile
        // before consuming the activation ID. No fallible work may follow.
        let inner = assignment.claim(|registered| {
            self.start_scoped_checked(route, grant, facts.provider, Some(registered), now_ms)
        })?;
        Ok(VerifiedExecution {
            inner,
            assignment: assignment.id().clone(),
            plan,
            scope_digest: scope_digest.clone(),
            observed_at_ms: facts.observed_at_ms,
        })
    }
}

impl VerifiedExecution<'_> {
    pub fn decode_started(&self) -> bool {
        self.inner.decode_started()
    }

    pub fn published(&self) -> bool {
        self.inner.published()
    }

    pub fn cancel(&mut self) {
        self.assignment.fence();
        self.inner.cancel();
    }

    fn refresh(
        &mut self,
        grant: &ExecutionGrant<'_>,
        facts: &DeploymentFacts<'_>,
        now_ms: u64,
    ) -> Result<(), WarpError> {
        if facts.observed_at_ms < self.observed_at_ms {
            return self.inner.reject(WarpError::RouteDecisionExpired);
        }
        if let Err(error) = facts.check(&self.inner.activation.node_id, self.plan, grant, now_ms) {
            return self.inner.reject(error);
        }
        self.observed_at_ms = facts.observed_at_ms;
        self.inner.expires_at_ms = self.inner.expires_at_ms.min(facts.expires_at_ms);
        Ok(())
    }

    pub fn accept_prefill(
        &mut self,
        grant: &ExecutionGrant<'_>,
        facts: &DeploymentFacts<'_>,
        receipt: &PrefillReceipt<'_>,
        now_ms: u64,
    ) -> Result<(), WarpError> {
        self.refresh(grant, facts, now_ms)?;
        self.assignment
            .advance(false, || self.inner.accept_prefill(grant, receipt, now_ms))
    }

    /// Only a successful target comparison from this deployment and this
    /// attempt can be settled. No result bytes or fencing token are exported.
    pub fn publish(
        &mut self,
        grant: &ExecutionGrant<'_>,
        facts: &DeploymentFacts<'_>,
        output: &VerifiedOutput,
        now_ms: u64,
    ) -> Result<PublicationReceipt, WarpError> {
        self.refresh(grant, facts, now_ms)?;
        if !output.belongs_to(self.plan)
            || output.execution_digest() != self.inner.execution_digest
            || output.verified_at_ms() < self.inner.last_event_ms
            || output.verified_at_ms() > now_ms
        {
            return self.inner.reject(WarpError::BindingUnavailable);
        }
        self.inner.validate_publication(
            grant,
            output.output_digest(),
            output.verification_digest(),
            now_ms,
        )?;
        self.assignment
            .advance(true, || self.inner.commit_publication())?;
        let id = &self.inner.activation.identity;
        Ok(PublicationReceipt {
            assignment: self.assignment.clone(),
            run_id: id.run_id.clone(),
            run_epoch: id.run_epoch,
            activation_id: id.activation_id.clone(),
            attempt: id.attempt,
            revocation_epoch: grant.revocation_epoch,
            scope_digest: self.scope_digest.clone(),
            execution_digest: self.inner.execution_digest.clone(),
            output_digest: output.output_digest().into(),
            verification_digest: output.verification_digest().into(),
            rule_revision: self.plan.contract().verifier_revision.clone(),
            accepted_output_units: output.accepted_output_units(),
            published_at_ms: now_ms,
        })
    }
}
