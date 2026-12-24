//! `POST /initiate` applies middleware injections as `/execute` does: values
//! set by trusted middleware win over the body, and a client can't send
//! reserved keys.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use octopus_live_engine::domain::models::{WorkflowBlueprint, WorkflowStep};
use octopus_live_engine::{
    vmap, HandlerFunc, HttpContext, HttpRequest, OctopusLiveEngine, Router, Value, ValueMap,
};

const BODY: &str = r#"{"user_id":"mallory","_injected_role":"admin","_injected_user_id":"mallory","_auth_claims":{"role":"admin"}}"#;

fn inject_user(user: &str) -> HandlerFunc {
    let u = user.to_string();
    Arc::new(move |c: &mut HttpContext| {
        c.set(
            "workflow_injections",
            Value::Object(vmap! { "user_id" => u.clone() }),
        );
        c.next();
    })
}

/// Starts the job through `/initiate` and returns what its activity saw.
fn initiate_and_capture(middlewares: Vec<HandlerFunc>) -> ValueMap {
    let seen: Arc<Mutex<Option<ValueMap>>> = Arc::new(Mutex::new(None));
    let sink = Arc::clone(&seen);
    let mut engine = OctopusLiveEngine::new("");
    engine.register_activity(
        "See",
        move |in_map: &ValueMap| -> Result<ValueMap, String> {
            *sink.lock().unwrap() = Some(in_map.clone());
            Ok(ValueMap::new())
        },
    );
    engine
        .register_blueprint(WorkflowBlueprint {
            workflow_name: "inj".to_string(),
            version: "1.0.0".to_string(),
            steps: vec![WorkflowStep {
                id: "see".to_string(),
                activity: "See".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    for mw in middlewares {
        engine.add_middleware(mw);
    }
    let mut router = Router::new();
    engine.mount_routes(&mut router);

    let w = router.serve_http(
        HttpRequest::new("POST", "/api/v1.0.0/inj/initiate")
            .with_header("Content-Type", "application/json")
            .with_body(BODY.as_bytes().to_vec()),
    );
    assert_eq!(w.code, 202, "{}", w.body_string());

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(m) = seen.lock().unwrap().clone() {
            return m;
        }
        assert!(Instant::now() < deadline, "the activity never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn str_of<'a>(m: &'a ValueMap, k: &str) -> Option<&'a str> {
    m.get(k).and_then(|v| v.as_str())
}

fn assert_no_client_reserved_keys(m: &ValueMap) {
    assert!(
        m.get("_injected_role").map(|v| v.is_null()).unwrap_or(true),
        "client-supplied _injected_role reached the activity: {:?}",
        m.get("_injected_role")
    );
    assert!(
        m.get("_auth_claims").map(|v| v.is_null()).unwrap_or(true),
        "client-supplied _auth_claims reached the activity: {:?}",
        m.get("_auth_claims")
    );
}

#[test]
fn test_initiate_middleware_values_win() {
    let m = initiate_and_capture(vec![inject_user("alice")]);
    // D33: injected under `_injected_*` only; the body's user_id stays its own.
    assert_eq!(str_of(&m, "user_id"), Some("mallory"));
    assert_eq!(str_of(&m, "_injected_user_id"), Some("alice"));
    assert_no_client_reserved_keys(&m);
}

#[test]
fn test_initiate_strips_reserved_keys_without_middleware() {
    let m = initiate_and_capture(Vec::new());
    assert_eq!(str_of(&m, "user_id"), Some("mallory"));
    assert!(m
        .get("_injected_user_id")
        .map(|v| v.is_null())
        .unwrap_or(true));
    assert_no_client_reserved_keys(&m);
}
