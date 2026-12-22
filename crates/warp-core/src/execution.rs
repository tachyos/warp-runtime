//! CT2 in-memory inference boundary. The host supplies a fresh independently
//! authenticated control snapshot at each boundary. Only the local ordered
//! state machine can authorize Decode or a single, whole-result publication.
//! The mock does not submit GPU work or write output to any external sink.

use crate::{
    ActivationIdentity, ActivationState, ArtifactVerifier, CompletionOutcome,
    MockInferenceProvider, NodeAgent, ProviderError, RoutedActivationRequest, RuntimeActivation,
    RuntimeKind, RuntimeProfile, StateBinding, StateRef, WarpError,
};
use tachy_contract_ref::{ScopeRef, canonical_digest, is_sha256, valid_identifier};

mod assignment;
pub use assignment::{AssignedPrefix, AssignmentId, LocalAssignment, RunPublication};
#[cfg(feature = "verified-inference")]
mod verified;
#[cfg(feature = "verified-inference")]
pub use verified::{DeploymentFacts, VerifiedExecution};

/// A single, target-verified whole-result publication. Consumers can inspect
/// the receipt without linking a model registry. Only the verified execution
/// path issues it, never the legacy digest-only mock or a wire decoder.
#[derive(Debug)]
pub struct PublicationReceipt {
    assignment: AssignmentId,
    run_id: String,
    run_epoch: u64,
    activation_id: String,
    attempt: u32,
    revocation_epoch: u64,
    scope_digest: String,
    execution_digest: String,
    output_digest: String,
    verification_digest: String,
    rule_revision: String,
    accepted_output_units: u64,
    published_at_ms: u64,
}

impl PublicationReceipt {
    pub fn run_id(&self) -> &str {
        &self.run_id
    }
    pub fn run_epoch(&self) -> u64 {
        self.run_epoch
    }
    pub fn activation_id(&self) -> &str {
        &self.activation_id
    }
    pub fn attempt(&self) -> u32 {
        self.attempt
    }
    pub fn revocation_epoch(&self) -> u64 {
        self.revocation_epoch
    }
    pub fn scope_digest(&self) -> &str {
        &self.scope_digest
    }
    pub fn execution_digest(&self) -> &str {
        &self.execution_digest
    }
    pub fn output_digest(&self) -> &str {
        &self.output_digest
    }
    pub fn verification_digest(&self) -> &str {
        &self.verification_digest
    }
    pub fn rule_revision(&self) -> &str {
        &self.rule_revision
    }
    pub fn accepted_output_units(&self) -> u64 {
        self.accepted_output_units
    }
    pub fn published_at_ms(&self) -> u64 {
        self.published_at_ms
    }
}

/// Trusted, immutable local projection. Never deserialize this from a request.
/// The caller resolves the approved profile and lease, current revocation
/// cursor and effective expiration from the control and Data Layer authorities.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ExecutionGrant<'a> {
    pub scope: ScopeRef<'a>,
    pub identity: &'a ActivationIdentity,
    pub scope_id: &'a str,
    pub decision_id: &'a str,
    pub namespace_digest: &'a str,
    pub environment_epoch_ref: &'a str,
    pub lease_epoch: u64,
    pub fencing_token_digest: &'a str,
    pub profile: &'a RuntimeProfile,
    pub verifier: &'a ArtifactVerifier,
    pub not_before_ms: u64,
    pub expires_at_ms: u64,
    pub revocation_epoch: u64,
    pub expected_state: &'a StateRef,
    pub token_count: u32,
    pub layer_count: u32,
    /// None designates an in-place local producer. A cross-pool result must
    /// match the verified CT1 transfer binding, byte range and generation.
    pub transfer_digest: Option<&'a str>,
}

impl ExecutionGrant<'_> {
    /// Versioned identity for an independent Infer result verifier. The host
    /// supplies a fresh local revocation view every time this is evaluated.
    /// This is an execution identity, never a reusable prefix/cache key.
    pub fn execution_digest(&self) -> Result<String, WarpError> {
        let invalid = WarpError::BindingUnavailable;
        let p = self.profile;
        let (Some(plan), Some(variant), Some(layout)) = (
            &p.inference_plan_ref,
            &p.backend_variant_ref,
            &p.layout_fingerprint,
        ) else {
            return Err(invalid);
        };
        if self.scope.tenant_id != self.identity.tenant_id
            || !is_sha256(self.namespace_digest)
            || self.not_before_ms >= self.expires_at_ms
            || self.fencing_token_digest != crate::fencing_digest(&self.identity.fencing_token)?
            || self.transfer_digest.is_some_and(|d| !is_sha256(d))
            || self.expected_state.layout_fingerprint.as_ref() != Some(layout)
            || self.expected_state.tenant_id != self.scope.tenant_id
            || p.artifact_closure.is_empty()
            || p.artifact_closure.len() > 256
        {
            return Err(invalid);
        }
        // Preserve the immutable profile semantics through handoff and
        // publication even if a refreshed registry reuses a revision.
        let kind = match p.runtime_kind {
            RuntimeKind::Inference => 1,
            RuntimeKind::ModelInstance => 2,
            RuntimeKind::Agent | RuntimeKind::Tool => return Err(invalid),
        };
        let required = &p.required_capabilities;
        if required.layout.as_ref().is_some_and(|v| v != layout) {
            return Err(invalid);
        }
        let requirements = [
            kind,
            u8::from(required.cancellable),
            u8::from(required.checkpointable),
            u8::from(required.continuable),
            u8::from(required.migratable),
            u8::from(required.forkable),
            u8::from(required.external_execution),
            u8::from(required.layout.is_some()),
        ];
        let mut artifacts = Vec::with_capacity(p.artifact_closure.len());
        for artifact in &p.artifact_closure {
            let digest = artifact
                .digest
                .strip_prefix("sha256:")
                .unwrap_or(&artifact.digest);
            if !is_sha256(digest)
                || ![&artifact.id, &artifact.revision, &artifact.signature_ref]
                    .iter()
                    .all(|v| valid_identifier(v))
                || self.verifier.revoked_artifacts.contains(digest)
                || self
                    .verifier
                    .revoked_artifacts
                    .contains(&format!("sha256:{digest}"))
            {
                return Err(WarpError::PermissionDenied);
            }
            artifacts.push(
                canonical_digest(
                    "warp/artifact/v1",
                    &[
                        artifact.id.as_bytes(),
                        artifact.revision.as_bytes(),
                        digest.as_bytes(),
                        artifact.signature_ref.as_bytes(),
                    ],
                )
                .map_err(|_| WarpError::BindingUnavailable)?,
            );
        }
        let closure = canonical_digest(
            "warp/closure/v1",
            &artifacts.iter().map(String::as_bytes).collect::<Vec<_>>(),
        )
        .map_err(|_| WarpError::BindingUnavailable)?;
        let scope = self
            .scope
            .digest()
            .map_err(|_| WarpError::PermissionDenied)?;
        canonical_digest(
            "warp/execution/v1",
            &[
                scope.as_bytes(),
                self.namespace_digest.as_bytes(),
                self.scope_id.as_bytes(),
                self.decision_id.as_bytes(),
                self.identity.run_id.as_bytes(),
                &self.identity.run_epoch.to_be_bytes(),
                self.identity.activation_id.as_bytes(),
                &self.identity.attempt.to_be_bytes(),
                self.fencing_token_digest.as_bytes(),
                &self.lease_epoch.to_be_bytes(),
                &self.revocation_epoch.to_be_bytes(),
                plan.as_bytes(),
                variant.as_bytes(),
                p.profile_id.as_bytes(),
                p.profile_revision.as_bytes(),
                &requirements,
                closure.as_bytes(),
                p.provider_id.as_bytes(),
                p.provider_revision.as_bytes(),
                layout.as_bytes(),
                self.environment_epoch_ref.as_bytes(),
                &p.environment_epoch.to_be_bytes(),
                self.expected_state.id.as_bytes(),
                self.expected_state.revision.as_bytes(),
                &self.token_count.to_be_bytes(),
                &self.layer_count.to_be_bytes(),
                self.transfer_digest.unwrap_or("local").as_bytes(),
                &self.not_before_ms.to_be_bytes(),
                &self.expires_at_ms.to_be_bytes(),
            ],
        )
        .map_err(|_| WarpError::BindingUnavailable)
    }
}

pub struct PrefillReceipt<'a> {
    pub identity: &'a ActivationIdentity,
    pub namespace_digest: &'a str,
    pub inference_plan_ref: &'a str,
    pub backend_variant_ref: &'a str,
    pub binding: &'a StateBinding,
    pub outcome: CompletionOutcome,
    pub token_count: u32,
    pub layers: &'a [u32],
    pub consumer_visible: bool,
    pub transfer_digest: Option<&'a str>,
    pub observed_at_ms: u64,
    pub expires_at_ms: u64,
}

/// An attempt is linear: a rejection, cancellation or publication consumes
/// its right to progress. No unguarded RuntimeActivation is handed out.
pub struct InferenceExecution {
    execution_digest: String,
    activation: RuntimeActivation,
    last_event_ms: u64,
    expires_at_ms: u64,
    decode_started: bool,
    published: bool,
}

impl NodeAgent {
    pub fn start_scoped_activation(
        &mut self,
        identity: &ActivationIdentity,
        route: &RoutedActivationRequest,
        grant: &ExecutionGrant<'_>,
        provider: &MockInferenceProvider,
        now_ms: u64,
    ) -> Result<InferenceExecution, ProviderError> {
        if identity != grant.identity {
            return Err(WarpError::PermissionDenied.into());
        }
        self.start_scoped_checked(route, grant, provider, None, now_ms)
    }

    fn start_scoped_checked(
        &mut self,
        route: &RoutedActivationRequest,
        grant: &ExecutionGrant<'_>,
        provider: &MockInferenceProvider,
        registered: Option<&str>,
        now_ms: u64,
    ) -> Result<InferenceExecution, ProviderError> {
        let identity = grant.identity;
        let scope = grant
            .scope
            .digest()
            .map_err(|_| WarpError::PermissionDenied)?;
        let profile = grant.profile;
        if route.authorization_scope_digest.as_deref() != Some(&scope)
            || route.tenant_id != grant.scope.tenant_id
            || route.policy_revision != grant.scope.policy_revision
            || route.scope_id != grant.scope_id
            || route.decision_id != grant.decision_id
            || !is_sha256(grant.namespace_digest)
            || route.namespace_digest != grant.namespace_digest
            || route.environment_epoch_ref != grant.environment_epoch_ref
            || route.lease_epoch != grant.lease_epoch
            || route.fencing_token_digest != grant.fencing_token_digest
            || now_ms < grant.not_before_ms
            || now_ms >= grant.expires_at_ms
            || route.expires_at_ms > grant.expires_at_ms
        {
            return Err(WarpError::PermissionDenied.into());
        }
        route.validate_at(
            identity,
            &provider.provider_id,
            self.facts.environment_epoch,
            &provider.capabilities,
            now_ms,
        )?;
        if ![
            grant.scope_id,
            grant.decision_id,
            grant.environment_epoch_ref,
            &identity.activation_id,
            &identity.run_id,
            &profile.profile_id,
            &profile.profile_revision,
            &grant.expected_state.id,
            &grant.expected_state.revision,
        ]
        .iter()
        .all(|v| valid_identifier(v))
            || profile.inference_plan_ref != route.inference_plan_ref
            || profile.backend_variant_ref != route.backend_variant_ref
            || profile.layout_fingerprint.as_ref() != Some(&route.layout_fingerprint)
            || grant.expected_state.layout_fingerprint != profile.layout_fingerprint
            || grant.expected_state.tenant_id != grant.scope.tenant_id
            || grant.token_count == 0
            || grant.layer_count == 0
            || grant
                .transfer_digest
                .is_some_and(|digest| !is_sha256(digest))
        {
            return Err(WarpError::BindingUnavailable.into());
        }
        // The approved profile is supplied by the trusted registry, not by
        // the client. Recheck closure structure and node compatibility here.
        let execution_digest = grant.execution_digest()?;
        if registered.is_some_and(|expected| expected != execution_digest) {
            return Err(WarpError::BindingUnavailable.into());
        }
        grant
            .verifier
            .verify_inference_profile(profile, &provider.capabilities)
            .map_err(|_| WarpError::BindingUnavailable)?;
        let activation = self.claim_activation(
            identity.clone(),
            profile.provider_id.clone(),
            &(&profile.required_capabilities).into(),
            provider,
        )?;
        Ok(InferenceExecution {
            execution_digest,
            activation,
            last_event_ms: now_ms,
            expires_at_ms: route.expires_at_ms,
            decode_started: false,
            published: false,
        })
    }
}

impl InferenceExecution {
    pub fn decode_started(&self) -> bool {
        self.decode_started
    }
    pub fn published(&self) -> bool {
        self.published
    }

    fn check_current(&self, grant: &ExecutionGrant<'_>, now_ms: u64) -> Result<(), WarpError> {
        if self.activation.state != ActivationState::Active
            || grant.execution_digest()? != self.execution_digest
        {
            return Err(WarpError::PermissionDenied);
        }
        if now_ms < self.last_event_ms || now_ms >= self.expires_at_ms {
            return Err(WarpError::RouteDecisionExpired);
        }
        Ok(())
    }

    pub fn cancel(&mut self) {
        if self.activation.state == ActivationState::Active {
            self.activation.state = ActivationState::Canceling;
        }
    }

    fn reject<T>(&mut self, error: WarpError) -> Result<T, WarpError> {
        if self.activation.state == ActivationState::Active {
            self.activation.state = ActivationState::Failed;
        }
        Err(error)
    }

    pub fn accept_prefill(
        &mut self,
        grant: &ExecutionGrant<'_>,
        receipt: &PrefillReceipt<'_>,
        now_ms: u64,
    ) -> Result<(), WarpError> {
        if let Err(error) = self.check_current(grant, now_ms) {
            return self.reject(error);
        }
        if self.decode_started
            || receipt.outcome != CompletionOutcome::Succeeded
            || receipt.identity != grant.identity
            || receipt.namespace_digest != grant.namespace_digest
            || Some(receipt.inference_plan_ref) != grant.profile.inference_plan_ref.as_deref()
            || Some(receipt.backend_variant_ref) != grant.profile.backend_variant_ref.as_deref()
            || receipt.observed_at_ms < self.last_event_ms
            || receipt.observed_at_ms > now_ms
            || now_ms >= receipt.expires_at_ms
            || !receipt.consumer_visible
            || receipt.binding.state != *grant.expected_state
            || receipt.transfer_digest != grant.transfer_digest
            || receipt.token_count != grant.token_count
            || receipt.layers.len() != grant.layer_count as usize
            || !receipt.layers.iter().copied().eq(0..grant.layer_count)
        {
            return self.reject(WarpError::BindingUnavailable);
        }
        if let Err(error) = receipt.binding.validate_for(
            grant.scope.tenant_id,
            grant.profile.layout_fingerprint.as_deref(),
            self.activation.identity.run_epoch,
        ) {
            return self.reject(error);
        }
        self.expires_at_ms = self.expires_at_ms.min(receipt.expires_at_ms);
        self.last_event_ms = now_ms;
        self.decode_started = true;
        Ok(())
    }

    /// The trusted Infer channel must independently supply a target-verified
    /// infer/result/v1 commitment to this exact execution and output. Never
    /// accept this value from a draft or network request. The hash is not
    /// proof of issuer identity. Only whole-result publication is supported.
    pub fn publish(
        &mut self,
        grant: &ExecutionGrant<'_>,
        output_digest: &str,
        verified_digest: &str,
        now_ms: u64,
    ) -> Result<(), WarpError> {
        self.validate_publication(grant, output_digest, verified_digest, now_ms)?;
        self.commit_publication()
    }

    fn validate_publication(
        &mut self,
        grant: &ExecutionGrant<'_>,
        output_digest: &str,
        verified_digest: &str,
        now_ms: u64,
    ) -> Result<(), WarpError> {
        if let Err(error) = self.check_current(grant, now_ms) {
            return self.reject(error);
        }
        if !self.decode_started
            || !is_sha256(output_digest)
            || !is_sha256(verified_digest)
            || canonical_digest(
                "infer/result/v1",
                &[self.execution_digest.as_bytes(), output_digest.as_bytes()],
            )
            .as_deref()
                != Ok(verified_digest)
        {
            return self.reject(WarpError::BindingUnavailable);
        }
        Ok(())
    }

    fn commit_publication(&mut self) -> Result<(), WarpError> {
        self.activation.transition(ActivationState::Completing)?;
        self.published = true;
        Ok(())
    }
}
