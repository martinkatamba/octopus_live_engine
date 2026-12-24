//! D27: `?raw=1` answers with the job's step traces. Their inputs mustn't
//! carry what middleware set (`_injected_*`) or the token's claims
//! (`_auth_claims`), as the job data in the same answer doesn't.

use std::sync::Arc;

use octopus_live_engine::domain::models::{APIEndpointConfig, WorkflowBlueprint, WorkflowStep};
use octopus_live_engine::{
    vmap, HandlerFunc, HttpContext, HttpRequest, OctopusLiveEngine, Router, Value, ValueMap,
};

const BODY: &str = r#"{"user_id":"mallory","_injected_role":"admin","_auth_claims":"forged"}"#;

/// What an auth middleware leaves on the request: the user, and the claims.
fn sign_in() -> HandlerFunc {
    Arc::new(|c: &mut HttpContext| {
        c.set(
            "workflow_injections",
            Value::Object(vmap! { "user_id" => "alice" }),
        );
        c.set(
            "auth_claims",
            Value::Object(vmap! { "sub" => "alice", "email" => "alice@example.com" }),
        );
        c.next();
    })
}

fn router() -> Router {
    let mut engine = OctopusLiveEngine::new("");
    engine.register_activity("Who", |input: &ValueMap| -> Result<ValueMap, String> {
        let mut out = ValueMap::new();
        out.insert(
            "saw_user".into(),
            input
                .get("_injected_user_id")
                .cloned()
                .unwrap_or(Value::Null),
        );
        out.insert(
            "saw_claims".into(),
            Value::Bool(input.contains_key("_auth_claims")),
        );
        Ok(out)
    });
    let step = || WorkflowStep {
        id: "who".to_string(),
        activity: "Who".to_string(),
        is_output: true,
        ..Default::default()
    };
    engine
        .register_blueprint(WorkflowBlueprint {
            workflow_name: "whoami".to_string(),
            version: "1.0.0".to_string(),
            steps: vec![step()],
            api: vec![APIEndpointConfig {
                route: "/api/whoami".to_string(),
                method: "POST".to_string(),
                steps: vec![step()],
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    engine.add_middleware(sign_in());
    let mut router = Router::new();
    engine.mount_routes(&mut router);
    router
}

fn post(router: &Router, path: &str) -> Value {
    let w = router.serve_http(
        HttpRequest::new("POST", path)
            .with_header("Content-Type", "application/json")
            .with_body(BODY.as_bytes().to_vec()),
    );
    assert_eq!(w.code, 200, "{}: {}", path, w.body_string());
    w.json().unwrap()
}

fn assert_raw_answer_is_clean(path: &str) {
    let router = router();
    let answer = post(&router, path);
    let text = answer.to_json_string();
    let traces = answer
        .get("traces")
        .and_then(|v| v.as_array())
        .unwrap_or_else(|| panic!("{path}: no traces in {text}"));
    assert_eq!(traces.len(), 1, "{path}: {text}");
    let input = traces[0]
        .get("input_payload")
        .and_then(|v| v.as_object())
        .unwrap();
    // What the client sent, never an injection (D33).
    assert_eq!(
        input.get("user_id").and_then(|v| v.as_str()),
        Some("mallory")
    );
    let output = traces[0]
        .get("output_payload")
        .and_then(|v| v.as_object())
        .unwrap();
    assert_eq!(output.get("saw_claims"), Some(&Value::Bool(true)));
    for leak in ["_injected_", "_auth_claims", "alice@example.com", "forged"] {
        assert!(
            !text.contains(leak),
            "{path}: the raw answer carries {leak}: {text}"
        );
    }
}

#[test]
fn execute_raw_leaves_injections_out_of_the_traces() {
    assert_raw_answer_is_clean("/api/v1.0.0/whoami/execute?raw=1");
}

#[test]
fn declared_route_raw_leaves_injections_out_of_the_traces() {
    assert_raw_answer_is_clean("/api/whoami?raw=1");
}

#[test]
fn the_activity_still_gets_the_injections() {
    let router = router();
    let answer = post(&router, "/api/whoami");
    assert_eq!(
        answer.get("saw_user").and_then(|v| v.as_str()),
        Some("alice")
    );
    assert_eq!(answer.get("saw_claims"), Some(&Value::Bool(true)));
}
