#![forbid(unsafe_code)]
use serde::Deserialize;
use std::{io, net::TcpListener};
use tachy_control_http::{object, port, respond};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct References {
    inference_plan_ref: String,
    backend_variant_ref: String,
}

fn handle(m: &str, p: &str, body: &[u8], actual_port: u16) -> (String, serde_json::Value) {
    if m == "GET" && p == "/healthz" {
        return (
            "200 OK".into(),
            serde_json::json!({"ok":true,"service":"warp-provider","control_only":true,"port":actual_port,"execution_enabled":false}),
        );
    }
    if m == "GET" && p == "/v1/capabilities" {
        return (
            "200 OK".into(),
            serde_json::json!({"ok":true,"provider_id":"warp-local-reference","runtime":"warp-profile","contract_version":"warp-capabilities.v0.1","source_revision":"warp-provider-reference-v0.22","environment_epoch":"local-dev","gpu_execution":false,"execution_enabled":false,"safety":{"profile_verification":true,"tenant_binding":true,"epoch_fencing":true,"completion_fencing":true,"gpu_lifecycle":false,"node_agent":false},"contract_gate":"tachy-contract-ref"}),
        );
    }
    if m == "POST" && p == "/v1/profiles/validate" {
        if let Some(references) = object::<References>(body)
            && warp_core::artifact::validate_inference_contract_refs(
                &references.inference_plan_ref,
                &references.backend_variant_ref,
            )
            .is_ok()
        {
            return (
                "200 OK".into(),
                serde_json::json!({
                    "ok": true, "service": "warp-provider", "contract_gate": "tachy-contract-ref",
                    "inference_plan_ref": references.inference_plan_ref,
                    "backend_variant_ref": references.backend_variant_ref,
                    "validation":"reference_shape_only", "execution_enabled":false, "error":null
                }),
            );
        }
        return (
            "422 Unprocessable Entity".into(),
            serde_json::json!({
                "ok":false, "service":"warp-provider", "execution_enabled":false,
                "error":"invalid or incomplete inference contract references"
            }),
        );
    }
    (
        "404 Not Found".into(),
        serde_json::json!({"ok":false,"error":"not found"}),
    )
}

fn main() -> io::Result<()> {
    let port = port(std::env::var_os("WARP_PORT").as_deref(), 7313)?;
    let bind = std::env::var_os("WARP_BIND")
        .unwrap_or_else(|| "127.0.0.1".into())
        .into_string()
        .map_err(|_| io::Error::other("invalid bind address"))?;
    let listener = TcpListener::bind((bind.as_str(), port))?;
    let actual_port = listener.local_addr()?.port();
    eprintln!("warp-provider listen={bind}:{actual_port}");
    for mut stream in listener.incoming().flatten() {
        let _ = respond(&mut stream, |m, p, body| handle(m, p, body, actual_port));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_pair_does_not_accept_duplicate_unknown_or_future_fields() {
        let plan = format!("tachy-infer:infer-plan:p@v1#sha256={}", "a".repeat(64));
        let variant = format!("tachy-infer:backend-variant:b@v1#sha256={}", "b".repeat(64));
        let pair = serde_json::json!({"inference_plan_ref":plan,"backend_variant_ref":variant})
            .to_string();
        let path = "/v1/profiles/validate";
        let (code, payload) = handle("POST", path, pair.as_bytes(), 17635);
        assert_eq!(code, "200 OK");
        assert_eq!(payload["validation"], "reference_shape_only");
        assert_eq!(payload["execution_enabled"], false);
        for bad in [
            pair.replacen('{', r#"{"inference_plan_ref":"bad","#, 1),
            pair.replacen('{', r#"{"extra":false,"#, 1),
            pair.replace("@v1", "@v2"),
            serde_json::json!([plan, variant]).to_string(),
        ] {
            let (status, result) = handle("POST", path, bad.as_bytes(), 17635);
            assert!(status.starts_with("422"));
            assert!(result.get("inference_plan_ref").is_none());
        }
    }

    #[test]
    fn preview_health_reports_bound_port_and_stays_disabled() {
        let (code, payload) = handle("GET", "/healthz", b"", 17635);
        assert_eq!(code, "200 OK");
        assert_eq!(payload["port"], 17635);
        assert_eq!(payload["execution_enabled"], false);
        assert_eq!(payload["control_only"], true);
    }
}
