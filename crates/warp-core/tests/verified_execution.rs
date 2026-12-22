//! CT-T05/06/10. Independent synthetic deployment and host observations.
//! No engine, model, device, process or network endpoint is started.
use tachy_contract_ref::{ScopeRef, SignedBinding};
use tachy_infer_contracts::{
    BackendVariant, ExecutionContext,
    correctness::{
        BoundInferPlan, CorrectnessContract, DeploymentPolicy, OutputContext, PlanRefs,
        VerifiedOutput, VerifiedPlan,
    },
};
use warp_core::execution::{
    AssignedPrefix, DeploymentFacts, ExecutionGrant, LocalAssignment, PrefillReceipt,
    RunPublication, VerifiedExecution,
};
use warp_core::*;

const SCOPE: ScopeRef<'static> = ScopeRef {
    tenant_id: "tenant-a",
    project_id: "campus",
    isolation_domain: "campus-retrieval",
    policy_revision: "policy-17",
};
const NAMESPACE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TRANSFER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const MODEL: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

// CT0 demo-plan binding generated once with the deterministic synthetic
// signer used by tests/integration/ct0/tests/factories.rs. This test verifies
// fixed input, and never re-signs the catalog it is checking.
const PUBLIC: [u8; 32] = [
    81, 28, 52, 161, 162, 203, 82, 29, 241, 107, 178, 70, 184, 222, 142, 121, 151, 206, 35, 92,
    126, 118, 178, 42, 61, 117, 3, 162, 72, 25, 221, 138,
];
const SIGNATURE: [u8; 64] = [
    90, 156, 180, 39, 101, 188, 162, 182, 148, 85, 16, 236, 196, 18, 254, 100, 214, 247, 224, 230,
    128, 94, 46, 111, 146, 172, 74, 205, 237, 236, 248, 225, 37, 148, 4, 82, 208, 204, 75, 181, 75,
    234, 151, 194, 160, 68, 162, 24, 157, 78, 149, 90, 197, 45, 251, 149, 127, 95, 85, 183, 186,
    150, 22, 9,
];

fn signed_plan() -> VerifiedPlan {
    let contract: CorrectnessContract = serde_json::from_str(include_str!(
        "../../../../tachy-infer/examples/correctness-contract.v1.json"
    ))
    .unwrap();
    let plan: BoundInferPlan = serde_json::from_str(include_str!(
        "../../../../tachy-infer/examples/bound-infer-plan.v1.json"
    ))
    .unwrap();
    let context = ExecutionContext {
        tenant_scope: "tenant-a".into(),
        environment_epoch: "env-1".into(),
        policy_revision: "policy-17".into(),
        layout_fingerprint: "paged-kv-v1".into(),
        device_arch: "reference-cpu".into(),
        supported_backends: vec!["reference".into()],
    };
    let refs = PlanRefs {
        inference_plan_ref: "tachy-infer:infer-plan:demo-plan@v1#sha256=a5c40836f0f5634fca4965a8abf9e8c421796b41abd09dd14b7f5a4c063c2ca3".into(),
        backend_variant_ref: "tachy-infer:backend-variant:reference@v1#sha256=6baa42b0e168d6563ebf1f3208dddd656c962a15c58434172a30a7b1b628e5db".into(),
    };
    let policy = DeploymentPolicy {
        scope: SCOPE,
        context: &context,
        allowed: &refs,
        public_key: &PUBLIC,
        revocation_epoch: 1,
        not_before_ms: 10,
        expires_at_ms: 80,
        now_ms: 11,
    };
    let binding = SignedBinding {
        issuer: "tachy-infer",
        audience: "loom",
        scope: SCOPE,
        subject_digest: "30c6d4f15eb50ebccac12751be6c685e9e0d39143f48cd31e7a0acf045211e0c",
        not_before_ms: 10,
        expires_at_ms: 100,
        revocation_epoch: 1,
    };
    plan.verify(&contract, &policy, &binding, &SIGNATURE)
        .unwrap()
}

fn node() -> NodeAgent {
    let mut node = NodeAgent::new("node-1", 7);
    node.register_provider("infer");
    node
}

struct Fixture {
    plan: VerifiedPlan,
    provider: MockInferenceProvider,
    variant: BackendVariant,
    deployed_model: ArtifactRef,
    approved: RuntimeProfile,
    profile: RuntimeProfile,
    identity: ActivationIdentity,
    binding: StateBinding,
    fence: String,
    verifier: ArtifactVerifier,
}

impl Fixture {
    fn new() -> Self {
        let plan = signed_plan();
        let variant = BackendVariant {
            backend: "reference".into(),
            runtime_abi: "warp-abi-v0".into(),
            provider_revision: "mock-v1".into(),
            precision: "bf16".into(),
            kernel_mapping_digest: "b".repeat(64),
            reference_decomposition: "reference:full-prefix".into(),
            engine_digest: "c".repeat(64),
            device_arch: "reference-cpu".into(),
            environment_epoch: "env-1".into(),
            provenance_ref: "provenance:reference".into(),
            signature_ref: "signature:provider-1".into(),
        };
        let deployed_model = ArtifactRef {
            id: "catalog:model-small:v3".into(),
            revision: "weights-r7".into(),
            digest: MODEL.into(),
            signature_ref: "sig:model-v3".into(),
        };
        let profile = RuntimeProfile {
            profile_id: "resident".into(),
            profile_revision: "rev-7".into(),
            runtime_kind: RuntimeKind::Inference,
            provider_id: "infer".into(),
            provider_revision: "mock-v1".into(),
            artifact_closure: vec![deployed_model.clone()],
            required_capabilities: RequiredCapabilitiesContract {
                cancellable: true,
                ..Default::default()
            },
            layout_fingerprint: Some("paged-kv-v1".into()),
            environment_epoch: 7,
            inference_plan_ref: Some(plan.refs().inference_plan_ref.clone()),
            backend_variant_ref: Some(plan.refs().backend_variant_ref.clone()),
        };
        Self {
            plan,
            variant,
            deployed_model,
            approved: profile.clone(),
            profile,
            provider: MockInferenceProvider::new("infer", 7),
            identity: ActivationIdentity {
                activation_id: "activation-2".into(),
                run_id: "r-1".into(),
                tenant_id: "tenant-a".into(),
                run_epoch: 0,
                attempt: 2,
                fencing_token: "synthetic-fence".into(),
            },
            binding: StateBinding {
                state: StateRef {
                    id: format!(
                        "tachy-infer:state-contract:causal@v1#sha256={}",
                        "d".repeat(64)
                    ),
                    revision: "causal-r3".into(),
                    tenant_id: "tenant-a".into(),
                    layout_fingerprint: Some("paged-kv-v1".into()),
                },
                result: BindingResult::Complete,
                bound_epoch: 0,
            },
            fence: fencing_digest("synthetic-fence").unwrap(),
            verifier: ArtifactVerifier {
                revoked_artifacts: Default::default(),
            },
        }
    }

    fn route(&self) -> RoutedActivationRequest {
        RoutedActivationRequest {
            authorization_scope_digest: Some(SCOPE.digest().unwrap()),
            inference_plan_ref: self.profile.inference_plan_ref.clone(),
            backend_variant_ref: self.profile.backend_variant_ref.clone(),
            decision_id: "decision".into(),
            scope_id: "scope".into(),
            namespace_digest: NAMESPACE.into(),
            policy_revision: "policy-17".into(),
            selected_endpoint: "infer".into(),
            run_id: "r-1".into(),
            tenant_id: "tenant-a".into(),
            run_epoch: 0,
            environment_epoch_ref: "env-1".into(),
            environment_epoch: 7,
            lease_epoch: 9,
            fencing_token_digest: self.fence.clone(),
            activation_fencing_digest: self.fence.clone(),
            provider_revision: "mock-v1".into(),
            layout_fingerprint: "paged-kv-v1".into(),
            expires_at_ms: 70,
        }
    }

    fn assignment(&self, route: &RoutedActivationRequest) -> LocalAssignment {
        let a = self.unregistered(route);
        a.id()
            .bind_execution(&self.grant().execution_digest().unwrap())
            .unwrap();
        a
    }

    fn unregistered(&self, route: &RoutedActivationRequest) -> LocalAssignment {
        self.with_publication(route, &RunPublication::default())
    }

    fn with_publication(
        &self,
        route: &RoutedActivationRequest,
        publication: &RunPublication,
    ) -> LocalAssignment {
        LocalAssignment::new(
            route.clone(),
            &self.identity,
            AssignedPrefix {
                node_id: "node-1",
                profile_id: "resident",
                profile_revision: "rev-7",
                model_revision: "weights-r7",
                demand_ref: &format!("tachy-data:data-demand:demo@v1#sha256={}", "e".repeat(64)),
                completion_id: "visible-1",
                transfer_digest: TRANSFER,
                tokens: 16,
                revocation_epoch: 1,
                confirmed_at_ms: 21,
            },
            publication,
        )
        .unwrap()
    }

    fn grant(&self) -> ExecutionGrant<'_> {
        ExecutionGrant {
            scope: SCOPE,
            identity: &self.identity,
            scope_id: "scope",
            decision_id: "decision",
            namespace_digest: NAMESPACE,
            environment_epoch_ref: "env-1",
            lease_epoch: 9,
            fencing_token_digest: &self.fence,
            profile: &self.profile,
            verifier: &self.verifier,
            not_before_ms: 10,
            expires_at_ms: 90,
            revocation_epoch: 1,
            expected_state: &self.binding.state,
            token_count: 16,
            layer_count: 2,
            transfer_digest: Some(TRANSFER),
        }
    }

    fn facts(&self) -> DeploymentFacts<'_> {
        DeploymentFacts {
            provider: &self.provider,
            variant: &self.variant,
            model: &self.deployed_model,
            layer_count: 2,
            approved_profile: &self.approved,
            node_id: "node-1",
            environment_epoch: 7,
            observed_at_ms: 12,
            expires_at_ms: 88,
        }
    }

    fn receipt(&self) -> PrefillReceipt<'_> {
        PrefillReceipt {
            identity: &self.identity,
            namespace_digest: NAMESPACE,
            inference_plan_ref: &self.plan.refs().inference_plan_ref,
            backend_variant_ref: &self.plan.refs().backend_variant_ref,
            binding: &self.binding,
            outcome: CompletionOutcome::Succeeded,
            token_count: 16,
            layers: &[0, 1],
            consumer_visible: true,
            transfer_digest: Some(TRANSFER),
            observed_at_ms: 23,
            expires_at_ms: 60,
        }
    }

    fn start(&self) -> VerifiedExecution<'_> {
        node()
            .start_verified_activation(
                &self.assignment(&self.route()),
                &self.grant(),
                &self.plan,
                &self.facts(),
                22,
            )
            .unwrap()
    }

    fn decode(&self) -> VerifiedExecution<'_> {
        let mut task = self.start();
        task.accept_prefill(&self.grant(), &self.facts(), &self.receipt(), 24)
            .unwrap();
        task
    }

    fn output(
        &self,
        plan: &VerifiedPlan,
        grant: &ExecutionGrant<'_>,
        now_ms: u64,
    ) -> VerifiedOutput {
        let ctx = OutputContext {
            inference_plan_ref: &self.plan.refs().inference_plan_ref,
            backend_variant_ref: &self.plan.refs().backend_variant_ref,
            execution_digest: &grant.execution_digest().unwrap(),
            scope: SCOPE,
            revocation_epoch: 1,
            now_ms,
        };
        assert!(plan.verify_output(&ctx, &[7, 8, 9], &[7, 8, 0]).is_err());
        plan.verify_output(&ctx, &[7, 8, 9], &[7, 8, 9]).unwrap()
    }
}

#[test]
fn concurrent_verified_starts_on_preexisting_clones_claim_one_activation() {
    let f = Fixture::new();
    let owner = node();
    let rendezvous = std::sync::Barrier::new(4);
    let launch = |mut n: NodeAgent| {
        rendezvous.wait();
        n.start_verified_activation(
            &f.assignment(&f.route()),
            &f.grant(),
            &f.plan,
            &f.facts(),
            22,
        )
        .map(drop)
    };
    let results = std::thread::scope(|s| {
        let handles = std::array::from_fn::<_, 4, _>(|_| {
            let n = owner.clone();
            s.spawn(move || launch(n))
        });
        handles.map(|h| h.join().unwrap())
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|r| **r == Err(ProviderError::AlreadyStarted))
            .count(),
        3
    );
    assert!(owner.activation("activation-2").is_none());
    assert!(matches!(
        owner
            .clone()
            .start_scoped_activation(&f.identity, &f.route(), &f.grant(), &f.provider, 22),
        Err(ProviderError::AlreadyStarted)
    ));
}

#[test]
fn publication_is_single_use_and_counts_only_the_target_checked_output() {
    let f = Fixture::new();
    let mut agent = node();
    let start = |agent: &mut NodeAgent| {
        agent.start_verified_activation(
            &f.assignment(&f.route()),
            &f.grant(),
            &f.plan,
            &f.facts(),
            22,
        )
    };
    let mut task = start(&mut agent).unwrap();
    assert!(matches!(
        start(&mut agent),
        Err(ProviderError::AlreadyStarted)
    ));
    assert!(
        agent
            .start_scoped_activation(&f.identity, &f.route(), &f.grant(), &f.provider, 22)
            .is_err()
    );
    assert!(agent.activation("activation-2").is_none());
    assert!(!task.decode_started() && !task.published());
    task.accept_prefill(&f.grant(), &f.facts(), &f.receipt(), 24)
        .unwrap();
    assert!(task.decode_started() && !task.published());
    let output = f.output(&f.plan, &f.grant(), 25);
    let receipt = task.publish(&f.grant(), &f.facts(), &output, 26).unwrap();
    assert_eq!(receipt.run_id(), "r-1");
    assert_eq!(receipt.activation_id(), "activation-2");
    assert_eq!(
        (
            receipt.run_epoch(),
            receipt.attempt(),
            receipt.revocation_epoch()
        ),
        (0, 2, 1)
    );
    assert_eq!(receipt.scope_digest(), SCOPE.digest().unwrap());
    assert_eq!(
        receipt.execution_digest(),
        f.grant().execution_digest().unwrap()
    );
    assert_eq!(receipt.output_digest(), output.output_digest());
    assert_eq!(receipt.verification_digest(), output.verification_digest());
    assert_eq!(receipt.rule_revision(), "target-r7");
    assert_eq!(receipt.accepted_output_units(), 3);
    assert_eq!(receipt.published_at_ms(), 26);
    assert!(task.published());
    assert!(task.publish(&f.grant(), &f.facts(), &output, 26).is_err());
    assert!(task.published());
}

#[path = "verified_execution/rejections.rs"]
mod rejections;

#[path = "verified_execution/assignment.rs"]
mod assignment;
