//! Deployment drift, invalid transitions, and rollback checks.
use super::*;

#[test]
fn rejected_deployment_cannot_start_a_provider_or_consume_the_attempt() {
    let f = Fixture::new();
    let mut agent = node();
    let mut start = |r: &RoutedActivationRequest,
                     grant: &ExecutionGrant<'_>,
                     facts: &DeploymentFacts<'_>| {
        let result = agent.start_verified_activation(&f.assignment(r), grant, &f.plan, facts, 22);
        assert!(result.is_err());
        assert!(agent.activation("activation-2").is_none());
    };
    for change in [
        |v: &mut BackendVariant| v.backend.push('2'),
        |v: &mut BackendVariant| v.precision = "fp16".into(),
        |v: &mut BackendVariant| v.runtime_abi.push('2'),
        |v: &mut BackendVariant| v.provider_revision.push('2'),
        |v: &mut BackendVariant| v.device_arch.push('2'),
        |v: &mut BackendVariant| v.kernel_mapping_digest = "9".repeat(64),
        |v: &mut BackendVariant| v.engine_digest = "9".repeat(64),
        |v: &mut BackendVariant| v.reference_decomposition.push('2'),
        |v: &mut BackendVariant| v.environment_epoch.push('2'),
        |v: &mut BackendVariant| v.provenance_ref.push('2'),
        |v: &mut BackendVariant| v.signature_ref.push('2'),
    ] {
        let mut variant = f.variant.clone();
        change(&mut variant);
        start(
            &f.route(),
            &f.grant(),
            &DeploymentFacts {
                variant: &variant,
                ..f.facts()
            },
        );
    }
    for facts in [
        DeploymentFacts {
            node_id: "node-2",
            ..f.facts()
        },
        DeploymentFacts {
            environment_epoch: 1,
            ..f.facts()
        },
        DeploymentFacts {
            observed_at_ms: 23,
            ..f.facts()
        },
        DeploymentFacts {
            expires_at_ms: 22,
            ..f.facts()
        },
        DeploymentFacts {
            expires_at_ms: 69,
            ..f.facts()
        },
    ] {
        start(&f.route(), &f.grant(), &facts);
    }
    // The independent plan check expires before either the outer grant or node.
    start(
        &RoutedActivationRequest {
            expires_at_ms: 81,
            ..f.route()
        },
        &f.grant(),
        &f.facts(),
    );
    start(
        &f.route(),
        &ExecutionGrant {
            revocation_epoch: 2,
            ..f.grant()
        },
        &f.facts(),
    );
    // The numeric node epoch is 7 and the registered opaque epoch is env-1.
    // A mutually consistent route and grant cannot invent a conversion.
    start(
        &RoutedActivationRequest {
            environment_epoch_ref: "env-7".into(),
            ..f.route()
        },
        &ExecutionGrant {
            environment_epoch_ref: "env-7",
            ..f.grant()
        },
        &f.facts(),
    );
    for change in [
        |p: &mut RuntimeProfile| p.artifact_closure[0].digest = "f".repeat(64),
        |p: &mut RuntimeProfile| p.artifact_closure[0].signature_ref.push('2'),
        |p: &mut RuntimeProfile| p.profile_revision.push('2'),
    ] {
        let mut p = f.profile.clone();
        change(&mut p);
        start(
            &f.route(),
            &ExecutionGrant {
                profile: &p,
                ..f.grant()
            },
            &DeploymentFacts {
                model: &p.artifact_closure[0],
                ..f.facts()
            },
        );
    }
    // Even internally agreeing records cannot overrule the signed plan.
    for change in [
        |p: &mut RuntimeProfile| p.artifact_closure[0].id.push('2'),
        |p: &mut RuntimeProfile| p.artifact_closure[0].revision.push('2'),
        |p: &mut RuntimeProfile| {
            p.backend_variant_ref = Some(format!(
                "tachy-infer:backend-variant:other@v1#sha256={TRANSFER}"
            ))
        },
        |p: &mut RuntimeProfile| {
            p.inference_plan_ref =
                Some(format!("tachy-infer:infer-plan:other@v1#sha256={TRANSFER}"))
        },
    ] {
        let mut p = f.profile.clone();
        change(&mut p);
        let route = RoutedActivationRequest {
            inference_plan_ref: p.inference_plan_ref.clone(),
            backend_variant_ref: p.backend_variant_ref.clone(),
            ..f.route()
        };
        start(
            &route,
            &ExecutionGrant {
                profile: &p,
                ..f.grant()
            },
            &DeploymentFacts {
                model: &p.artifact_closure[0],
                approved_profile: &p,
                ..f.facts()
            },
        );
    }
    for state in [
        StateRef {
            id: format!("tachy-infer:state-contract:other@v1#sha256={TRANSFER}"),
            ..f.binding.state.clone()
        },
        StateRef {
            revision: "causal-r2".into(),
            ..f.binding.state.clone()
        },
    ] {
        start(
            &f.route(),
            &ExecutionGrant {
                expected_state: &state,
                ..f.grant()
            },
            &f.facts(),
        );
    }
    agent
        .start_verified_activation(
            &f.assignment(&f.route()),
            &f.grant(),
            &f.plan,
            &f.facts(),
            22,
        )
        .unwrap();
}

#[test]
fn failed_prefill_or_cancellation_never_emits_a_receipt() {
    let f = Fixture::new();
    let output = f.output(&f.plan, &f.grant(), 25);
    let mut early = f.start();
    assert!(early.publish(&f.grant(), &f.facts(), &output, 25).is_err());
    assert!(!early.published());
    for bad in [
        PrefillReceipt {
            outcome: CompletionOutcome::Failed,
            ..f.receipt()
        },
        PrefillReceipt {
            consumer_visible: false,
            ..f.receipt()
        },
        PrefillReceipt {
            layers: &[0],
            ..f.receipt()
        },
        PrefillReceipt {
            transfer_digest: None,
            ..f.receipt()
        },
        PrefillReceipt {
            expires_at_ms: 24,
            ..f.receipt()
        },
    ] {
        let mut task = f.start();
        assert!(
            task.accept_prefill(&f.grant(), &f.facts(), &bad, 24)
                .is_err()
        );
        assert!(
            task.accept_prefill(&f.grant(), &f.facts(), &f.receipt(), 24)
                .is_err()
        );
        assert!(task.publish(&f.grant(), &f.facts(), &output, 26).is_err());
        assert!(!task.published() && !task.decode_started());
    }
    for mut task in [f.start(), f.decode()] {
        task.cancel();
        assert!(task.publish(&f.grant(), &f.facts(), &output, 26).is_err());
        assert!(!task.published());
    }
}

#[test]
fn prefill_and_publication_each_recheck_current_provider_and_authority() {
    let f = Fixture::new();
    let output = f.output(&f.plan, &f.grant(), 25);
    let mut unsupported = f.provider.clone();
    unsupported.capabilities.cancellable = false;
    let mut no_layout = f.provider.clone();
    no_layout.capabilities.supported_layouts.clear();
    let mut changed = f.variant.clone();
    changed.engine_digest = "1".repeat(64);
    let mut expired = f.provider.clone();
    expired.capabilities.environment_epoch += 1;
    let mut impostor = f.provider.clone();
    impostor.provider_id.push('2');
    let mut withdrawn = f.deployed_model.clone();
    withdrawn.digest = "2".repeat(64);
    for facts in [
        DeploymentFacts {
            provider: &unsupported,
            ..f.facts()
        },
        DeploymentFacts {
            provider: &no_layout,
            ..f.facts()
        },
        DeploymentFacts {
            provider: &expired,
            ..f.facts()
        },
        DeploymentFacts {
            provider: &impostor,
            ..f.facts()
        },
        DeploymentFacts {
            variant: &changed,
            ..f.facts()
        },
        DeploymentFacts {
            model: &withdrawn,
            ..f.facts()
        },
        DeploymentFacts {
            observed_at_ms: 11,
            ..f.facts()
        },
        DeploymentFacts {
            expires_at_ms: 24,
            ..f.facts()
        },
        DeploymentFacts {
            node_id: "node-2",
            ..f.facts()
        },
    ] {
        let mut task = f.start();
        assert!(
            task.accept_prefill(&f.grant(), &facts, &f.receipt(), 24)
                .is_err()
        );
        assert!(!task.decode_started());
        let mut task = f.decode();
        assert!(task.publish(&f.grant(), &facts, &output, 26).is_err());
        assert!(task.publish(&f.grant(), &f.facts(), &output, 26).is_err());
        assert!(!task.published());
    }
    for grant in [
        ExecutionGrant {
            revocation_epoch: 2,
            ..f.grant()
        },
        ExecutionGrant {
            lease_epoch: 10,
            ..f.grant()
        },
        ExecutionGrant {
            scope: ScopeRef {
                project_id: "archive",
                ..SCOPE
            },
            ..f.grant()
        },
    ] {
        let mut task = f.start();
        assert!(
            task.accept_prefill(&grant, &f.facts(), &f.receipt(), 24)
                .is_err()
        );
        assert!(!task.decode_started());
        let mut task = f.decode();
        assert!(task.publish(&grant, &f.facts(), &output, 26).is_err());
        assert!(!task.published());
    }
}

#[test]
fn verification_must_follow_prefill_and_belong_to_this_attempt_and_deployment() {
    let f = Fixture::new();
    let old = ActivationIdentity {
        attempt: 1,
        ..f.identity.clone()
    };
    let correct = f.output(&f.plan, &f.grant(), 25);
    let reissued = signed_plan();
    let parallel = f.output(&reissued, &f.grant(), 25);
    assert_eq!(
        parallel.verification_digest(),
        correct.verification_digest()
    );
    for bad in [
        f.output(
            &f.plan,
            &ExecutionGrant {
                identity: &old,
                ..f.grant()
            },
            25,
        ),
        f.output(&f.plan, &f.grant(), 23),
        f.output(&f.plan, &f.grant(), 27),
        parallel,
    ] {
        let mut task = f.decode();
        assert!(task.publish(&f.grant(), &f.facts(), &bad, 26).is_err());
        assert!(!task.published());
        assert!(task.publish(&f.grant(), &f.facts(), &correct, 26).is_err());
    }
    let mut task = f.decode();
    assert!(task.publish(&f.grant(), &f.facts(), &correct, 60).is_err());
    assert!(!task.published());
    let equality = f.output(&f.plan, &f.grant(), 24);
    f.decode()
        .publish(&f.grant(), &f.facts(), &equality, 24)
        .unwrap();
}

#[test]
fn a_refresh_can_shorten_but_never_restore_the_delivery_window() {
    let f = Fixture::new();
    let output = f.output(&f.plan, &f.grant(), 25);
    let shorter = DeploymentFacts {
        observed_at_ms: 24,
        expires_at_ms: 30,
        ..f.facts()
    };
    let refreshed = DeploymentFacts {
        observed_at_ms: 26,
        ..f.facts()
    };
    let mut task = f.start();
    task.accept_prefill(&f.grant(), &shorter, &f.receipt(), 24)
        .unwrap();
    assert!(task.publish(&f.grant(), &refreshed, &output, 30).is_err());
    assert!(!task.published());
    let mut task = f.start();
    task.accept_prefill(&f.grant(), &shorter, &f.receipt(), 24)
        .unwrap();
    assert!(task.publish(&f.grant(), &f.facts(), &output, 26).is_err());
    let mut task = f.start();
    task.accept_prefill(&f.grant(), &shorter, &f.receipt(), 24)
        .unwrap();
    task.publish(&f.grant(), &refreshed, &output, 29).unwrap();
}

#[test]
fn agreeing_callback_and_grant_cannot_replace_the_scheduled_prefix() {
    let f = Fixture::new();
    for grant in [
        ExecutionGrant {
            transfer_digest: Some(NAMESPACE),
            ..f.grant()
        },
        ExecutionGrant {
            transfer_digest: None,
            ..f.grant()
        },
        ExecutionGrant {
            token_count: 17,
            ..f.grant()
        },
        ExecutionGrant {
            layer_count: 1,
            ..f.grant()
        },
    ] {
        let mut agent = node();
        // Let the registration agree with the altered grant too. The
        // independently scheduled prefix and layer observation must still win.
        let a = f.unregistered(&f.route());
        a.id()
            .bind_execution(&grant.execution_digest().unwrap())
            .unwrap();
        let task = agent.start_verified_activation(&a, &grant, &f.plan, &f.facts(), 22);
        if let Ok(mut task) = task {
            let forged = PrefillReceipt {
                token_count: grant.token_count,
                layers: if grant.layer_count == 1 {
                    &[0]
                } else {
                    &[0, 1]
                },
                transfer_digest: grant.transfer_digest,
                ..f.receipt()
            };
            let _ = task.accept_prefill(&grant, &f.facts(), &forged, 24);
            panic!(
                "scheduled binding changed at admission, decode={}",
                task.decode_started()
            );
        }
    }
}
