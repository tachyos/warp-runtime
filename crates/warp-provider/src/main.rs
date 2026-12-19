#![forbid(unsafe_code)]
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
fn response(status: &str, value: serde_json::Value) -> Vec<u8> {
    let body = value.to_string();
    format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).into_bytes()
}
struct HttpRequest {
    method: String,
    path: String,
    body: Vec<u8>,
}
fn request(s: &mut TcpStream) -> Option<HttpRequest> {
    let mut bytes = Vec::new();
    let mut buf = [0_u8; 4096];
    let (header_end, content_length) = loop {
        let n = s.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        bytes.extend_from_slice(&buf[..n]);
        if bytes.len() > 32 * 1024 {
            return None;
        }
        if let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            let header = std::str::from_utf8(&bytes[..pos]).ok()?;
            let length = header
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    (name.eq_ignore_ascii_case("content-length"))
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if length > 32 * 1024 {
                return None;
            }
            if bytes.len() >= pos + 4 + length {
                break (pos, length);
            }
        }
    };
    let header = std::str::from_utf8(&bytes[..header_end]).ok()?;
    let line = header
        .lines()
        .next()?
        .split_whitespace()
        .collect::<Vec<_>>();
    if line.len() < 2 {
        return None;
    }
    Some(HttpRequest {
        method: line[0].to_owned(),
        path: line[1].to_owned(),
        body: bytes[header_end + 4..header_end + 4 + content_length].to_vec(),
    })
}
fn handle(m: &str, p: &str, body: &[u8]) -> (String, serde_json::Value) {
    if m == "GET" && p == "/healthz" {
        return (
            "200 OK".into(),
            serde_json::json!({"ok":true,"service":"warp-provider","control_only":true,"port":7313}),
        );
    }
    if m == "GET" && p == "/v1/capabilities" {
        return (
            "200 OK".into(),
            serde_json::json!({"ok":true,"provider_id":"warp-local-reference","runtime":"warp-profile","contract_version":"warp-capabilities.v0.1","source_revision":"warp-provider-reference-v0.22","environment_epoch":"local-dev","gpu_execution":false,"execution_enabled":false,"safety":{"profile_verification":true,"tenant_binding":true,"epoch_fencing":true,"completion_fencing":true,"gpu_lifecycle":false,"node_agent":false},"contract_gate":"tachy-contract-ref"}),
        );
    }
    if m == "POST" && p == "/v1/profiles/validate" {
        let payload = serde_json::from_slice::<serde_json::Value>(body).ok();
        let plan = payload
            .as_ref()
            .and_then(|v| v.get("inference_plan_ref"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let backend = payload
            .as_ref()
            .and_then(|v| v.get("backend_variant_ref"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let ok = warp_core::artifact::validate_inference_contract_refs(plan, backend).is_ok();
        return (
            if ok {
                "200 OK"
            } else {
                "422 Unprocessable Entity"
            }
            .into(),
            serde_json::json!({"ok":ok,"service":"warp-provider","inference_plan_ref":plan,"backend_variant_ref":backend,"contract_gate":"tachy-contract-ref","error":if ok {serde_json::Value::Null} else {serde_json::json!("invalid or incomplete inference contract references")}}),
        );
    }
    (
        "404 Not Found".into(),
        serde_json::json!({"ok":false,"error":"not found"}),
    )
}
fn main() {
    let port = std::env::var("WARP_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(7313);
    let bind = std::env::var("WARP_BIND").unwrap_or_else(|_| "127.0.0.1".into());
    let l = TcpListener::bind((bind.as_str(), port)).expect("bind Warp provider port");
    eprintln!("warp-provider listen={bind}:{port}");
    for mut s in l.incoming().flatten() {
        if let Some(req) = request(&mut s) {
            let r = handle(&req.method, &req.path, &req.body);
            let _ = s.write_all(&response(&r.0, r.1));
        }
    }
}
