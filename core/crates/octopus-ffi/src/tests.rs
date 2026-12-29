//! The C ABI used the way a host uses it: through the exported functions,
//! with `extern "C"` callbacks and NUL-terminated strings.

use std::ffi::{c_void, CString};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use octopus_core::json::{parse, Value};

const BLUEPRINT: &str = r#"
workflow_name: greet
version: "1.0.0"
middlewares:
  - name: ApiKeyAuthMiddleware
    config:
      api_keys: [k1]
api:
  - route: /api/greet/{name}
    method: GET
    steps:
      - id: hello
        activity: Hello
        is_output: true
steps:
  - id: hello
    activity: Hello
    is_output: true
"#;

/// Refused at registration: the rule does not parse.
const BAD_RULE: &str = "workflow_name: bad\nsteps:\n  - id: a\n    activity: A\n    condition:\n      rule: \"amount >>> 5 orr\"\n";

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn take(buf: OctopusBuf) -> String {
    let text = unsafe { String::from_utf8_lossy(std::slice::from_raw_parts(buf.ptr, buf.len)) }
        .into_owned();
    unsafe { octopus_buf_free(buf) };
    text
}

fn take_json(buf: OctopusBuf) -> Value {
    parse(&take(buf)).unwrap()
}

fn field<'a>(v: &'a Value, key: &str) -> &'a Value {
    v.as_object()
        .and_then(|m| m.get(key))
        .unwrap_or(&Value::Null)
}

fn last_error() -> Value {
    take_json(octopus_last_error())
}

/// Greets `name`; fails for "nobody". `user_data` counts the calls.
unsafe extern "C" fn hello(
    user_data: *mut c_void,
    input: *const u8,
    input_len: usize,
    out: *mut OctopusOut,
) -> i32 {
    (*(user_data as *const AtomicUsize)).fetch_add(1, Ordering::SeqCst);
    let input =
        parse(std::str::from_utf8(std::slice::from_raw_parts(input, input_len)).unwrap()).unwrap();
    let name = field(&input, "name").as_str().unwrap_or("?").to_string();
    let (status, text) = if name == "nobody" {
        (1, "no one to greet".to_string())
    } else {
        (
            OCTOPUS_OK,
            format!(r#"{{"greeting": "hi {}", "secret": "s"}}"#, name),
        )
    };
    octopus_out_write(out, text.as_ptr(), text.len());
    status
}

fn new_engine(calls: &AtomicUsize) -> *mut OctopusEngine {
    unsafe {
        let engine =
            octopus_engine_new(c(r#"{"options": {"allow_client_job_ids": true}}"#).as_ptr());
        assert!(!engine.is_null());
        assert_eq!(
            octopus_register_blueprint(engine, c(BLUEPRINT).as_ptr()),
            OCTOPUS_OK
        );
        let ud = calls as *const AtomicUsize as *mut c_void;
        assert_eq!(
            octopus_register_activity(engine, c("Hello").as_ptr(), Some(hello), ud),
            OCTOPUS_OK
        );
        engine
    }
}

#[test]
fn version_round_trips_through_a_buffer() {
    assert_eq!(take(octopus_core_version()), octopus_core::VERSION);
    assert_eq!(octopus_contract_version(), octopus_core::CONTRACT_VERSION);
    assert_eq!(take(octopus_last_error()), "");
}

#[test]
fn executes_with_a_host_activity_and_reads_the_job_back() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    unsafe {
        let mut out = OctopusBuf::from_vec(Vec::new());
        let status = octopus_execute(
            engine,
            c("greet").as_ptr(),
            c(r#"{"name": "Ada"}"#).as_ptr(),
            0,
            &mut out,
        );
        assert_eq!(status, OCTOPUS_OK);
        let state = take_json(out);
        assert_eq!(field(&state, "status").as_str(), Some("COMPLETED"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let job_id = c(field(&state, "job_id").as_str().unwrap());
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_get_state(engine, job_id.as_ptr(), 0, &mut out),
            OCTOPUS_OK
        );
        let stored = take_json(out);
        assert_eq!(
            field(field(&stored, "data"), "greeting").as_str(),
            Some("hi Ada")
        );
        let trace = &field(&stored, "traces").as_array().unwrap()[0];
        assert!(trace.get("input_payload").is_some());
        assert!(trace.get("output_payload").is_some());

        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_list_states(engine, std::ptr::null(), 10, 0, &mut out),
            OCTOPUS_OK
        );
        assert_eq!(take_json(out).as_array().map(|a| a.len()), Some(1));

        // The job lists' items (D29): the recorded code, else today's rule,
        // and the settle step that ended the job.
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_list_jobs(engine, std::ptr::null(), 10, &mut out),
            OCTOPUS_OK
        );
        let items = take_json(out);
        let item = &items.as_array().unwrap()[0];
        assert_eq!(field(item, "status").as_str(), Some("COMPLETED"));
        assert_eq!(field(item, "status_code").as_i64(), Some(200));
        assert_eq!(field(item, "settled_by"), &Value::Null);

        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_compile_diagram(engine, c("greet").as_ptr(), job_id.as_ptr(), &mut out),
            OCTOPUS_OK
        );
        assert!(field(&take_json(out), "nodes").as_array().is_some());
        octopus_engine_free(engine);
    }
}

#[test]
fn initiate_from_records_the_route_method_and_client() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    unsafe {
        let mut out = OctopusBuf::from_vec(Vec::new());
        let status = octopus_initiate_async_from(
            engine,
            c("greet").as_ptr(),
            c("/api/v1.0.0/greet/initiate").as_ptr(),
            c("POST").as_ptr(),
            c(r#"{"name": "Ada", "client_ip": "10.0.0.7"}"#).as_ptr(),
            0,
            &mut out,
        );
        assert_eq!(status, OCTOPUS_OK);
        let state = take_json(out);
        assert_eq!(
            field(&state, "route").as_str(),
            Some("/api/v1.0.0/greet/initiate")
        );
        assert_eq!(field(&state, "method").as_str(), Some("POST"));
        assert_eq!(field(&state, "client_host").as_str(), Some("10.0.0.7"));

        // The run keeps them.
        let job_id = c(field(&state, "job_id").as_str().unwrap());
        let mut stored = Value::Null;
        for _ in 0..150 {
            let mut out = OctopusBuf::from_vec(Vec::new());
            assert_eq!(
                octopus_get_state(engine, job_id.as_ptr(), 0, &mut out),
                OCTOPUS_OK
            );
            stored = take_json(out);
            if field(&stored, "status").as_str() != Some("RUNNING") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(field(&stored, "status").as_str(), Some("COMPLETED"));
        assert_eq!(
            field(&stored, "route").as_str(),
            Some("/api/v1.0.0/greet/initiate")
        );
        assert_eq!(field(&stored, "method").as_str(), Some("POST"));
        assert_eq!(field(&stored, "client_host").as_str(), Some("10.0.0.7"));

        // Null route and method: none recorded, as octopus_initiate_async.
        let mut out = OctopusBuf::from_vec(Vec::new());
        let status = octopus_initiate_async_from(
            engine,
            c("greet").as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            c(r#"{"name": "Bo"}"#).as_ptr(),
            0,
            &mut out,
        );
        assert_eq!(status, OCTOPUS_OK);
        let plain = take_json(out);
        assert!(plain
            .get("route")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty());
        std::thread::sleep(std::time::Duration::from_millis(200));
        octopus_engine_free(engine);
    }
}

#[test]
fn states_can_leave_the_trace_payloads_out() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    unsafe {
        let mut out = OctopusBuf::from_vec(Vec::new());
        let status = octopus_execute(
            engine,
            c("greet").as_ptr(),
            c(r#"{"name": "Ada"}"#).as_ptr(),
            OCTOPUS_STATE_NO_TRACE_PAYLOADS,
            &mut out,
        );
        assert_eq!(status, OCTOPUS_OK);
        let lean = take_json(out);
        assert_eq!(
            field(field(&lean, "data"), "greeting").as_str(),
            Some("hi Ada")
        );
        let trace = &field(&lean, "traces").as_array().unwrap()[0];
        assert_eq!(trace.get("step_id").and_then(|v| v.as_str()), Some("hello"));
        assert_eq!(
            trace.get("status").and_then(|v| v.as_str()),
            Some("COMPLETED")
        );
        assert!(trace.get("input_payload").is_none());
        assert!(trace.get("output_payload").is_none());

        // The stored job keeps its payloads; only what is written changes.
        let job_id = c(field(&lean, "job_id").as_str().unwrap());
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_get_state(engine, job_id.as_ptr(), 0, &mut out),
            OCTOPUS_OK
        );
        let full = take_json(out);
        let trace = &field(&full, "traces").as_array().unwrap()[0];
        assert!(trace.get("input_payload").is_some());

        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_list_states(
                engine,
                std::ptr::null(),
                10,
                OCTOPUS_STATE_NO_TRACE_PAYLOADS,
                &mut out
            ),
            OCTOPUS_OK
        );
        let listed = take_json(out);
        let trace = &field(&listed.as_array().unwrap()[0], "traces")
            .as_array()
            .unwrap()[0];
        assert!(trace.get("input_payload").is_none());

        // Bits this library doesn't know are refused.
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_get_state(engine, job_id.as_ptr(), 0x10, &mut out),
            OCTOPUS_ERR_ARGUMENT
        );
        assert!(field(&last_error(), "message")
            .as_str()
            .unwrap()
            .contains("unknown flags 0x10"));
        octopus_engine_free(engine);
    }
}

#[test]
fn failures_set_a_status_and_the_last_error() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    unsafe {
        let mut out = OctopusBuf::from_vec(Vec::new());
        let status = octopus_execute(
            engine,
            c("greet").as_ptr(),
            c(r#"{"name": "nobody"}"#).as_ptr(),
            0,
            &mut out,
        );
        assert_eq!(status, OCTOPUS_ERR_WORKFLOW);
        assert_eq!(field(&take_json(out), "status").as_str(), Some("FAILED"));
        let err = last_error();
        assert_eq!(
            field(&err, "code"),
            &Value::Int(OCTOPUS_ERR_WORKFLOW as i64)
        );
        assert!(field(&err, "message")
            .as_str()
            .unwrap()
            .contains("no one to greet"));

        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_execute(
                engine,
                c("greet").as_ptr(),
                c("{not json").as_ptr(),
                0,
                &mut out
            ),
            OCTOPUS_ERR_ARGUMENT
        );
        assert_eq!(
            field(&last_error(), "type").as_str(),
            Some("InvalidArgument")
        );
        assert_eq!(
            octopus_get_state(engine, c("nope").as_ptr(), 0, &mut out),
            OCTOPUS_ERR_NOT_FOUND
        );
        assert_eq!(
            octopus_register_blueprint(engine, c(BAD_RULE).as_ptr()),
            OCTOPUS_ERR_ENGINE
        );
        assert_eq!(
            octopus_execute(
                std::ptr::null(),
                c("greet").as_ptr(),
                std::ptr::null(),
                0,
                &mut out
            ),
            OCTOPUS_ERR_ARGUMENT
        );
        assert!(octopus_engine_new(c("[1").as_ptr()).is_null());
        octopus_engine_free(engine);
    }
}

#[test]
fn declared_routes_answer_with_the_route_output() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    unsafe {
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(octopus_declared_routes(engine, &mut out), OCTOPUS_OK);
        let routes = take_json(out);
        assert_eq!(
            field(&routes.as_array().unwrap()[0], "route").as_str(),
            Some("/api/greet/{name}")
        );
        // A route without a wait never answers 202 (D24).
        assert_eq!(
            field(&routes.as_array().unwrap()[0], "can_wait"),
            &Value::Bool(false)
        );

        let req = r#"{"payload": {"name": "Bo"}, "job_id_candidates": ["job-7"], "client_ip": "10.1.1.1"}"#;
        let mut out = OctopusBuf::from_vec(Vec::new());
        let status = octopus_call_route(
            engine,
            c("get").as_ptr(),
            c("/api/greet/{name}").as_ptr(),
            c(req).as_ptr(),
            &mut out,
        );
        assert_eq!(status, OCTOPUS_OK);
        let answer = take_json(out);
        assert_eq!(field(&answer, "status"), &Value::Int(200));
        assert_eq!(
            field(field(&answer, "headers"), "X-Job-ID").as_str(),
            Some("job-7")
        );
        assert_eq!(
            field(field(&answer, "body"), "greeting").as_str(),
            Some("hi Bo")
        );

        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_call_route(
                engine,
                c("GET").as_ptr(),
                c("/nope").as_ptr(),
                std::ptr::null(),
                &mut out
            ),
            OCTOPUS_ERR_NOT_FOUND
        );
        octopus_engine_free(engine);
    }
}

#[test]
fn middleware_and_access_decisions() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    unsafe {
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(octopus_middleware_chain(engine, &mut out), OCTOPUS_OK);
        let chain = take_json(out);
        assert_eq!(
            field(&chain.as_array().unwrap()[0], "built_in"),
            &Value::Bool(true)
        );
        // Where the link came from (D46): the blueprint and its entry.
        assert!(field(&chain.as_array().unwrap()[0], "workflow")
            .as_str()
            .is_some());
        assert_eq!(
            field(&chain.as_array().unwrap()[0], "entry"),
            &Value::Int(0)
        );

        let denied =
            r#"{"method": "GET", "path": "/api/greet/x", "headers": {"X-API-Key": "bad"}}"#;
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_middleware_before(engine, 0, c(denied).as_ptr(), &mut out),
            OCTOPUS_OK
        );
        let d = take_json(out);
        assert_eq!(field(field(&d, "respond"), "status"), &Value::Int(401));

        let allowed =
            r#"{"method": "GET", "path": "/api/greet/x", "headers": {"x-api-key": "k1"}}"#;
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_middleware_before(engine, 0, c(allowed).as_ptr(), &mut out),
            OCTOPUS_OK
        );
        assert_eq!(field(&take_json(out), "respond"), &Value::Null);
        assert_eq!(
            octopus_middleware_after(
                engine,
                0,
                c(allowed).as_ptr(),
                c(r#"{"status": 200}"#).as_ptr()
            ),
            OCTOPUS_OK
        );
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_middleware_before(engine, 9, c(allowed).as_ptr(), &mut out),
            OCTOPUS_ERR_NOT_FOUND
        );

        let mut out = OctopusBuf::from_vec(Vec::new());
        let req = r#"{"has_authorizer": false, "client_is_loopback": false}"#;
        assert_eq!(
            octopus_tooling_decision(engine, c(req).as_ptr(), &mut out),
            OCTOPUS_OK
        );
        assert_eq!(field(&take_json(out), "decision").as_str(), Some("deny"));
        assert!(octopus_api_key_allows(
            engine,
            std::ptr::null(),
            std::ptr::null()
        ));

        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_visualizer_html(c("/api").as_ptr(), c("").as_ptr(), &mut out),
            OCTOPUS_OK
        );
        assert!(take(out).contains("<html"));
        octopus_engine_free(engine);
    }
}

/// Counts events; `user_data` is an `AtomicUsize`.
unsafe extern "C" fn count_event(user_data: *mut c_void, _event: *const u8, _len: usize) {
    (*(user_data as *const AtomicUsize)).fetch_add(1, Ordering::SeqCst);
}

#[test]
fn live_events_reach_a_subscriber() {
    let calls = AtomicUsize::new(0);
    let events = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    unsafe {
        let job = r#"{"name": "Ev", "job_id": "job-ev"}"#;
        let id = octopus_subscribe_events(
            engine,
            c("job-ev").as_ptr(),
            Some(count_event),
            &events as *const AtomicUsize as *mut c_void,
        );
        assert!(id > 0);
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_execute(engine, c("greet").as_ptr(), c(job).as_ptr(), 0, &mut out),
            OCTOPUS_OK
        );
        let state = take_json(out);
        assert_eq!(field(&state, "job_id").as_str(), Some("job-ev"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while events.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(events.load(Ordering::SeqCst) > 0);
        octopus_unsubscribe(engine, id);
        octopus_engine_free(engine);
    }
}

/// A host registry: answers for "Shout" only and counts the calls.
/// A slow subscriber: each event takes a while, so more queue up behind it.
/// `engine` and `id` let the callback end its own subscription.
#[derive(Default)]
struct SlowSubscriber {
    events: AtomicUsize,
    in_callback: std::sync::atomic::AtomicBool,
    engine: std::sync::atomic::AtomicPtr<OctopusEngine>,
    id: std::sync::atomic::AtomicU64,
    unsubscribe_on_first: bool,
}

unsafe extern "C" fn slow_event(user_data: *mut c_void, _event: *const u8, _len: usize) {
    let sub = &*(user_data as *const SlowSubscriber);
    sub.in_callback.store(true, Ordering::SeqCst);
    let n = sub.events.fetch_add(1, Ordering::SeqCst) + 1;
    if sub.unsubscribe_on_first && n == 1 {
        // Returns at once from the callback's own thread.
        octopus_unsubscribe(
            sub.engine.load(Ordering::SeqCst),
            sub.id.load(Ordering::SeqCst),
        );
    }
    std::thread::sleep(std::time::Duration::from_millis(30));
    sub.in_callback.store(false, Ordering::SeqCst);
}

/// Subscribes `sub` to job `job` and runs it.
unsafe fn subscribe_and_run(
    engine: *mut OctopusEngine,
    sub: *const SlowSubscriber,
    job: &str,
) -> u64 {
    (*sub).engine.store(engine, Ordering::SeqCst);
    let id = octopus_subscribe_events(
        engine,
        c(job).as_ptr(),
        Some(slow_event),
        sub as *mut c_void,
    );
    assert!(id > 0);
    (*sub).id.store(id, Ordering::SeqCst);
    let input = format!(r#"{{"name": "Ev", "job_id": "{}"}}"#, job);
    let mut out = OctopusBuf::from_vec(Vec::new());
    assert_eq!(
        octopus_execute(engine, c("greet").as_ptr(), c(&input).as_ptr(), 0, &mut out),
        OCTOPUS_OK
    );
    take(out);
    id
}

fn wait_for_an_event(sub: &SlowSubscriber) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while sub.events.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(sub.events.load(Ordering::SeqCst) > 0);
}

#[test]
fn no_event_arrives_after_unsubscribe_returns() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    // On the heap, and freed right after unsubscribing, as a host would.
    let sub = Box::into_raw(Box::<SlowSubscriber>::default());
    unsafe {
        let id = subscribe_and_run(engine, sub, "job-slow");
        wait_for_an_event(&*sub);
        octopus_unsubscribe(engine, id);
        assert!(!(*sub).in_callback.load(Ordering::SeqCst));
        let seen = (*sub).events.load(Ordering::SeqCst);
        // A run sends several events; the slow callback has had one or two.
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!((*sub).events.load(Ordering::SeqCst), seen);
        drop(Box::from_raw(sub));
        octopus_unsubscribe(engine, id); // a second time does nothing
        octopus_engine_free(engine);
    }
}

#[test]
fn the_callback_can_end_its_own_subscription() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    let sub = SlowSubscriber {
        unsubscribe_on_first: true,
        ..Default::default()
    };
    unsafe {
        subscribe_and_run(engine, &sub, "job-self");
        wait_for_an_event(&sub);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(sub.events.load(Ordering::SeqCst), 1);
        octopus_engine_free(engine);
    }
}

#[test]
fn freeing_the_engine_ends_its_subscriptions() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    let sub = Box::into_raw(Box::<SlowSubscriber>::default());
    unsafe {
        subscribe_and_run(engine, sub, "job-free");
        wait_for_an_event(&*sub);
        octopus_engine_free(engine);
        assert!(!(*sub).in_callback.load(Ordering::SeqCst));
        let seen = (*sub).events.load(Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!((*sub).events.load(Ordering::SeqCst), seen);
        drop(Box::from_raw(sub));
    }
}

unsafe extern "C" fn resolve(
    user_data: *mut c_void,
    name: *const u8,
    name_len: usize,
    input: *const u8,
    input_len: usize,
    out: *mut OctopusOut,
) -> i32 {
    (*(user_data as *const AtomicUsize)).fetch_add(1, Ordering::SeqCst);
    let name = std::str::from_utf8(std::slice::from_raw_parts(name, name_len)).unwrap();
    let input =
        parse(std::str::from_utf8(std::slice::from_raw_parts(input, input_len)).unwrap()).unwrap();
    let (status, text) = if name == "Shout" {
        let who = field(&input, "name").as_str().unwrap_or("?").to_uppercase();
        (OCTOPUS_OK, format!(r#"{{"shout": "{}!"}}"#, who))
    } else {
        (1, format!("no activity {}", name))
    };
    octopus_out_write(out, text.as_ptr(), text.len());
    status
}

unsafe extern "C" fn knows_shout(
    _user_data: *mut c_void,
    name: *const u8,
    name_len: usize,
) -> bool {
    std::slice::from_raw_parts(name, name_len) == b"Shout"
}

const SHOUT: &str = "workflow_name: shout\nversion: \"1.0.0\"\nsteps:\n  - id: hello\n    activity: Hello\n  - id: shout\n    activity: Shout\n";

#[test]
fn a_resolver_runs_the_hosts_activities() {
    let calls = AtomicUsize::new(0);
    let resolved = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    unsafe {
        assert_eq!(
            octopus_register_blueprint(engine, c(SHOUT).as_ptr()),
            OCTOPUS_OK
        );
        let ud = &resolved as *const AtomicUsize as *mut c_void;
        assert_eq!(
            octopus_set_activity_resolver(engine, Some(resolve), Some(knows_shout), ud),
            OCTOPUS_OK
        );
        let mut out = OctopusBuf::from_vec(Vec::new());
        let status = octopus_execute(
            engine,
            c("shout").as_ptr(),
            c(r#"{"name": "ada"}"#).as_ptr(),
            0,
            &mut out,
        );
        assert_eq!(status, OCTOPUS_OK, "{:?}", last_error());
        let state = take_json(out);
        // Hello is registered by name and still runs as such.
        assert_eq!(
            field(field(&state, "data"), "greeting").as_str(),
            Some("hi ada")
        );
        assert_eq!(field(field(&state, "data"), "shout").as_str(), Some("ADA!"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(resolved.load(Ordering::SeqCst), 1);

        // Without a resolver, Shout is unknown again.
        assert_eq!(
            octopus_set_activity_resolver(engine, None, None, std::ptr::null_mut()),
            OCTOPUS_OK
        );
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_execute(
                engine,
                c("shout").as_ptr(),
                c(r#"{"name": "ada"}"#).as_ptr(),
                0,
                &mut out
            ),
            OCTOPUS_ERR_WORKFLOW
        );
        take(out);
        octopus_engine_free(engine);
    }
}

#[test]
fn executes_a_declared_endpoint_and_saves_states() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    unsafe {
        let mut out = OctopusBuf::from_vec(Vec::new());
        let status = octopus_execute_endpoint(
            engine,
            c("greet").as_ptr(),
            0,
            c("/api/greet/{name}").as_ptr(),
            c("GET").as_ptr(),
            c(r#"{"name": "Ada"}"#).as_ptr(),
            0,
            &mut out,
        );
        assert_eq!(status, OCTOPUS_OK, "{:?}", last_error());
        let mut state = take_json(out);
        assert_eq!(field(&state, "route").as_str(), Some("/api/greet/{name}"));
        assert_eq!(field(&state, "method").as_str(), Some("GET"));
        assert_eq!(
            field(field(&state, "data"), "greeting").as_str(),
            Some("hi Ada")
        );

        // No such endpoint.
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_execute_endpoint(
                engine,
                c("greet").as_ptr(),
                7,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                &mut out
            ),
            OCTOPUS_ERR_NOT_FOUND
        );

        // A host records what it learned after the run, as the SDKs' routes do.
        if let Value::Object(m) = &mut state {
            m.insert("duration_ms".to_string(), Value::Float(12.5));
        }
        let job_id = c(field(&state, "job_id").as_str().unwrap());
        assert_eq!(
            octopus_save_state(engine, c(&state.to_json_string()).as_ptr()),
            OCTOPUS_OK
        );
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_get_state(engine, job_id.as_ptr(), 0, &mut out),
            OCTOPUS_OK
        );
        assert_eq!(field(&take_json(out), "duration_ms"), &Value::Float(12.5));
        assert_eq!(
            octopus_save_state(engine, c("[1, 2]").as_ptr()),
            OCTOPUS_ERR_ARGUMENT
        );
        octopus_engine_free(engine);
    }
}

#[test]
fn a_middleware_of_its_own_with_its_exceptions() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    unsafe {
        let cfg = r#"{"name": "ApiKeyAuthMiddleware", "config": {"api_keys": ["k2"]},
            "excludes": ["/health"],
            "exceptions": [{"exception": "InvalidApiKeyException", "code": 403, "message": "go away"}]}"#;
        let mut mw: *mut OctopusMiddleware = std::ptr::null_mut();
        assert_eq!(
            octopus_middleware_new(engine, c(cfg).as_ptr(), &mut mw),
            OCTOPUS_OK
        );
        assert!(!mw.is_null());
        // The middleware keeps what it needs; it outlives the engine.
        octopus_engine_free(engine);

        let denied = r#"{"method": "POST", "path": "/api/x", "headers": {"X-API-Key": "k1"}}"#;
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_middleware_run_before(mw, c(denied).as_ptr(), &mut out),
            OCTOPUS_OK
        );
        let respond = field(&take_json(out), "respond").clone();
        assert_eq!(field(&respond, "status"), &Value::Int(403));
        assert!(field(&respond, "body")
            .as_str()
            .unwrap()
            .contains("go away"));

        for allowed in [
            r#"{"method": "POST", "path": "/api/x", "headers": {"x-api-key": "k2"}}"#,
            r#"{"method": "GET", "path": "/health"}"#,
        ] {
            let mut out = OctopusBuf::from_vec(Vec::new());
            assert_eq!(
                octopus_middleware_run_before(mw, c(allowed).as_ptr(), &mut out),
                OCTOPUS_OK
            );
            assert_eq!(field(&take_json(out), "respond"), &Value::Null);
            assert_eq!(
                octopus_middleware_run_after(
                    mw,
                    c(allowed).as_ptr(),
                    c(r#"{"status": 200, "body": "{}"}"#).as_ptr()
                ),
                OCTOPUS_OK
            );
        }
        octopus_middleware_free(mw);
        octopus_middleware_free(std::ptr::null_mut());
    }
}

#[test]
fn unknown_middlewares_and_bad_configs_are_refused() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    unsafe {
        let mut mw: *mut OctopusMiddleware = std::ptr::null_mut();
        assert_eq!(
            octopus_middleware_new(engine, c(r#"{"name": "MyOwn"}"#).as_ptr(), &mut mw),
            OCTOPUS_ERR_NOT_FOUND
        );
        assert!(mw.is_null());
        assert_eq!(
            octopus_middleware_new(engine, c("[1]").as_ptr(), &mut mw),
            OCTOPUS_ERR_ARGUMENT
        );
        assert_eq!(
            octopus_middleware_new(engine, c(r#"{"name": "x"}"#).as_ptr(), std::ptr::null_mut()),
            OCTOPUS_ERR_ARGUMENT
        );
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_middleware_run_before(std::ptr::null(), c("{}").as_ptr(), &mut out),
            OCTOPUS_ERR_ARGUMENT
        );
        octopus_engine_free(engine);
    }
}

#[test]
fn the_client_ip_trusts_only_the_configured_proxies() {
    unsafe {
        let engine =
            octopus_engine_new(c(r#"{"options": {"trusted_proxies": ["10.0.0.0/8"]}}"#).as_ptr());
        let ip = |peer: &str, xff: &str| {
            let mut out = OctopusBuf::from_vec(Vec::new());
            assert_eq!(
                octopus_client_ip(
                    engine,
                    c(peer).as_ptr(),
                    c(xff).as_ptr(),
                    std::ptr::null(),
                    &mut out
                ),
                OCTOPUS_OK
            );
            take(out)
        };
        assert_eq!(ip("10.1.1.1", "1.2.3.4"), "1.2.3.4");
        assert_eq!(ip("203.0.113.5", "1.2.3.4"), "203.0.113.5");
        assert_eq!(ip("", ""), "127.0.0.1");
        octopus_engine_free(engine);
    }
}

#[test]
fn diagrams_of_an_endpoint_and_the_page_in_the_hosts_language() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    unsafe {
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_compile_endpoint_diagram(
                engine,
                c("greet").as_ptr(),
                std::ptr::null(),
                c("/api/greet/{name}").as_ptr(),
                c("GET").as_ptr(),
                &mut out
            ),
            OCTOPUS_OK
        );
        let graph = take_json(out);
        assert!(!field(&graph, "nodes").as_array().unwrap().is_empty());

        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_compile_endpoint_diagram(
                engine,
                c("nope").as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                &mut out
            ),
            OCTOPUS_ERR_NOT_FOUND
        );

        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_visualizer_page(
                c("/api").as_ptr(),
                c("greet").as_ptr(),
                c("C#").as_ptr(),
                &mut out
            ),
            OCTOPUS_OK
        );
        let html = take(out);
        assert!(
            html.contains("C# Activity Implementation") && !html.contains("{{ACTIVITY_LANGUAGE}}")
        );
        octopus_engine_free(engine);
    }
}

#[test]
fn a_blueprints_middleware_by_index() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    unsafe {
        let mut mw: *mut OctopusMiddleware = std::ptr::null_mut();
        assert_eq!(
            octopus_blueprint_middleware_new(engine, c("greet").as_ptr(), 0, &mut mw),
            OCTOPUS_OK
        );
        let denied = r#"{"method": "GET", "path": "/api/greet/x", "headers": {"X-API-Key": "k2"}}"#;
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_middleware_run_before(mw, c(denied).as_ptr(), &mut out),
            OCTOPUS_OK
        );
        assert_eq!(
            field(field(&take_json(out), "respond"), "status"),
            &Value::Int(401)
        );
        octopus_middleware_free(mw);

        let mut mw: *mut OctopusMiddleware = std::ptr::null_mut();
        for (wf, i) in [("greet", 1), ("nope", 0)] {
            assert_eq!(
                octopus_blueprint_middleware_new(engine, c(wf).as_ptr(), i, &mut mw),
                OCTOPUS_ERR_NOT_FOUND
            );
            assert!(mw.is_null());
        }
        octopus_engine_free(engine);
    }
}

#[test]
fn a_run_returns_its_unmasked_output_and_stores_it_masked() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    unsafe {
        let masked = "workflow_name: tokens\nversion: \"1.0.0\"\nmasking:\n  fields: [secret]\nsteps:\n  - id: hello\n    activity: Hello\n    is_output: true\n";
        assert_eq!(
            octopus_register_blueprint(engine, c(masked).as_ptr()),
            OCTOPUS_OK
        );
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_execute(
                engine,
                c("tokens").as_ptr(),
                c(r#"{"name": "Ada", "job_id": "job-mask"}"#).as_ptr(),
                0,
                &mut out
            ),
            OCTOPUS_OK
        );
        let state = take_json(out);
        assert_eq!(
            field(field(&state, "route_output"), "secret").as_str(),
            Some("s")
        );
        assert_ne!(
            field(field(&state, "output_data"), "secret").as_str(),
            Some("s")
        );

        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_get_state(engine, c("job-mask").as_ptr(), 0, &mut out),
            OCTOPUS_OK
        );
        let stored = take_json(out);
        assert_eq!(field(&stored, "route_output"), &Value::Null);
        octopus_engine_free(engine);
    }
}

/// A host's state store: states by job ID, as JSON text, and the events it got.
#[derive(Default)]
struct HostStore {
    states: std::sync::Mutex<Vec<(String, String)>>,
    events: AtomicUsize,
}

unsafe fn host_store<'a>(user_data: *mut c_void) -> &'a HostStore {
    &*(user_data as *const HostStore)
}

unsafe fn utf8<'a>(p: *const u8, len: usize) -> &'a str {
    std::str::from_utf8(std::slice::from_raw_parts(p, len)).unwrap()
}

unsafe extern "C" fn store_save(
    ud: *mut c_void,
    state: *const u8,
    len: usize,
    out: *mut OctopusOut,
) -> i32 {
    let text = utf8(state, len).to_string();
    let job = field(&parse(&text).unwrap(), "job_id")
        .as_str()
        .unwrap_or("")
        .to_string();
    if job == "refused" {
        let msg = "the store is read-only for this job";
        octopus_out_write(out, msg.as_ptr(), msg.len());
        return 1;
    }
    let mut states = host_store(ud).states.lock().unwrap();
    states.retain(|(id, _)| *id != job);
    states.push((job, text));
    OCTOPUS_OK
}

unsafe extern "C" fn store_get(
    ud: *mut c_void,
    job: *const u8,
    len: usize,
    out: *mut OctopusOut,
) -> i32 {
    let job = utf8(job, len);
    let states = host_store(ud).states.lock().unwrap();
    let text = states
        .iter()
        .find(|(id, _)| id == job)
        .map(|(_, s)| s.as_str())
        .unwrap_or("null");
    octopus_out_write(out, text.as_ptr(), text.len());
    OCTOPUS_OK
}

unsafe extern "C" fn store_list(
    ud: *mut c_void,
    wf: *const u8,
    len: usize,
    limit: usize,
    out: *mut OctopusOut,
) -> i32 {
    let wf = utf8(wf, len);
    let states = host_store(ud).states.lock().unwrap();
    let items: Vec<&str> = states
        .iter()
        .map(|(_, s)| s.as_str())
        .filter(|s| {
            wf.is_empty() || field(&parse(s).unwrap(), "workflow_name").as_str() == Some(wf)
        })
        .take(limit)
        .collect();
    let text = format!("[{}]", items.join(","));
    octopus_out_write(out, text.as_ptr(), text.len());
    OCTOPUS_OK
}

unsafe extern "C" fn store_publish(
    ud: *mut c_void,
    _job: *const u8,
    _job_len: usize,
    event: *const u8,
    len: usize,
    _out: *mut OctopusOut,
) -> i32 {
    assert!(field(&parse(utf8(event, len)).unwrap(), "event")
        .as_str()
        .is_some());
    host_store(ud).events.fetch_add(1, Ordering::SeqCst);
    OCTOPUS_OK
}

unsafe fn run_greet(engine: *mut OctopusEngine, input: &str) -> (i32, Value) {
    let mut out = OctopusBuf::from_vec(Vec::new());
    let status = octopus_execute(engine, c("greet").as_ptr(), c(input).as_ptr(), 0, &mut out);
    let text = take(out);
    (
        status,
        if text.is_empty() {
            Value::Null
        } else {
            parse(&text).unwrap()
        },
    )
}

#[test]
fn the_hosts_state_store_keeps_the_jobs() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    let store = HostStore::default();
    let callbacks = OctopusStateStore {
        save: Some(store_save),
        get: Some(store_get),
        list: Some(store_list),
        publish: Some(store_publish),
    };
    unsafe {
        let ud = &store as *const HostStore as *mut c_void;
        assert_eq!(
            octopus_set_host_state_store(engine, &callbacks, ud),
            OCTOPUS_OK
        );

        let (status, state) = run_greet(engine, r#"{"name": "ada", "job_id": "j1"}"#);
        assert_eq!(status, OCTOPUS_OK, "{:?}", last_error());
        assert_eq!(field(&state, "status").as_str(), Some("COMPLETED"));
        {
            let states = store.states.lock().unwrap();
            assert_eq!(states.len(), 1);
            assert_eq!(states[0].0, "j1");
            assert!(states[0].1.contains("COMPLETED"));
        }
        assert!(store.events.load(Ordering::SeqCst) > 0);

        // The core reads its jobs back from the host.
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_get_state(engine, c("j1").as_ptr(), 0, &mut out),
            OCTOPUS_OK
        );
        assert_eq!(field(&take_json(out), "job_id").as_str(), Some("j1"));
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_list_states(engine, c("greet").as_ptr(), 10, 0, &mut out),
            OCTOPUS_OK
        );
        assert_eq!(take_json(out).as_array().map(|a| a.len()), Some(1));
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_ne!(
            octopus_get_state(engine, c("nope").as_ptr(), 0, &mut out),
            OCTOPUS_OK
        );

        // A blueprint's persistence: store doesn't replace the host's.
        let kept = "workflow_name: greet\nversion: \"1.0.0\"\npersistence:\n  store: inmemory_but_not\nsteps:\n  - id: hello\n    activity: Hello\n    is_output: true\n";
        assert_eq!(
            octopus_register_blueprint(engine, c(kept).as_ptr()),
            OCTOPUS_OK
        );
        let (status, _) = run_greet(engine, r#"{"name": "bo", "job_id": "j2"}"#);
        assert_eq!(status, OCTOPUS_OK, "{:?}", last_error());
        assert_eq!(store.states.lock().unwrap().len(), 2);

        // As with every store, a run doesn't fail when saving does; the job
        // just isn't stored.
        let (status, _) = run_greet(engine, r#"{"name": "cy", "job_id": "refused"}"#);
        assert_eq!(status, OCTOPUS_OK, "{:?}", last_error());
        assert_eq!(store.states.lock().unwrap().len(), 2);

        // Without save, get and list, the store is refused.
        let partial = OctopusStateStore {
            save: Some(store_save),
            get: None,
            list: None,
            publish: None,
        };
        assert_ne!(
            octopus_set_host_state_store(engine, &partial, ud),
            OCTOPUS_OK
        );

        // A null store goes back to memory: the host's store no longer grows.
        assert_eq!(
            octopus_set_host_state_store(engine, std::ptr::null(), std::ptr::null_mut()),
            OCTOPUS_OK
        );
        let (status, _) = run_greet(engine, r#"{"name": "di", "job_id": "j3"}"#);
        assert_eq!(status, OCTOPUS_OK, "{:?}", last_error());
        assert_eq!(store.states.lock().unwrap().len(), 2);
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_get_state(engine, c("j3").as_ptr(), 0, &mut out),
            OCTOPUS_OK
        );
        take(out);
        octopus_engine_free(engine);
    }
}

#[test]
fn a_store_set_in_code_keeps_the_jobs_in_its_file() {
    let calls = AtomicUsize::new(0);
    let engine = new_engine(&calls);
    let dir = std::env::temp_dir().join(format!("octopus_ffi_store_{}", std::process::id()));
    let path = dir.join("jobs.sqlite");
    // As JSON: a Windows path's backslashes are escaped.
    let config = format!(
        r#"{{"sqlite_path": "{}"}}"#,
        path.display().to_string().replace('\\', "\\\\")
    );
    unsafe {
        assert_eq!(
            octopus_set_state_store(engine, c("sqlite").as_ptr(), c(&config).as_ptr()),
            OCTOPUS_OK
        );
        let mut out = OctopusBuf::from_vec(Vec::new());
        let status = octopus_execute(
            engine,
            c("greet").as_ptr(),
            c(r#"{"name": "Ada", "job_id": "job-in-file"}"#).as_ptr(),
            0,
            &mut out,
        );
        assert_eq!(status, OCTOPUS_OK);
        take_json(out);
        assert!(path.exists(), "no store file at {}", path.display());
        assert_eq!(
            octopus_set_state_store(engine, c("sqlite").as_ptr(), c("[1]").as_ptr()),
            OCTOPUS_ERR_ARGUMENT
        );
        octopus_engine_free(engine);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_value_set_in_code_is_read_as_the_environment_variable() {
    let name = "OCTOPUS_FFI_TEST_SECRET_D13";
    unsafe {
        assert_eq!(
            octopus_set_env(c(name).as_ptr(), c("s3cret").as_ptr()),
            OCTOPUS_OK
        );
        assert_eq!(octopus_core::env::var(name).as_deref(), Some("s3cret"));
        assert_eq!(
            octopus_set_env(c(name).as_ptr(), std::ptr::null()),
            OCTOPUS_OK
        );
        assert_eq!(octopus_core::env::var(name), None);
        assert_eq!(
            octopus_set_env(c("A=B").as_ptr(), c("x").as_ptr()),
            OCTOPUS_ERR_ARGUMENT
        );
    }
}

#[test]
fn outside_a_timed_call_there_is_no_time_left() {
    assert!(octopus_activity_time_left() < 0.0);
}

unsafe extern "C" fn time_left(
    user_data: *mut c_void,
    _input: *const u8,
    _input_len: usize,
    out: *mut OctopusOut,
) -> i32 {
    // Milliseconds left, as the host reads them from inside its call.
    let left = octopus_activity_time_left();
    (*(user_data as *const AtomicUsize))
        .store((left * 1000.0).max(0.0) as usize + 1, Ordering::SeqCst);
    let text = "{}";
    octopus_out_write(out, text.as_ptr(), text.len());
    OCTOPUS_OK
}

#[test]
fn a_timed_call_can_read_the_time_it_has_left() {
    let left = AtomicUsize::new(0);
    unsafe {
        let engine = octopus_engine_new(std::ptr::null());
        let bp = "workflow_name: timed\nversion: \"1.0.0\"\nsteps:\n  - id: slow\n    activity: Slow\n    timeout_seconds: 5\n";
        assert_eq!(
            octopus_register_blueprint(engine, c(bp).as_ptr()),
            OCTOPUS_OK
        );
        let ud = &left as *const AtomicUsize as *mut c_void;
        assert_eq!(
            octopus_register_activity(engine, c("Slow").as_ptr(), Some(time_left), ud),
            OCTOPUS_OK
        );
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_execute(engine, c("timed").as_ptr(), c("{}").as_ptr(), 0, &mut out),
            OCTOPUS_OK
        );
        take_json(out);
        octopus_engine_free(engine);
    }
    let ms = left.load(Ordering::SeqCst) - 1;
    assert!(ms > 4000 && ms <= 5000, "{} ms left", ms);
}
