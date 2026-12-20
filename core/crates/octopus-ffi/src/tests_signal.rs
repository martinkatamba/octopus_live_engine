//! Waiting for a signal (D24) through the C ABI: the paused answer, the
//! lookup, a person's signal and a webhook's.

use std::ffi::{c_void, CString};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use octopus_core::json::{parse, Value};

const APPROVE: &str = r#"
workflow_name: approve
version: "1.0.0"
steps:
  - id: ask
    activity: Count
  - id: wait
    await_signal:
      name: approval
      source: human
  - id: done
    activity: Count
"#;

const HOOK: &str = r#"
workflow_name: hook
version: "1.0.0"
steps:
  - id: wait
    await_signal:
      name: paid
      source: webhook
      verify:
        api_key: {header: X-Key, secret_env: OCTOPUS_FFI_TEST_HOOK_KEY}
  - id: done
    activity: Count
"#;

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn take_json(buf: OctopusBuf) -> Value {
    let text = unsafe { String::from_utf8_lossy(std::slice::from_raw_parts(buf.ptr, buf.len)) }
        .into_owned();
    unsafe { octopus_buf_free(buf) };
    parse(&text).unwrap()
}

fn path<'a>(v: &'a Value, keys: &[&str]) -> &'a Value {
    keys.iter().fold(v, |v, k| {
        v.as_object()
            .and_then(|m| m.get(*k))
            .unwrap_or(&Value::Null)
    })
}

fn last_error() -> Value {
    take_json(octopus_last_error())
}

/// Counts its calls in `user_data` and returns `{counted: true}`.
unsafe extern "C" fn count(
    user_data: *mut c_void,
    _input: *const u8,
    _input_len: usize,
    out: *mut OctopusOut,
) -> i32 {
    (*(user_data as *const AtomicUsize)).fetch_add(1, Ordering::SeqCst);
    let text = r#"{"counted": true}"#;
    octopus_out_write(out, text.as_ptr(), text.len());
    OCTOPUS_OK
}

unsafe fn engine_with(blueprint: &str, calls: &AtomicUsize) -> *mut OctopusEngine {
    let engine = octopus_engine_new(
        c(r#"{"api_key": "k", "options": {"allow_client_job_ids": true}}"#).as_ptr(),
    );
    assert!(!engine.is_null());
    assert_eq!(
        octopus_register_blueprint(engine, c(blueprint).as_ptr()),
        OCTOPUS_OK,
        "{:?}",
        last_error()
    );
    let ud = calls as *const AtomicUsize as *mut c_void;
    assert_eq!(
        octopus_register_activity(engine, c("Count").as_ptr(), Some(count), ud),
        OCTOPUS_OK
    );
    engine
}

unsafe fn start(engine: *mut OctopusEngine, workflow: &str, job_id: &str) {
    let input = format!(r#"{{"job_id": "{}"}}"#, job_id);
    let mut out = OctopusBuf::from_vec(Vec::new());
    let status = octopus_execute(
        engine,
        c(workflow).as_ptr(),
        c(&input).as_ptr(),
        0,
        &mut out,
    );
    assert_eq!(status, OCTOPUS_OK, "{:?}", last_error());
    assert_eq!(
        path(&take_json(out), &["status"]).as_str(),
        Some("AWAITING_SIGNAL")
    );
}

unsafe fn result(engine: *mut OctopusEngine, job_id: &str, caller: &str) -> Value {
    let mut out = OctopusBuf::from_vec(Vec::new());
    let status = octopus_call_result(
        engine,
        c("approve").as_ptr(),
        c(job_id).as_ptr(),
        c(caller).as_ptr(),
        &mut out,
    );
    assert_eq!(status, OCTOPUS_OK, "{:?}", last_error());
    take_json(out)
}

unsafe fn signal(engine: *mut OctopusEngine, job_id: &str, caller: &str) -> Value {
    let mut out = OctopusBuf::from_vec(Vec::new());
    let status = octopus_call_signal(
        engine,
        c("approve").as_ptr(),
        c(job_id).as_ptr(),
        c("approval").as_ptr(),
        c(r#"{"approved": true}"#).as_ptr(),
        c(caller).as_ptr(),
        &mut out,
    );
    assert_eq!(status, OCTOPUS_OK, "{:?}", last_error());
    take_json(out)
}

unsafe fn webhook(engine: *mut OctopusEngine, job_id: &str, key: &str, body: &[u8]) -> Value {
    let headers = format!(r#"{{"x-key": "{}"}}"#, key);
    let mut out = OctopusBuf::from_vec(Vec::new());
    let status = octopus_call_webhook(
        engine,
        c("hook").as_ptr(),
        c("paid").as_ptr(),
        c(job_id).as_ptr(),
        c(&headers).as_ptr(),
        body.as_ptr(),
        body.len(),
        &mut out,
    );
    assert_eq!(status, OCTOPUS_OK, "{:?}", last_error());
    take_json(out)
}

unsafe fn stored_status(engine: *mut OctopusEngine, job_id: &str) -> String {
    let mut out = OctopusBuf::from_vec(Vec::new());
    assert_eq!(
        octopus_get_state(engine, c(job_id).as_ptr(), 0, &mut out),
        OCTOPUS_OK
    );
    path(&take_json(out), &["status"])
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn status(answer: &Value) -> &Value {
    path(answer, &["status"])
}

#[test]
fn a_paused_job_answers_202_and_takes_a_persons_signal() {
    let calls = AtomicUsize::new(0);
    unsafe {
        let engine = engine_with(APPROVE, &calls);
        start(engine, "approve", "j1");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let mut out = OctopusBuf::from_vec(Vec::new());
        let code = octopus_paused_answer(
            engine,
            c("approve").as_ptr(),
            c("j1").as_ptr(),
            c(r#"{"asked": true}"#).as_ptr(),
            &mut out,
        );
        assert_eq!(code, OCTOPUS_OK, "{:?}", last_error());
        let paused = take_json(out);
        assert_eq!(status(&paused), &Value::Int(202));
        let url = "/api/v1.0.0/approve/result/j1";
        assert_eq!(path(&paused, &["headers", "Location"]).as_str(), Some(url));
        assert_eq!(path(&paused, &["body", "status_url"]).as_str(), Some(url));
        assert_eq!(
            path(&paused, &["body", "waiting_for"]).as_str(),
            Some("approval")
        );
        assert_eq!(
            path(&paused, &["body", "output", "asked"]),
            &Value::Bool(true)
        );

        // No key and no claims: refused; with the key, still waiting.
        assert_eq!(status(&result(engine, "j1", "{}")), &Value::Int(401));
        let ok = r#"{"api_key_ok": true}"#;
        assert_eq!(status(&result(engine, "j1", ok)), &Value::Int(202));

        assert_eq!(status(&signal(engine, "j1", "{}")), &Value::Int(401));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(status(&signal(engine, "j1", ok)), &Value::Int(200));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(stored_status(engine, "j1"), "COMPLETED");

        assert_eq!(status(&result(engine, "j1", ok)), &Value::Int(200));
        assert_eq!(status(&result(engine, "nope", ok)), &Value::Int(404));

        // An unknown job has no paused answer.
        let mut out = OctopusBuf::from_vec(Vec::new());
        let code = octopus_paused_answer(
            engine,
            c("approve").as_ptr(),
            c("nope").as_ptr(),
            std::ptr::null(),
            &mut out,
        );
        assert_eq!(code, OCTOPUS_ERR_NOT_FOUND);
        octopus_engine_free(engine);
    }
}

#[test]
fn a_webhook_is_checked_against_the_raw_body_and_taken_once() {
    std::env::set_var("OCTOPUS_FFI_TEST_HOOK_KEY", "hook-secret");
    let calls = AtomicUsize::new(0);
    unsafe {
        let engine = engine_with(HOOK, &calls);
        start(engine, "hook", "j2");

        assert_eq!(
            status(&webhook(engine, "j2", "wrong", b"{}")),
            &Value::Int(401)
        );
        assert_eq!(
            status(&webhook(engine, "j2", "hook-secret", b"not json")),
            &Value::Int(400)
        );
        let accepted = webhook(engine, "j2", "hook-secret", br#"{"paid": 1}"#);
        assert_eq!(status(&accepted), &Value::Int(202));
        assert_eq!(
            path(&accepted, &["body", "status"]).as_str(),
            Some("accepted")
        );
        assert_eq!(path(&accepted, &["body", "job_id"]).as_str(), Some("j2"));

        // It resumes the job in the background.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while stored_status(engine, "j2") == "AWAITING_SIGNAL"
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(stored_status(engine, "j2"), "COMPLETED");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let again = webhook(engine, "j2", "hook-secret", br#"{"paid": 1}"#);
        assert_eq!(status(&again), &Value::Int(200));
        assert_eq!(
            path(&again, &["body", "status"]).as_str(),
            Some("already_received")
        );

        // A null body with no length counts as empty.
        let mut out = OctopusBuf::from_vec(Vec::new());
        let code = octopus_call_webhook(
            engine,
            c("hook").as_ptr(),
            c("paid").as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            &mut out,
        );
        assert_eq!(code, OCTOPUS_OK, "{:?}", last_error());
        // No key, so refused before anything else.
        assert_eq!(status(&take_json(out)), &Value::Int(401));
        octopus_engine_free(engine);
    }
}
