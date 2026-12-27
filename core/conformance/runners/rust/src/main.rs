//! Runs the conformance cases on the Rust live engine and prints the results as JSON.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use octopus_live_engine::json::parse;
use octopus_live_engine::{HttpRequest, OctopusLiveEngine, Router, Value, ValueMap};

/// Call counts per activity, and every call's activity name in order.
type Calls = Arc<Mutex<(BTreeMap<String, i64>, Vec<String>)>>;

fn obj(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn register(engine: &OctopusLiveEngine, name: String, script: Vec<Value>, calls: Calls) {
    let key = name.clone();
    engine.register_activity(&name, move |input: &ValueMap| -> Result<ValueMap, String> {
        let n = {
            let mut c = calls.lock().unwrap();
            c.1.push(key.clone());
            let n = c.0.entry(key.clone()).or_insert(0);
            *n += 1;
            (*n - 1) as usize
        };
        let entry = &script[n.min(script.len() - 1)];
        if let Some(ms) = entry.get("delay_ms").and_then(|v| v.as_i64()) {
            std::thread::sleep(std::time::Duration::from_millis(ms.max(0) as u64));
        }
        if let Some(msg) = entry.get("fail") {
            let msg = msg.as_str().unwrap_or_default().to_string();
            // A typed error, in the form a host sends: `[Type,Base,...:0] message`.
            return match entry.get("error_type").and_then(|v| v.as_str()) {
                Some(ty) => {
                    let mut types = vec![ty.to_string()];
                    for b in entry
                        .get("error_bases")
                        .and_then(|v| v.as_array())
                        .into_iter()
                        .flatten()
                    {
                        types.extend(b.as_str().map(str::to_string));
                    }
                    Err(format!("[{}:0] {}", types.join(","), msg))
                }
                None => Err(msg),
            };
        }
        let mut out = ValueMap::new();
        if let Some(Value::Object(echo)) = entry.get("echo") {
            for (k, src) in echo {
                let v = src
                    .as_str()
                    .and_then(|s| input.get(s))
                    .cloned()
                    .unwrap_or(Value::Null);
                out.insert(k.clone(), v);
            }
        }
        // D43, D45: the bytes of the file whose descriptor is in `src`, as text.
        if let Some(Value::Object(read)) = entry.get("read_file") {
            for (k, src) in read {
                let d = src
                    .as_str()
                    .and_then(|s| input.get(s))
                    .cloned()
                    .unwrap_or(Value::Null);
                let bytes = octopus_live_engine::file_bytes(&d)?;
                out.insert(
                    k.clone(),
                    Value::String(String::from_utf8_lossy(&bytes).into_owned()),
                );
            }
        }
        if let Some(Value::Object(ret)) = entry.get("return") {
            out.extend(ret.clone());
        }
        Ok(out)
    });
}

/// The visualizer graph with nothing named: `{"nodes": [node ids]}`.
fn diagram(engine: &OctopusLiveEngine, workflow: &str) -> Value {
    let nodes = engine
        .compile_diagram(workflow, None, None, None)
        .ok()
        .and_then(|d| d.get("nodes").and_then(|n| n.as_array()).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|n| n.get("id").cloned())
        .collect();
    obj(vec![("nodes", Value::Array(nodes))])
}

const ASYNC_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// The job as the state store holds it; with `wait_async`, once no step is
/// still ASYNC_DISPATCHED.
fn stored_state(engine: &OctopusLiveEngine, job_id: &str, wait_async: bool) -> Value {
    let deadline = std::time::Instant::now() + ASYNC_WAIT;
    loop {
        let st = engine.get_execution_state(job_id).ok();
        let pending = st
            .as_ref()
            .is_some_and(|s| s.traces.iter().any(|t| t.status == "ASYNC_DISPATCHED"));
        if !wait_async || !pending || std::time::Instant::now() > deadline {
            return st.map(|s| s.to_value()).unwrap_or(Value::Null);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Call counts per activity and every call in order, as JSON.
fn tally(calls: &Calls) -> (Value, Value) {
    let c = calls.lock().unwrap();
    let counts: ValueMap =
        c.0.iter()
            .map(|(k, v)| (k.clone(), Value::Int(*v)))
            .collect();
    (
        Value::Object(counts),
        Value::Array(c.1.iter().cloned().map(Value::String).collect()),
    )
}

/// The stored job once it is no longer AWAITING_SIGNAL (up to 5 s).
fn settled_state(engine: &OctopusLiveEngine, job_id: &str) -> Value {
    let deadline = std::time::Instant::now() + ASYNC_WAIT;
    loop {
        let st = engine.get_execution_state(job_id).ok();
        let waiting = st
            .as_ref()
            .is_some_and(|s| s.status.as_str() == "AWAITING_SIGNAL");
        if !waiting || std::time::Instant::now() > deadline {
            return st.map(|s| s.to_value()).unwrap_or(Value::Null);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// `{job_id}` replaced in every string of a request.
fn with_job_id(v: &Value, job_id: &str) -> Value {
    match v {
        Value::String(s) => Value::String(s.replace("{job_id}", job_id)),
        Value::Array(items) => Value::Array(items.iter().map(|i| with_job_id(i, job_id)).collect()),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, v)| (k.clone(), with_job_id(v, job_id)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{:02X}", b),
        })
        .collect()
}

/// Sends a case's `request` to the engine's HTTP host, in process, and
/// returns `{"status", "headers", "body"}`.
fn send(router: &Router, request: &Value, job_id: &str) -> Value {
    let request = with_job_id(request, job_id);
    let s = |k: &str| {
        request
            .get(k)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let map = |k: &str| {
        request
            .get(k)
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default()
    };
    let query: Vec<String> = map("query")
        .iter()
        .map(|(k, v)| {
            format!(
                "{}={}",
                percent_encode(k),
                percent_encode(&v.to_display_string())
            )
        })
        .collect();
    let mut url = s("path");
    if !query.is_empty() {
        url = format!("{}?{}", url, query.join("&"));
    }
    let mut req =
        HttpRequest::new(&s("method").to_uppercase(), &url).with_remote_addr("127.0.0.1:1");
    for (k, v) in map("headers") {
        req = req.with_header(&k, &v.to_display_string());
    }
    let has_type = map("headers")
        .keys()
        .any(|k| k.eq_ignore_ascii_case("Content-Type"));
    if let Some(raw) = request.get("raw_body").and_then(|v| v.as_str()) {
        req = req.with_body(raw.as_bytes().to_vec());
    } else if let Some(body) = request.get("body") {
        if !has_type {
            req = req.with_header("Content-Type", "application/json");
        }
        req = req.with_body(body.to_json_string().into_bytes());
    }
    let resp = router.serve_http(req);
    let body = if resp.body.is_empty() {
        Value::Null
    } else {
        resp.json()
            .unwrap_or_else(|_| Value::String(resp.body_string()))
    };
    obj(vec![
        ("status", Value::Int(resp.code as i64)),
        (
            "headers",
            Value::Object(
                resp.headers
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                    .collect(),
            ),
        ),
        ("body", body),
    ])
}

/// The job an answer names in `X-Job-ID`.
fn answered_job(http: &Value) -> String {
    http.get("headers")
        .and_then(|h| h.as_object())
        .and_then(|h| h.iter().find(|(k, _)| k.eq_ignore_ascii_case("X-Job-ID")))
        .and_then(|(_, v)| v.as_str())
        .unwrap_or_default()
        .to_string()
}

/// One `before` or `then` action on the run's job (README: "Signals, time
/// and HTTP").
fn act(live: &mut Live, action: &Value, job_id: &str, calls: &Calls) -> Value {
    if action
        .get("restart")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        if let Err(e) = live.restart() {
            return obj(vec![("load_error", Value::String(e))]);
        }
        let stored = if job_id.is_empty() {
            Value::Null
        } else {
            stored_state(&live.engine, job_id, false)
        };
        let (counts, sequence) = tally(calls);
        return obj(vec![
            ("state", Value::Null),
            ("stored", stored),
            ("error", Value::Null),
            ("calls", counts),
            ("sequence", sequence),
        ]);
    }
    let (engine, router) = (&live.engine, &live.router);
    if let Some(request) = action.get("request") {
        let http = send(router, request, job_id);
        let settle = action
            .get("settle")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let stored = if job_id.is_empty() {
            Value::Null
        } else if settle {
            settled_state(engine, job_id)
        } else {
            stored_state(engine, job_id, false)
        };
        let (counts, sequence) = tally(calls);
        return obj(vec![
            ("http", http),
            ("state", Value::Null),
            ("stored", stored),
            ("error", Value::Null),
            ("calls", counts),
            ("sequence", sequence),
        ]);
    }
    let (state, stored, error) = if let Some(sig) = action.get("signal") {
        let map = |k: &str| {
            sig.get(k)
                .and_then(|v| v.as_object())
                .cloned()
                .unwrap_or_default()
        };
        let name = sig.get("name").and_then(|v| v.as_str()).unwrap_or_default();
        let (state, error) = match engine.signal(job_id, name, map("data"), map("by")) {
            Ok(st) => (st.to_value(), Value::Null),
            Err((st, e)) => (
                st.map(|s| s.to_value()).unwrap_or(Value::Null),
                Value::String(e),
            ),
        };
        (state, stored_state(engine, job_id, false), error)
    } else if let Some(secs) = action.get("advance_clock_s").and_then(|v| v.as_f64()) {
        // The engine's clock can't be moved: let the time pass.
        std::thread::sleep(std::time::Duration::from_secs_f64(secs.max(0.0)));
        let stored = settled_state(engine, job_id);
        (stored.clone(), stored, Value::Null)
    } else {
        return obj(vec![("unsupported", Value::String("this action".into()))]);
    };
    let (counts, sequence) = tally(calls);
    obj(vec![
        ("state", state),
        ("stored", stored),
        ("error", error),
        ("calls", counts),
        ("sequence", sequence),
    ])
}

/// A run's `before` or `then` actions, in order.
fn act_all(live: &mut Live, run: &Value, key: &str, job_id: &str, calls: &Calls) -> Option<Value> {
    let actions = run.get(key)?.as_array()?.clone();
    Some(Value::Array(
        actions
            .iter()
            .map(|a| act(live, a, job_id, calls))
            .collect(),
    ))
}

/// The run's engine and its router, which a `restart` replaces with a new
/// engine on the same state store, as after a process restart: no replay
/// cache, no claims; call counts carry on.
struct Live {
    engine: OctopusLiveEngine,
    router: Router,
    dir: PathBuf,
    activities: ValueMap,
    calls: Calls,
    api_key: String,
    allow_client_job_ids: bool,
}

impl Live {
    fn start(
        dir: &Path,
        activities: &ValueMap,
        calls: &Calls,
        api_key: &str,
        allow_client_job_ids: bool,
    ) -> Result<Live, String> {
        let mut engine = new_engine(dir, activities, calls, api_key, allow_client_job_ids)?;
        let router = engine.get_router();
        Ok(Live {
            engine,
            router,
            dir: dir.to_path_buf(),
            activities: activities.clone(),
            calls: Arc::clone(calls),
            api_key: api_key.to_string(),
            allow_client_job_ids,
        })
    }

    fn restart(&mut self) -> Result<(), String> {
        let store = Arc::clone(&self.engine.state_store);
        let mut engine = new_engine(
            &self.dir,
            &self.activities,
            &self.calls,
            &self.api_key,
            self.allow_client_job_ids,
        )?;
        engine.set_state_store(store);
        self.router = engine.get_router();
        self.engine = engine;
        Ok(())
    }
}

fn new_engine(
    dir: &Path,
    activities: &ValueMap,
    calls: &Calls,
    api_key: &str,
    allow_client_job_ids: bool,
) -> Result<OctopusLiveEngine, String> {
    let mut engine = OctopusLiveEngine::new(api_key);
    if allow_client_job_ids {
        let mut opts = engine.options();
        opts.allow_client_job_ids = true;
        engine.set_options(opts);
    }
    engine.load_blueprint_file(&dir.join("blueprint.yaml").to_string_lossy())?;
    for (name, script) in activities {
        let script = script.as_array().cloned().unwrap_or_default();
        register(&engine, name.clone(), script, Arc::clone(calls));
    }
    Ok(engine)
}

fn run_case(dir: &Path) -> Result<Vec<Value>, String> {
    let text = std::fs::read_to_string(dir.join("case.json")).map_err(|e| e.to_string())?;
    let case = parse(&text)?;
    let workflow = case
        .get("workflow")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let activities = case
        .get("activities")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    let shared = case
        .get("shared_engine")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let api_key = case
        .get("api_key")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let allow_client_job_ids = case
        .get("options")
        .and_then(|o| o.get("allow_client_job_ids"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    for (k, v) in case
        .get("env")
        .and_then(|v| v.as_object())
        .into_iter()
        .flatten()
    {
        std::env::set_var(k, v.as_str().unwrap_or_default());
    }
    let mut runs = Vec::new();
    let mut calls: Calls = Arc::default();
    let mut live: Option<Live> = None;
    for run in case
        .get("runs")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
    {
        if live.is_none() || !shared {
            calls = Arc::default();
            match Live::start(dir, &activities, &calls, &api_key, allow_client_job_ids) {
                Ok(l) => live = Some(l),
                Err(e) => {
                    runs.push(obj(vec![("load_error", Value::String(e))]));
                    live = None;
                    continue;
                }
            }
        }
        let l = live.as_mut().unwrap();
        if run
            .get("diagram")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            runs.push(obj(vec![("diagram", diagram(&l.engine, &workflow))]));
            continue;
        }
        if let Some(request) = run.get("request") {
            // The job starts through the HTTP host, as a client would start it.
            let before = act_all(l, &run, "before", "", &calls);
            let http = send(&l.router, request, "");
            let job = answered_job(&http);
            let stored = if job.is_empty() {
                Value::Null
            } else {
                stored_state(&l.engine, &job, false)
            };
            let (counts, sequence) = tally(&calls);
            let then = act_all(l, &run, "then", &job, &calls);
            let mut entry = vec![
                ("http", http),
                ("state", Value::Null),
                ("stored", stored),
                ("error", Value::Null),
                ("calls", counts),
                ("sequence", sequence),
            ];
            entry.extend(before.map(|b| ("before", b)));
            entry.extend(then.map(|t| ("then", t)));
            runs.push(obj(entry));
            continue;
        }
        let input = run
            .get("input")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let job_id = input
            .get("job_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let before = act_all(l, &run, "before", &job_id, &calls);
        let events = run
            .get("events")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            .then(|| l.engine.subscribe_events(&job_id).ok())
            .flatten();
        let (state, error) = match l.engine.execute_sync(&workflow, input) {
            Ok(st) => (Some(st), Value::Null),
            Err((st, e)) => (st, Value::String(e)),
        };
        let wait_async = run
            .get("wait_async")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let stored = match &state {
            Some(st) if !st.job_id.is_empty() => stored_state(&l.engine, &st.job_id, wait_async),
            _ => Value::Null,
        };

        let run_job = match &state {
            Some(st) if !st.job_id.is_empty() => st.job_id.clone(),
            _ => job_id.clone(),
        };
        let (counts, sequence) = tally(&calls);
        let events = events
            .map(|(rx, unsubscribe)| {
                let got: Vec<Value> = rx
                    .try_iter()
                    .map(|e| obj(vec![("event", Value::String(e.event)), ("data", e.data)]))
                    .collect();
                unsubscribe();
                Value::Array(got)
            })
            .unwrap_or(Value::Null);
        let state = state.map(|s| s.to_value()).unwrap_or(Value::Null);
        let then = act_all(l, &run, "then", &run_job, &calls);
        let mut entry = vec![
            ("events", events),
            ("state", state),
            ("stored", stored),
            ("error", error),
            ("calls", counts),
            ("sequence", sequence),
        ];
        entry.extend(before.map(|b| ("before", b)));
        entry.extend(then.map(|t| ("then", t)));
        runs.push(obj(entry));
    }
    Ok(runs)
}

fn main() {
    let cases_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../cases"));
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&cases_dir)
        .expect("cases directory")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("case.json").exists())
        .collect();
    dirs.sort();
    let mut cases = ValueMap::new();
    for dir in dirs {
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let runs =
            run_case(&dir).unwrap_or_else(|e| vec![obj(vec![("load_error", Value::String(e))])]);
        cases.insert(name, Value::Array(runs));
    }
    println!(
        "{}",
        obj(vec![
            ("engine", Value::String("rust".into())),
            ("cases", Value::Object(cases))
        ])
        .to_json_string()
    );
}
