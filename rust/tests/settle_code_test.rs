//! D29: a `settle` step's `status_code` is what a declared route answers, a
//! `204` goes out with no body, and the job lists report the code each job
//! was answered with, and the step that settled it.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use octopus_live_engine::{HttpRequest, OctopusLiveEngine, Router, Value, ValueMap};

const ORDERS: &str = r#"
workflow_name: orders
version: "1.0.0"
api:
  - route: /api/v1/orders
    method: POST
    status_code: 201
    steps:
      - id: check_total
        condition:
          field: total
          operator: less_than_or_equal
          value: 0
          then_steps:
            - id: mark
              activity: Mark
              is_output: true
            - id: finish_zero_order
              settle: true
              status_code: 200
      - id: charge
        activity: Charge
        is_output: true
  - route: /api/v1/orders/cancel
    method: POST
    steps:
      - id: cancel
        activity: Mark
      - id: cancelled
        settle: true
        status_code: 204
  - route: /api/v1/orders/fail
    method: POST
    steps:
      - id: explode
        activity: Explode
"#;

fn router() -> Router {
    let mut engine = OctopusLiveEngine::new("");
    engine.register_blueprint_yaml(ORDERS).unwrap();
    engine.register_activity("Mark", |_: &ValueMap| -> Result<ValueMap, String> {
        let mut out = ValueMap::new();
        out.insert("marked".into(), Value::Bool(true));
        Ok(out)
    });
    engine.register_activity("Charge", |_: &ValueMap| -> Result<ValueMap, String> {
        let mut out = ValueMap::new();
        out.insert("charged".into(), Value::Bool(true));
        Ok(out)
    });
    engine.register_activity("Explode", |_: &ValueMap| -> Result<ValueMap, String> {
        Err("boom".to_string())
    });
    let mut router = Router::new();
    engine.mount_routes(&mut router);
    router
}

fn post(router: &Router, path: &str, body: &str) -> octopus_live_engine::HttpResponse {
    router.serve_http(
        HttpRequest::new("POST", path)
            .with_header("Content-Type", "application/json")
            .with_body(body.as_bytes().to_vec()),
    )
}

/// The job's item in `/api/jobs` and `/api/visualizer/jobs`; both must agree.
fn listed(router: &Router, job_id: &str) -> Value {
    let mut found = Vec::new();
    for path in ["/api/jobs", "/api/visualizer/jobs"] {
        let w = router.serve_http(HttpRequest::new("GET", path));
        assert_eq!(w.code, 200, "{}: {}", path, w.body_string());
        let items = w.json().unwrap();
        let item = items
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i.get("job_id").and_then(|v| v.as_str()) == Some(job_id))
            .cloned()
            .unwrap_or_else(|| panic!("{} doesn't list {}", path, job_id));
        found.push(item);
    }
    assert_eq!(found[0], found[1]);
    found.remove(0)
}

fn code_of(item: &Value) -> Option<i64> {
    item.get("status_code").and_then(|v| v.as_i64())
}

#[test]
fn a_settled_order_answers_with_the_settle_code_and_is_listed_so() {
    let r = router();

    let w = post(&r, "/api/v1/orders", r#"{"total":0}"#);
    assert_eq!(w.code, 200, "{}", w.body_string());
    assert_eq!(w.json().unwrap().get("marked"), Some(&Value::Bool(true)));
    let item = listed(&r, &w.header("X-Job-ID"));
    assert_eq!(code_of(&item), Some(200));
    assert_eq!(
        item.get("status").and_then(|v| v.as_str()),
        Some("COMPLETED")
    );
    assert_eq!(
        item.get("settled_by").and_then(|v| v.as_str()),
        Some("finish_zero_order")
    );

    // A placed order: the route's 201, listed as 201 rather than 200.
    let w = post(&r, "/api/v1/orders", r#"{"total":10}"#);
    assert_eq!(w.code, 201, "{}", w.body_string());
    let item = listed(&r, &w.header("X-Job-ID"));
    assert_eq!(code_of(&item), Some(201));
    assert_eq!(item.get("settled_by"), Some(&Value::Null));

    // `?raw=1` answers with the same code.
    let w = post(&r, "/api/v1/orders?raw=1", r#"{"total":0}"#);
    assert_eq!(w.code, 200, "{}", w.body_string());
}

#[test]
fn a_204_settle_answers_with_no_body() {
    let r = router();
    let w = post(&r, "/api/v1/orders/cancel", "{}");
    assert_eq!(w.code, 204);
    assert!(w.body.is_empty(), "a 204 had a body: {}", w.body_string());
    assert_eq!(w.header("Content-Type"), "");
    let item = listed(&r, &w.header("X-Job-ID"));
    assert_eq!(code_of(&item), Some(204));
    assert_eq!(
        item.get("settled_by").and_then(|v| v.as_str()),
        Some("cancelled")
    );
}

#[test]
fn a_failed_job_is_listed_with_the_code_it_was_answered_with() {
    let r = router();
    let w = post(&r, "/api/v1/orders/fail", "{}");
    assert_eq!(w.code, 500, "{}", w.body_string());
    let item = listed(&r, &w.header("X-Job-ID"));
    assert_eq!(code_of(&item), Some(500));
    assert_eq!(item.get("status").and_then(|v| v.as_str()), Some("FAILED"));
}

#[test]
fn a_204_over_the_wire_has_no_body_and_no_content_length() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let _ = router().serve(listener);
    });

    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write!(
        stream,
        "POST /api/v1/orders/cancel HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
        addr
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();

    let (head, body) = answer.split_once("\r\n\r\n").expect("a full answer");
    assert!(head.starts_with("HTTP/1.1 204 No Content"), "{}", head);
    let lower = head.to_ascii_lowercase();
    assert!(!lower.contains("content-length"), "{}", head);
    assert!(!lower.contains("content-type"), "{}", head);
    assert!(body.is_empty(), "a 204 had a body: {:?}", body);
}
