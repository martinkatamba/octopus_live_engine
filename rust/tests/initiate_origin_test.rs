//! A job started by `POST /initiate` records its route, method and client,
//! as a declared route's job does, from start to finish.

use std::time::{Duration, Instant};

use octopus_live_engine::domain::models::{ExecutionStatus, WorkflowBlueprint, WorkflowStep};
use octopus_live_engine::{vmap, HttpRequest, OctopusLiveEngine, ValueMap};

#[test]
fn test_initiate_records_route_method_and_client() {
    let mut engine = OctopusLiveEngine::new("");
    engine.register_activity("Hello", |_in: &ValueMap| -> Result<ValueMap, String> {
        Ok(vmap! { "hello" => "world" })
    });
    engine
        .register_blueprint(WorkflowBlueprint {
            workflow_name: "origin".to_string(),
            version: "1.0.0".to_string(),
            steps: vec![WorkflowStep {
                id: "hello".to_string(),
                activity: "Hello".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    let r = engine.get_router();
    let path = "/api/v1.0.0/origin/initiate";
    let w = r.serve_http(
        HttpRequest::new("POST", path)
            .with_body("{}")
            .with_remote_addr("127.0.0.1:50000"),
    );
    assert_eq!(w.code, 202, "{}", w.body_string());
    let job_id = w.header("X-Job-ID");

    // Right away, and once the run has finished.
    let st = engine.get_execution_state(&job_id).unwrap();
    assert_eq!((st.route.as_str(), st.method.as_str()), (path, "POST"));
    assert_eq!(st.client_host, "127.0.0.1");

    let deadline = Instant::now() + Duration::from_secs(3);
    let st = loop {
        let st = engine.get_execution_state(&job_id).unwrap();
        if st.status != ExecutionStatus::Running || Instant::now() > deadline {
            break st;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(st.status, ExecutionStatus::Completed);
    assert_eq!((st.route.as_str(), st.method.as_str()), (path, "POST"));
    assert_eq!(st.client_host, "127.0.0.1");
    // It records the 202 the request was answered with (D29).
    assert_eq!(st.status_code, Some(202));
}

#[test]
fn test_initiate_from_code_records_no_route() {
    let mut engine = OctopusLiveEngine::new("");
    engine.register_activity("Hello", |_in: &ValueMap| -> Result<ValueMap, String> {
        Ok(ValueMap::new())
    });
    engine
        .register_blueprint(WorkflowBlueprint {
            workflow_name: "plain".to_string(),
            version: "1.0.0".to_string(),
            steps: vec![WorkflowStep {
                id: "hello".to_string(),
                activity: "Hello".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    let st = engine.initiate_async("plain", ValueMap::new()).unwrap();
    assert_eq!((st.route.as_str(), st.method.as_str()), ("", ""));
}
