//! D48: a request a middleware refuses is a job of its own (`job-mw-...`),
//! with the guard's error and code, listed with the other jobs. The answer
//! carries its ID, and the audit listed first records it.

use std::sync::{Arc, Mutex};

use octopus_live_engine::{vmap, HttpRequest, OctopusLiveEngine, Router, Value, ValueMap};

const BLUEPRINT: &str = r#"
workflow_name: shop
version: "1.0.0"
middlewares:
  - name: ResponseAuditMiddleware
    activity: Audit
  - name: ApiKeyAuthMiddleware
    includes: [/api/orders*]
    config:
      api_keys: [k1]
api:
  - route: /api/orders
    method: POST
    steps:
      - id: order
        activity: Order
        is_output: true
"#;

fn app() -> (Router, Arc<Mutex<Vec<ValueMap>>>) {
    let audits = Arc::new(Mutex::new(Vec::new()));
    let mut engine = OctopusLiveEngine::new("");
    engine.register_activity("Order", |_: &ValueMap| -> Result<ValueMap, String> {
        Ok(vmap! { "ok" => true })
    });
    let seen = audits.clone();
    engine.register_activity(
        "Audit",
        move |input: &ValueMap| -> Result<ValueMap, String> {
            seen.lock().unwrap().push(input.clone());
            Ok(ValueMap::new())
        },
    );
    engine.register_blueprint_yaml(BLUEPRINT).unwrap();
    let mut router = Router::new();
    engine.mount_routes(&mut router);
    (router, audits)
}

fn order(r: &Router, key: &str) -> (u16, String) {
    let w = r.serve_http(
        HttpRequest::new("POST", "/api/orders")
            .with_header("Content-Type", "application/json")
            .with_header("X-API-Key", key)
            .with_body(b"{}".to_vec()),
    );
    let job_id = w
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("X-Job-ID"))
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    (w.code, job_id)
}

#[test]
fn a_refusal_is_a_job_of_its_own() {
    let (r, audits) = app();
    let (code, job_id) = order(&r, "wrong");
    assert_eq!(code, 401);
    assert!(job_id.starts_with("job-mw-"), "{job_id}");

    // The audit listed first saw the refusal, with its job.
    for _ in 0..100 {
        if !audits.lock().unwrap().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let audit = audits
        .lock()
        .unwrap()
        .last()
        .cloned()
        .expect("no audit ran");
    assert_eq!(
        audit.get("job_id").and_then(|v| v.as_str()),
        Some(job_id.as_str())
    );

    // Listed with the other jobs, failed with the guard's error and code.
    let w = r.serve_http(HttpRequest::new(
        "GET",
        &format!("/api/v1.0.0/shop/status/{job_id}"),
    ));
    assert_eq!(w.code, 200, "{}", w.body_string());
    let job = w.json().unwrap();
    assert_eq!(job.get("status").and_then(|v| v.as_str()), Some("FAILED"));
    assert_eq!(
        job.get("current_step_id").and_then(|v| v.as_str()),
        Some("ingress_guards")
    );
    assert_eq!(
        job.get("route").and_then(|v| v.as_str()),
        Some("/api/orders")
    );
    let jobs = r
        .serve_http(HttpRequest::new("GET", "/api/v1.0.0/shop/jobs"))
        .json()
        .unwrap();
    let listed: Vec<&Value> = jobs
        .as_array()
        .unwrap()
        .iter()
        .filter(|j| j.get("job_id").and_then(|v| v.as_str()) == Some(job_id.as_str()))
        .collect();
    assert_eq!(listed.len(), 1, "{}", jobs.to_json_string());
    assert_eq!(
        listed[0].get("status_code").and_then(Value::as_i64),
        Some(401)
    );

    // Each refusal is a job of its own; a request let through is the route's.
    let (_, again) = order(&r, "");
    assert_ne!(again, job_id);
    let (code, ok) = order(&r, "k1");
    assert_eq!(code, 200);
    assert!(!ok.starts_with("job-mw-"), "{ok}");
}
