//! Independent CT-T05/06 traces, using the public Warp API only.
use tachy_contract_ref::{ScopeRef, canonical_digest};
use warp_core::execution::{ExecutionGrant, InferenceExecution, PrefillReceipt};
use warp_core::*;

const OUTPUT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn scope() -> ScopeRef<'static> {
    ScopeRef {
        tenant_id: "a",
        project_id: "one",
        isolation_domain: "private",
        policy_revision: "p1",
    }
}

struct Fixture {
    identity: ActivationIdentity,
    profile: RuntimeProfile,
    binding: StateBinding,
    fence: String,
    provider: MockInferenceProvider,
    verifier: ArtifactVerifier,
}

fn verified(grant: &ExecutionGrant<'_>) -> String {
    canonical_digest(
        "infer/result/v1",
        &[
            grant.execution_digest().unwrap().as_bytes(),
            OUTPUT.as_bytes(),
        ],
    )
    .unwrap()
}

fn node() -> NodeAgent {
    let mut node = NodeAgent::new("node", 9);
    node.register_provider("infer");
    node
}

impl Fixture {
    fn new() -> Self {
        Self {
            identity: ActivationIdentity {
                activation_id: "a-1".into(),
                run_id: "r-1".into(),
                tenant_id: "a".into(),
                run_epoch: 7,
                attempt: 2,
                fencing_token: "local-fence".into(),
            },
            profile: RuntimeProfile {
                profile_id: "profile".into(),
                profile_revision: "r1".into(),
                runtime_kind: RuntimeKind::Inference,
                provider_id: "infer".into(),
                provider_revision: "mock-v1".into(),
                artifact_closure: vec![ArtifactRef {
                    id: "model".into(),
                    revision: "m1".into(),
                    digest: OTHER.into(),
                    signature_ref: "ref:sig".into(),
                }],
                required_capabilities: RequiredCapabilitiesContract {
                    layout: Some("paged-kv-v1".into()),
                    ..Default::default()
                },
                layout_fingerprint: Some("paged-kv-v1".into()),
                environment_epoch: 9,
                inference_plan_ref: Some(format!("tachy-infer:infer-plan:p@v1#sha256={OUTPUT}")),
                backend_variant_ref: Some(format!(
                    "tachy-infer:backend-variant:b@v1#sha256={OTHER}"
                )),
            },
            binding: StateBinding {
                state: StateRef {
                    id: "state".into(),
                    revision: "s1".into(),
                    tenant_id: "a".into(),
                    layout_fingerprint: Some("paged-kv-v1".into()),
                },
                result: BindingResult::Complete,
                bound_epoch: 7,
            },
            fence: canonical_digest("warp/fencing/v1", &[b"local-fence"]).unwrap(),
            verifier: ArtifactVerifier {
                revoked_artifacts: Default::default(),
            },
            provider: MockInferenceProvider::new("infer", 9),
        }
    }

    fn route(&self) -> RoutedActivationRequest {
        RoutedActivationRequest {
            authorization_scope_digest: Some(scope().digest().unwrap()),
            inference_plan_ref: self.profile.inference_plan_ref.clone(),
            backend_variant_ref: self.profile.backend_variant_ref.clone(),
            decision_id: "route".into(),
            scope_id: "scope".into(),
            namespace_digest: OUTPUT.into(),
            policy_revision: "p1".into(),
            selected_endpoint: "infer".into(),
            run_id: "r-1".into(),
            tenant_id: "a".into(),
            run_epoch: 7,
            environment_epoch_ref: "env:9".into(),
            environment_epoch: 9,
            lease_epoch: 4,
            fencing_token_digest: self.fence.clone(),
            activation_fencing_digest: self.fence.clone(),
            provider_revision: "mock-v1".into(),
            layout_fingerprint: "paged-kv-v1".into(),
            expires_at_ms: 65,
        }
    }

    fn grant(&self) -> ExecutionGrant<'_> {
        ExecutionGrant {
            scope: scope(),
            identity: &self.identity,
            scope_id: "scope",
            decision_id: "route",
            namespace_digest: OUTPUT,
            environment_epoch_ref: "env:9",
            lease_epoch: 4,
            fencing_token_digest: &self.fence,
            profile: &self.profile,
            verifier: &self.verifier,
            not_before_ms: 10,
            expires_at_ms: 70,
            revocation_epoch: 3,
            expected_state: &self.binding.state,
            token_count: 45,
            layer_count: 3,
            transfer_digest: Some(OTHER),
        }
    }

    fn receipt(&self) -> PrefillReceipt<'_> {
        PrefillReceipt {
            identity: &self.identity,
            namespace_digest: OUTPUT,
            inference_plan_ref: self.profile.inference_plan_ref.as_deref().unwrap(),
            backend_variant_ref: self.profile.backend_variant_ref.as_deref().unwrap(),
            binding: &self.binding,
            outcome: CompletionOutcome::Succeeded,
            token_count: 45,
            layers: &[0, 1, 2],
            transfer_digest: Some(OTHER),
            consumer_visible: true,
            observed_at_ms: 13,
            expires_at_ms: 60,
        }
    }

    fn start(&self) -> InferenceExecution {
        node()
            .start_scoped_activation(
                &self.identity,
                &self.route(),
                &self.grant(),
                &self.provider,
                12,
            )
            .unwrap()
    }
}

#[test]
fn cloned_agents_share_claims_but_not_newly_started_activations() {
    let f = Fixture::new();
    let scoped = |n: &mut NodeAgent| {
        n.start_scoped_activation(&f.identity, &f.route(), &f.grant(), &f.provider, 12)
            .map(drop)
    };
    let legacy = |n: &mut NodeAgent| {
        n.start_activation(
            f.identity.clone(),
            "infer",
            &RequiredCapabilities::default(),
            &f.provider,
        )
    };

    // Copies made before the first dispatch must still see the claim.
    let mut owner = node();
    let mut copy = owner.clone();
    scoped(&mut owner).unwrap();
    assert_eq!(legacy(&mut copy), Err(ProviderError::AlreadyStarted));
    assert_eq!(scoped(&mut copy), Err(ProviderError::AlreadyStarted));
    assert!(copy.activation("a-1").is_none());

    // A separate NodeAgent has a separate registry. A failed capability
    // check cannot reserve an ID or poison its owner's next valid start.
    let mut independent = node();
    let mut copy = independent.clone();
    assert!(
        independent
            .start_activation(
                f.identity.clone(),
                "infer",
                &RequiredCapabilities {
                    external_execution: true,
                    ..Default::default()
                },
                &f.provider,
            )
            .is_err()
    );
    legacy(&mut independent).unwrap();
    assert_eq!(scoped(&mut copy), Err(ProviderError::AlreadyStarted));
    assert!(copy.activation("a-1").is_none());
    assert!(independent.activation("a-1").is_some());
}

#[test]
fn activation_checks_independent_scope_snapshot_before_side_effects() {
    let fixture = Fixture::new();
    let grant = fixture.grant();
    for change in [
        |r: &mut RoutedActivationRequest| r.authorization_scope_digest = None,
        |r: &mut RoutedActivationRequest| r.authorization_scope_digest = Some(OTHER.into()),
        |r: &mut RoutedActivationRequest| r.scope_id = "different".into(),
        |r: &mut RoutedActivationRequest| r.namespace_digest = OTHER.into(),
        |r: &mut RoutedActivationRequest| r.policy_revision = "p2".into(),
        |r: &mut RoutedActivationRequest| r.decision_id = "different".into(),
        |r: &mut RoutedActivationRequest| r.environment_epoch_ref = "different".into(),
        |r: &mut RoutedActivationRequest| r.environment_epoch += 1,
        |r: &mut RoutedActivationRequest| r.run_epoch += 1,
        |r: &mut RoutedActivationRequest| r.selected_endpoint = "other".into(),
        |r: &mut RoutedActivationRequest| r.lease_epoch += 1,
        |r: &mut RoutedActivationRequest| r.activation_fencing_digest = OTHER.into(),
        |r: &mut RoutedActivationRequest| r.fencing_token_digest = OTHER.into(),
        |r: &mut RoutedActivationRequest| r.inference_plan_ref = None,
        |r: &mut RoutedActivationRequest| {
            r.backend_variant_ref = Some(format!("tachy-infer:backend-variant:x@v1#sha256={OTHER}"))
        },
        |r: &mut RoutedActivationRequest| r.expires_at_ms = 71,
        |r: &mut RoutedActivationRequest| r.expires_at_ms = 12,
    ] {
        let mut node = node();
        let mut route = fixture.route();
        change(&mut route);
        assert!(
            node.start_scoped_activation(&fixture.identity, &route, &grant, &fixture.provider, 12)
                .is_err()
        );
        assert!(node.activation("a-1").is_none());
        // The corrected attempt must still be available, exactly once.
        assert!(
            node.start_scoped_activation(
                &fixture.identity,
                &fixture.route(),
                &grant,
                &fixture.provider,
                12
            )
            .is_ok()
        );
        assert!(matches!(
            node.start_scoped_activation(
                &fixture.identity,
                &fixture.route(),
                &grant,
                &fixture.provider,
                12
            ),
            Err(ProviderError::AlreadyStarted)
        ));
        assert!(node.activation("a-1").is_none());
        assert!(
            node.start_activation(
                fixture.identity.clone(),
                "infer",
                &RequiredCapabilities::default(),
                &fixture.provider
            )
            .is_err()
        );
    }
    let wrong_scope = ScopeRef {
        project_id: "other",
        ..scope()
    };
    let changed = ExecutionGrant {
        scope: wrong_scope,
        ..grant
    };
    assert!(
        node()
            .start_scoped_activation(
                &fixture.identity,
                &fixture.route(),
                &changed,
                &fixture.provider,
                12
            )
            .is_err()
    );
    assert!(
        node()
            .start_scoped_activation(
                &fixture.identity,
                &fixture.route(),
                &grant,
                &fixture.provider,
                9
            )
            .is_err()
    );
    assert!(
        node()
            .start_routed_activation(
                fixture.identity.clone(),
                &fixture.route(),
                &RequiredCapabilities::default(),
                &fixture.provider,
                12
            )
            .is_err()
    );
}

#[test]
fn unknown_plan_or_missing_pair_cannot_be_enabled_by_matching_every_copy() {
    for change in [
        |p: &mut RuntimeProfile| {
            p.inference_plan_ref = Some(format!("tachy-infer:infer-plan:p@v99#sha256={OUTPUT}"))
        },
        |p: &mut RuntimeProfile| {
            p.inference_plan_ref = None;
            p.backend_variant_ref = None;
        },
        |p: &mut RuntimeProfile| p.runtime_kind = RuntimeKind::Tool,
        |p: &mut RuntimeProfile| p.artifact_closure.clear(),
        |p: &mut RuntimeProfile| p.artifact_closure[0].signature_ref.clear(),
    ] {
        let mut fixture = Fixture::new();
        change(&mut fixture.profile);
        assert!(
            node()
                .start_scoped_activation(
                    &fixture.identity,
                    &fixture.route(),
                    &fixture.grant(),
                    &fixture.provider,
                    12
                )
                .is_err()
        );
    }
}

#[test]
fn bad_prefill_and_late_success_never_open_decode_or_publication() {
    let fixture = Fixture::new();
    let grant = fixture.grant();
    let mut old_id = fixture.identity.clone();
    old_id.attempt -= 1;
    let mut old_state = fixture.binding.clone();
    old_state.state.revision = "s0".into();
    let mut stale = fixture.binding.clone();
    stale.bound_epoch -= 1;
    let mut partial = fixture.binding.clone();
    partial.result = BindingResult::Partial;
    let mut invalid = fixture.binding.clone();
    invalid.result = BindingResult::ChecksumFailure;
    for bad in [
        PrefillReceipt {
            outcome: CompletionOutcome::Failed,
            ..fixture.receipt()
        },
        PrefillReceipt {
            outcome: CompletionOutcome::Canceled,
            ..fixture.receipt()
        },
        PrefillReceipt {
            outcome: CompletionOutcome::Uncertain,
            ..fixture.receipt()
        },
        PrefillReceipt {
            namespace_digest: OTHER,
            ..fixture.receipt()
        },
        PrefillReceipt {
            identity: &old_id,
            ..fixture.receipt()
        },
        PrefillReceipt {
            binding: &old_state,
            ..fixture.receipt()
        },
        PrefillReceipt {
            binding: &stale,
            ..fixture.receipt()
        },
        PrefillReceipt {
            binding: &partial,
            ..fixture.receipt()
        },
        PrefillReceipt {
            binding: &invalid,
            ..fixture.receipt()
        },
        PrefillReceipt {
            inference_plan_ref: "other",
            ..fixture.receipt()
        },
        PrefillReceipt {
            backend_variant_ref: "other",
            ..fixture.receipt()
        },
        PrefillReceipt {
            consumer_visible: false,
            ..fixture.receipt()
        },
        PrefillReceipt {
            token_count: 44,
            ..fixture.receipt()
        },
        PrefillReceipt {
            layers: &[0, 2],
            ..fixture.receipt()
        },
        PrefillReceipt {
            layers: &[0, 2, 1],
            ..fixture.receipt()
        },
        PrefillReceipt {
            layers: &[0, 1, 1],
            ..fixture.receipt()
        },
        PrefillReceipt {
            transfer_digest: None,
            ..fixture.receipt()
        },
        PrefillReceipt {
            transfer_digest: Some(OUTPUT),
            ..fixture.receipt()
        },
        PrefillReceipt {
            observed_at_ms: 11,
            ..fixture.receipt()
        },
        PrefillReceipt {
            observed_at_ms: 15,
            ..fixture.receipt()
        },
        PrefillReceipt {
            expires_at_ms: 14,
            ..fixture.receipt()
        },
    ] {
        let mut execution = fixture.start();
        assert!(execution.accept_prefill(&grant, &bad, 14).is_err());
        assert!(
            execution
                .accept_prefill(&grant, &fixture.receipt(), 15)
                .is_err()
        );
        assert!(
            execution
                .publish(&grant, OUTPUT, &verified(&grant), 16)
                .is_err()
        );
        assert!(!execution.decode_started() && !execution.published());
    }
}

#[test]
fn publication_is_single_use_and_requires_a_fresh_grant_and_target_digest() {
    let fixture = Fixture::new();
    let grant = fixture.grant();
    let revoked = ExecutionGrant {
        revocation_epoch: 4,
        ..grant
    };
    let mut early = fixture.start();
    assert!(
        early
            .publish(&grant, OUTPUT, &verified(&grant), 12)
            .is_err()
    );
    assert!(!early.published());
    let mut canceled = fixture.start();
    canceled.cancel();
    assert!(
        canceled
            .accept_prefill(&grant, &fixture.receipt(), 14)
            .is_err()
    );
    assert!(!canceled.decode_started());
    let mut changed = fixture.start();
    assert!(
        changed
            .accept_prefill(&revoked, &fixture.receipt(), 14)
            .is_err()
    );
    assert!(!changed.decode_started());
    let approved = verified(&grant);
    let mut prior = fixture.identity.clone();
    prior.attempt -= 1;
    let prior_digest = verified(&ExecutionGrant {
        identity: &prior,
        ..grant
    });
    assert_ne!(prior_digest, approved);
    for (snapshot, expected, now) in [
        (&grant, prior_digest.as_str(), 15),
        (&grant, OUTPUT, 15),
        (&grant, OTHER, 15),
        (&grant, "invalid", 15),
        (&grant, approved.as_str(), 60),
        (&grant, approved.as_str(), 13),
        (&revoked, approved.as_str(), 15),
    ] {
        let mut execution = fixture.start();
        execution
            .accept_prefill(&grant, &fixture.receipt(), 14)
            .unwrap();
        assert!(execution.decode_started());
        assert!(execution.publish(snapshot, OUTPUT, expected, now).is_err());
        assert!(!execution.published());
        assert!(
            execution
                .publish(&grant, OUTPUT, &verified(&grant), 16)
                .is_err()
        );
        assert!(!execution.published());
    }
    for transfer_digest in [Some(OTHER), None] {
        let grant = ExecutionGrant {
            transfer_digest,
            ..fixture.grant()
        };
        let receipt = PrefillReceipt {
            transfer_digest,
            ..fixture.receipt()
        };
        let mut execution = node()
            .start_scoped_activation(
                &fixture.identity,
                &fixture.route(),
                &grant,
                &fixture.provider,
                12,
            )
            .unwrap();
        execution.accept_prefill(&grant, &receipt, 14).unwrap();
        assert!(execution.decode_started() && !execution.published());
        execution
            .publish(&grant, OUTPUT, &verified(&grant), 59)
            .unwrap();
        assert!(execution.published());
        assert!(
            execution
                .publish(&grant, OUTPUT, &verified(&grant), 59)
                .is_err()
        );
        assert!(execution.published());
    }
}

#[test]
fn current_revocation_checked_at_activation_handoff_and_publish() {
    let fixture = Fixture::new();
    for revoked in [OTHER.to_owned(), format!("sha256:{OTHER}")] {
        let verifier = ArtifactVerifier {
            revoked_artifacts: [revoked].into_iter().collect(),
        };
        let auth = fixture.grant();
        let denied = ExecutionGrant {
            verifier: &verifier,
            ..auth
        };
        let approved = verified(&auth);
        assert!(denied.execution_digest().is_err());
        assert!(
            node()
                .start_scoped_activation(
                    &fixture.identity,
                    &fixture.route(),
                    &denied,
                    &fixture.provider,
                    12
                )
                .is_err()
        );
        let mut prefill = fixture.start();
        assert!(
            prefill
                .accept_prefill(&denied, &fixture.receipt(), 14)
                .is_err()
        );
        assert!(!prefill.decode_started());
        let mut decode = fixture.start();
        decode
            .accept_prefill(&auth, &fixture.receipt(), 14)
            .unwrap();
        assert!(decode.publish(&denied, OUTPUT, &approved, 15).is_err());
        assert!(!decode.published());
    }
}

#[test]
fn immutable_profile_kind_and_requirements_are_rechecked_without_revision_changes() {
    let fixture = Fixture::new();
    let auth = fixture.grant();
    let approved = verified(&auth);
    for mutate in [
        |p: &mut RuntimeProfile| p.runtime_kind = RuntimeKind::Tool,
        |p: &mut RuntimeProfile| p.runtime_kind = RuntimeKind::ModelInstance,
        |p: &mut RuntimeProfile| p.required_capabilities.cancellable = true,
        |p: &mut RuntimeProfile| p.required_capabilities.checkpointable = true,
        |p: &mut RuntimeProfile| p.required_capabilities.continuable = true,
        |p: &mut RuntimeProfile| p.required_capabilities.migratable = true,
        |p: &mut RuntimeProfile| p.required_capabilities.forkable = true,
        |p: &mut RuntimeProfile| p.required_capabilities.external_execution = true,
        |p: &mut RuntimeProfile| p.required_capabilities.layout = None,
        |p: &mut RuntimeProfile| p.required_capabilities.layout = Some("other".into()),
    ] {
        let mut profile = fixture.profile.clone();
        mutate(&mut profile);
        let edited = ExecutionGrant {
            profile: &profile,
            ..auth
        };
        let mut prefill = fixture.start();
        assert!(
            prefill
                .accept_prefill(&edited, &fixture.receipt(), 14)
                .is_err()
        );
        assert!(!prefill.decode_started());
        let mut decode = fixture.start();
        decode
            .accept_prefill(&auth, &fixture.receipt(), 14)
            .unwrap();
        assert!(decode.publish(&edited, OUTPUT, &approved, 15).is_err());
        assert!(!decode.published());
    }
}
