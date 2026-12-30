//! D47: on a declared route, `?raw=1` answers with the job's data and step
//! traces only for a caller the tooling rule lets in. Anyone else gets the
//! route's normal answer, as without `?raw`.

use octopus_live_engine::domain::models::{
    APIEndpointConfig, EngineOptions, ToolingAccess, WorkflowBlueprint, WorkflowStep,
};
use octopus_live_engine::{vmap, HttpRequest, OctopusLiveEngine, Router, Value, ValueMap};

const REMOTE: &str = "203.0.113.5:4000";
const LOCAL: &str = "127.0.0.1:4000";

fn router(api_key: &str, opts: EngineOptions) -> Router {
    let mut engine = OctopusLiveEngine::new(api_key);
    engine.set_options(opts);
    engine.register_activity("Reserve", |_: &ValueMap| -> Result<ValueMap, String> {
        Ok(vmap! { "reservation_id" => "res-1", "stock_left" => 7 })
    });
    engine.register_activity("Confirm", |_: &ValueMap| -> Result<ValueMap, String> {
        Ok(vmap! { "order_id" => "o-1" })
    });
    let steps = vec![
        WorkflowStep {
            id: "reserve".to_string(),
            activity: "Reserve".to_string(),
            ..Default::default()
        },
        WorkflowStep {
            id: "confirm".to_string(),
            activity: "Confirm".to_string(),
            is_output: true,
            ..Default::default()
        },
    ];
    engine
        .register_blueprint(WorkflowBlueprint {
            workflow_name: "orders".to_string(),
            version: "1.0.0".to_string(),
            steps: steps.clone(),
            api: vec![APIEndpointConfig {
                route: "/api/orders".to_string(),
                method: "POST".to_string(),
                steps,
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    let mut router = Router::new();
    engine.mount_routes(&mut router);
    router
}

fn post(r: &Router, from: &str, headers: &[(&str, &str)]) -> Value {
    let mut req = HttpRequest::new("POST", "/api/orders?raw=1")
        .with_remote_addr(from)
        .with_header("Content-Type", "application/json")
        .with_body(b"{}".to_vec());
    for (k, v) in headers {
        req = req.with_header(k, v);
    }
    let w = r.serve_http(req);
    assert_eq!(w.code, 200, "{}", w.body_string());
    w.json().unwrap()
}

fn is_raw(answer: &Value) -> bool {
    answer.get("traces").is_some()
}

#[test]
fn a_caller_the_tooling_rule_refuses_gets_the_normal_answer() {
    let r = router("", EngineOptions::default());
    let answer = post(&r, REMOTE, &[]);
    assert!(!is_raw(&answer), "{}", answer.to_json_string());
    assert_eq!(answer.get("order_id").and_then(|v| v.as_str()), Some("o-1"));
    let text = answer.to_json_string();
    assert!(!text.contains("stock_left"), "{text}");
    assert!(!text.contains("res-1"), "{text}");
}

#[test]
fn a_caller_the_tooling_rule_lets_in_gets_the_raw_answer() {
    // From this machine, by default.
    let r = router("", EngineOptions::default());
    assert!(is_raw(&post(&r, LOCAL, &[])));

    // With an engine key, the caller that carries it.
    let r = router("k", EngineOptions::default());
    assert!(is_raw(&post(&r, REMOTE, &[("X-API-Key", "k")])));

    // Open tooling, from anywhere.
    let r = router(
        "",
        EngineOptions {
            tooling: ToolingAccess::Open,
            ..Default::default()
        },
    );
    assert!(is_raw(&post(&r, REMOTE, &[])));
}

#[test]
fn with_the_tooling_disabled_no_one_gets_the_raw_answer() {
    let r = router(
        "",
        EngineOptions {
            tooling: ToolingAccess::Disabled,
            ..Default::default()
        },
    );
    assert!(!is_raw(&post(&r, LOCAL, &[])));
}

#[test]
fn a_tooling_authorizer_decides_the_raw_answer() {
    let build = |allow: bool| {
        let mut engine = OctopusLiveEngine::new("");
        engine.register_activity("Reserve", |_: &ValueMap| -> Result<ValueMap, String> {
            Ok(vmap! { "stock_left" => 7 })
        });
        engine.set_tooling_authorizer(move |_c| allow);
        let step = WorkflowStep {
            id: "reserve".to_string(),
            activity: "Reserve".to_string(),
            is_output: true,
            ..Default::default()
        };
        engine
            .register_blueprint(WorkflowBlueprint {
                workflow_name: "orders".to_string(),
                version: "1.0.0".to_string(),
                steps: vec![step.clone()],
                api: vec![APIEndpointConfig {
                    route: "/api/orders".to_string(),
                    method: "POST".to_string(),
                    steps: vec![step],
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
        let mut router = Router::new();
        engine.mount_routes(&mut router);
        router
    };
    assert!(is_raw(&post(&build(true), REMOTE, &[])));
    assert!(!is_raw(&post(&build(false), LOCAL, &[])));
}
