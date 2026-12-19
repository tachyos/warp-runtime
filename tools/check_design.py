#!/usr/bin/env python3
"""Offline checks for Warp design schemas and examples."""
from __future__ import annotations
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
for path in sorted((ROOT / "schema").glob("*.json")):
    schema = json.loads(path.read_text())
    if "warp-runtime" not in schema.get("$id", ""):
        raise SystemExit(f"{path}: schema id is outside Warp Runtime")
for path in sorted((ROOT / "examples").glob("*.json")):
    payload = json.loads(path.read_text())
    required = {"envelope_id", "kind", "tenant_id", "artifact_ref", "profile_ref", "resource_contract", "created_run_epoch"}
    if path.name == "token-run.json" or path.name == "agent-tool-run.json":
        missing = required - payload.keys()
        if missing:
            raise SystemExit(f"{path}: missing {sorted(missing)}")
    serialized = json.dumps(payload)
    for forbidden in ("gpu_pointer", "gpu_ptr", "mr_handle", "qp_handle", "file_descriptor", "private_key", "secret_value"):
        if forbidden in serialized:
            raise SystemExit(f"{path}: forbidden portable field {forbidden}")
profile_schema = json.loads((ROOT / "schema/runtime-profile.v0.3.json").read_text())
artifact_properties = profile_schema["properties"]["artifact_closure"]["items"]["properties"]
if set(artifact_properties) != {"id", "revision", "digest", "signature_ref"}:
    raise SystemExit("runtime-profile artifact_closure must match Rust ArtifactRef")
profile_properties = set(profile_schema["properties"])
expected_profile_properties = {
    "profile_id",
    "profile_revision",
    "runtime_kind",
    "provider_id",
    "provider_revision",
    "artifact_closure",
    "required_capabilities",
    "layout_fingerprint",
    "environment_epoch",
    "inference_plan_ref",
    "backend_variant_ref",
}
if profile_properties != expected_profile_properties:
    raise SystemExit(
        "runtime-profile.v0.2 properties must match Rust RuntimeProfile: "
        f"{sorted(profile_properties)}"
    )
capability_properties = profile_schema["properties"]["required_capabilities"]["properties"]
if set(capability_properties) != {
    "cancellable",
    "checkpointable",
    "continuable",
    "migratable",
    "forkable",
    "external_execution",
    "layout",
}:
    raise SystemExit("runtime-profile required_capabilities must match Rust contract")
print("Warp design checks passed")
