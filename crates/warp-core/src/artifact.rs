//! Local artifact, profile, and capsule verification.

use crate::{ActivationIdentity, ProviderCapabilities, RequiredCapabilities, WarpError};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRef {
    pub id: String,
    pub revision: String,
    pub digest: String,
    pub signature_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeKind {
    Inference,
    Agent,
    Tool,
    ModelInstance,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeProfile {
    pub profile_id: String,
    pub profile_revision: String,
    pub runtime_kind: RuntimeKind,
    pub provider_id: String,
    pub provider_revision: String,
    pub artifact_closure: Vec<ArtifactRef>,
    pub required_capabilities: RequiredCapabilitiesContract,
    pub layout_fingerprint: Option<String>,
    pub environment_epoch: u64,
    /// TachyInfer contract references are optional for tool-only profiles.
    /// Inference and model-instance profiles must provide both references
    /// before activation through `verify_inference_profile`.
    #[serde(default)]
    pub inference_plan_ref: Option<String>,
    #[serde(default)]
    pub backend_variant_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RequiredCapabilitiesContract {
    pub cancellable: bool,
    pub checkpointable: bool,
    pub continuable: bool,
    pub migratable: bool,
    pub forkable: bool,
    pub external_execution: bool,
    pub layout: Option<String>,
}

impl From<&RequiredCapabilitiesContract> for RequiredCapabilities {
    fn from(value: &RequiredCapabilitiesContract) -> Self {
        Self {
            cancellable: value.cancellable,
            checkpointable: value.checkpointable,
            continuable: value.continuable,
            migratable: value.migratable,
            forkable: value.forkable,
            external_execution: value.external_execution,
            layout: value.layout.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationError {
    MissingArtifact,
    DuplicateArtifact,
    EmptyDigest,
    EmptySignature,
    ProviderMismatch,
    EnvironmentMismatch,
    ProfileLayoutMismatch,
    MissingInferenceEvidence,
    InvalidInferenceReference,
    WrongRuntimeKind,
    Capability(WarpError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactVerifier {
    pub revoked_artifacts: HashSet<String>,
}

impl ArtifactVerifier {
    pub fn verify_profile(
        &self,
        profile: &RuntimeProfile,
        provider: &ProviderCapabilities,
    ) -> Result<(), VerificationError> {
        if profile.provider_id != provider.provider_id
            || profile.provider_revision != provider.provider_revision
        {
            return Err(VerificationError::ProviderMismatch);
        }
        if profile.environment_epoch != provider.environment_epoch {
            return Err(VerificationError::EnvironmentMismatch);
        }
        if profile.required_capabilities.layout.as_deref() != profile.layout_fingerprint.as_deref()
            && profile.required_capabilities.layout.is_some()
        {
            return Err(VerificationError::ProfileLayoutMismatch);
        }
        provider
            .validate(&RequiredCapabilities::from(&profile.required_capabilities))
            .map_err(VerificationError::Capability)?;
        if profile.artifact_closure.is_empty() {
            return Err(VerificationError::MissingArtifact);
        }
        let mut ids = HashSet::new();
        for artifact in &profile.artifact_closure {
            if artifact.digest.is_empty() {
                return Err(VerificationError::EmptyDigest);
            }
            if artifact.signature_ref.is_empty() {
                return Err(VerificationError::EmptySignature);
            }
            if !ids.insert(artifact.id.clone()) {
                return Err(VerificationError::DuplicateArtifact);
            }
            if self.revoked_artifacts.contains(&artifact.digest) {
                return Err(VerificationError::MissingArtifact);
            }
        }
        Ok(())
    }

    pub fn verify_inference_profile(
        &self,
        profile: &RuntimeProfile,
        provider: &ProviderCapabilities,
    ) -> Result<(), VerificationError> {
        self.verify_profile(profile, provider)?;
        if !matches!(
            profile.runtime_kind,
            RuntimeKind::Inference | RuntimeKind::ModelInstance
        ) {
            return Err(VerificationError::WrongRuntimeKind);
        }
        match (&profile.inference_plan_ref, &profile.backend_variant_ref) {
            (Some(plan), Some(variant))
                if is_canonical_contract_ref(plan, "tachy-infer", "infer-plan")
                    && is_canonical_contract_ref(variant, "tachy-infer", "backend-variant") =>
            {
                Ok(())
            }
            (Some(_), Some(_)) => Err(VerificationError::InvalidInferenceReference),
            _ => Err(VerificationError::MissingInferenceEvidence),
        }
    }
}

/// Validate the execution-time cross-repository reference form. Legacy opaque
/// strings must be converted by a separately audited control-plane adapter.
fn is_canonical_contract_ref(value: &str, expected_owner: &str, expected_kind: &str) -> bool {
    let Some((base, digest)) = value.split_once("#sha256=") else {
        return false;
    };
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return false;
    }
    let Some((owner_kind_id, version)) = base.rsplit_once('@') else {
        return false;
    };
    if version.is_empty()
        || version
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, ':' | '#' | '@'))
    {
        return false;
    }
    let mut parts = owner_kind_id.split(':');
    let Some(owner) = parts.next() else {
        return false;
    };
    let Some(kind) = parts.next() else {
        return false;
    };
    let Some(id) = parts.next() else { return false };
    if parts.next().is_some()
        || owner != expected_owner
        || kind != expected_kind
        || !stable_name(owner)
        || !stable_name(kind)
    {
        return false;
    }
    !id.is_empty()
        && id
            .chars()
            .all(|ch| !ch.is_whitespace() && !matches!(ch, ':' | '#' | '@'))
}

fn stable_name(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarpCapsule {
    pub capsule_id: String,
    pub run_id: String,
    pub run_epoch: u64,
    pub profile_id: String,
    pub profile_revision: String,
    pub state_refs: Vec<String>,
    pub continuation_ref: String,
    pub event_offset: u64,
    pub tenant_id: String,
    pub layout_fingerprints: Vec<String>,
    pub expires_at_ms: u64,
    pub signature_ref: String,
}

impl WarpCapsule {
    pub fn validate_for(
        &self,
        identity: &ActivationIdentity,
        tenant_id: &str,
        profile_id: &str,
        profile_revision: &str,
        now_ms: u64,
    ) -> Result<(), VerificationError> {
        if self.run_id != identity.run_id || self.run_epoch != identity.run_epoch {
            return Err(VerificationError::EnvironmentMismatch);
        }
        if self.tenant_id != tenant_id
            || self.profile_id != profile_id
            || self.profile_revision != profile_revision
            || self.signature_ref.is_empty()
            || self.continuation_ref.is_empty()
            || now_ms >= self.expires_at_ms
        {
            return Err(VerificationError::MissingArtifact);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ActivationState, ProviderCapabilities};

    fn provider() -> ProviderCapabilities {
        ProviderCapabilities {
            provider_id: "infer".into(),
            provider_revision: "r1".into(),
            cancellable: true,
            checkpointable: true,
            continuable: true,
            migratable: true,
            forkable: true,
            external_execution: false,
            supported_layouts: vec!["paged-kv-v1".into()],
            environment_epoch: 1,
        }
    }

    fn profile() -> RuntimeProfile {
        RuntimeProfile {
            profile_id: "profile-1".into(),
            profile_revision: "p1".into(),
            runtime_kind: RuntimeKind::Tool,
            provider_id: "infer".into(),
            provider_revision: "r1".into(),
            artifact_closure: vec![ArtifactRef {
                id: "model".into(),
                revision: "r1".into(),
                digest: "sha256:model".into(),
                signature_ref: "sig:model".into(),
            }],
            required_capabilities: RequiredCapabilitiesContract {
                layout: Some("paged-kv-v1".into()),
                ..Default::default()
            },
            layout_fingerprint: Some("paged-kv-v1".into()),
            environment_epoch: 1,
            inference_plan_ref: None,
            backend_variant_ref: None,
        }
    }

    #[test]
    fn profile_verifier_checks_provider_capability_and_revoke() {
        let verifier = ArtifactVerifier {
            revoked_artifacts: HashSet::new(),
        };
        verifier.verify_profile(&profile(), &provider()).unwrap();
        let mut revoked = HashSet::new();
        revoked.insert("sha256:model".into());
        assert_eq!(
            ArtifactVerifier {
                revoked_artifacts: revoked
            }
            .verify_profile(&profile(), &provider()),
            Err(VerificationError::MissingArtifact)
        );
    }

    #[test]
    fn runtime_profile_serializes_with_contract_field_names() {
        let value = serde_json::to_value(profile()).unwrap();
        assert_eq!(value["runtime_kind"], "tool");
        assert_eq!(value["artifact_closure"][0]["id"], "model");
        assert!(value["required_capabilities"].is_object());
        assert_eq!(value["environment_epoch"], 1);
    }

    #[test]
    fn inference_profile_requires_signed_tachy_infer_references() {
        let verifier = ArtifactVerifier {
            revoked_artifacts: HashSet::new(),
        };
        assert_eq!(
            verifier.verify_inference_profile(&profile(), &provider()),
            Err(VerificationError::WrongRuntimeKind)
        );
        let mut inference = profile();
        inference.runtime_kind = RuntimeKind::Inference;
        assert_eq!(
            verifier.verify_inference_profile(&inference, &provider()),
            Err(VerificationError::MissingInferenceEvidence)
        );
        inference.inference_plan_ref = Some("tachy-infer:infer-plan:plan-001@v1#sha256=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into());
        inference.backend_variant_ref = Some("tachy-infer:backend-variant:variant-001@v1#sha256=abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789".into());
        verifier
            .verify_inference_profile(&inference, &provider())
            .unwrap();
        inference.inference_plan_ref = Some("infer-plan:sha256:plan".into());
        assert_eq!(
            verifier.verify_inference_profile(&inference, &provider()),
            Err(VerificationError::InvalidInferenceReference)
        );
    }

    #[test]
    fn capsule_rejects_tenant_profile_epoch_and_expiry_mismatch() {
        let identity = ActivationIdentity {
            activation_id: "a".into(),
            run_id: "run".into(),
            run_epoch: 2,
            attempt: 1,
            fencing_token: "f".into(),
        };
        let capsule = WarpCapsule {
            capsule_id: "cap".into(),
            run_id: "run".into(),
            run_epoch: 2,
            profile_id: "profile".into(),
            profile_revision: "p1".into(),
            state_refs: vec!["state:1".into()],
            continuation_ref: "cont:1".into(),
            event_offset: 3,
            tenant_id: "tenant-a".into(),
            layout_fingerprints: vec!["layout".into()],
            expires_at_ms: 100,
            signature_ref: "sig:cap".into(),
        };
        capsule
            .validate_for(&identity, "tenant-a", "profile", "p1", 10)
            .unwrap();
        assert!(
            capsule
                .validate_for(&identity, "tenant-b", "profile", "p1", 10)
                .is_err()
        );
        assert!(
            capsule
                .validate_for(&identity, "tenant-a", "profile", "p1", 100)
                .is_err()
        );
        let mut old = identity;
        old.run_epoch = 1;
        assert!(
            capsule
                .validate_for(&old, "tenant-a", "profile", "p1", 10)
                .is_err()
        );
        let _ = ActivationState::Active;
    }

    #[test]
    fn profile_rejects_internal_layout_drift() {
        let verifier = ArtifactVerifier {
            revoked_artifacts: HashSet::new(),
        };
        let mut mismatched = profile();
        mismatched.layout_fingerprint = Some("contiguous-kv-v1".into());
        assert_eq!(
            verifier.verify_profile(&mismatched, &provider()),
            Err(VerificationError::ProfileLayoutMismatch)
        );
    }
}
