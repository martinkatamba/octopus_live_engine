//! What the engine's HTTP routes answer, decided once for every host: which
//! job ID to trust, what a declared `api:` route responds with, and how a
//! failed run is reported. The host parses the request and writes the answer.

use std::collections::BTreeMap;
use std::time::Instant;

use crate::crypto::{constant_time_eq, hmac_sha256, new_job_id};
use crate::domain::models::{
    APIEndpointConfig, EngineOptions, ExecutionState, ExecutionStatus, SignalVerify, SignalWait,
    StepExecutionTrace, WebhookDelivery, WebhookOutcome, WorkflowBlueprint, WorkflowStep,
};
use crate::domain::ports::IWorkflowEngine;
use crate::domain::services::mask_payload;
use crate::domain::services::pipeline_manager::{
    correlation_text, ERR_NO_SUSPENSION, ERR_SIGNAL_DATA, ERR_SIGNAL_MISMATCH, JOB_ID_IN_USE,
    JOB_ID_REUSED, JOB_IN_PROGRESS, JOB_ORIGIN, UPLOADS,
};
use crate::json::{Value, ValueMap};
use crate::vmap;

/// Client job IDs: 1–128 characters of `[A-Za-z0-9._:-]`.
pub fn is_valid_client_job_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 128 {
        return false;
    }
    id.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// The first valid client-supplied ID when the options trust them, otherwise
/// a new one. `candidates` are in priority order: the `X-Job-ID` header,
/// then the body's `job_id`. Tracing headers (`X-Request-ID`,
/// `X-Correlation-ID`) and `?job_id=` are never candidates (D32): a gateway
/// passes one tracing value along a whole chain of calls, and URLs end up in
/// logs.
pub fn choose_job_id(opts: &EngineOptions, candidates: &[String]) -> String {
    if opts.allow_client_job_ids {
        if let Some(id) = candidates.iter().find(|id| is_valid_client_job_id(id)) {
            return id.clone();
        }
    }
    new_job_id()
}

/// Replaces any client-sent injection keys with the ones middleware set:
/// each injection as `_injected_<key>`, and the auth claims as
/// `_auth_claims`. Never under the bare names (D33): a name a client can
/// send in the body stays what the client sent. A client-sent `_uploads`
/// is dropped too (D44).
pub fn apply_injections(
    payload: &mut ValueMap,
    injections: Option<&Value>,
    auth_claims: Option<&Value>,
) {
    // `_uploads` too: only an SDK that took the request's files sets it (D44).
    payload.retain(|k, _| !k.starts_with("_injected_") && k != "_auth_claims" && k != UPLOADS);
    if let Some(Value::Object(inj)) = injections {
        for (k, v) in inj {
            payload.insert(format!("_injected_{}", k), v.clone());
        }
    }
    if let Some(Value::Object(claims)) = auth_claims {
        payload.insert("_auth_claims".to_string(), Value::Object(claims.clone()));
    }
}

/// Gives activities the caller an auth middleware recorded (D30), as
/// `_injected_auth`, `_injected_client_id` and `_injected_user_id` (D33),
/// and its roles as `_injected_roles` (D31): never under the bare names, so
/// a `client_id` the request sends is left alone. Call it after
/// [`apply_injections`], which drops what the client sent under those keys.
pub fn apply_caller(
    payload: &mut ValueMap,
    auth: Option<&Value>,
    client_id: Option<&Value>,
    user_id: Option<&Value>,
    roles: Option<&Value>,
) {
    for (key, value) in [
        ("_injected_auth", auth),
        ("_injected_client_id", client_id),
        ("_injected_user_id", user_id),
        ("_injected_roles", roles),
    ] {
        match value {
            Some(v) if !v.is_null() => {
                payload.insert(key.to_string(), v.clone());
            }
            _ => {}
        }
    }
}

/// Job data as clients may see it: masked, without injections or the
/// webhook paths (D24) given to activities.
pub fn public_data(bp: &WorkflowBlueprint, data: &ValueMap) -> ValueMap {
    let (fields, mask_val) = bp.all_mask_fields();
    let mut out = mask_payload(data, &fields, &mask_val);
    out.retain(|k, _| {
        !k.starts_with("_injected_") && k != "_auth_claims" && k != SIGNAL_PATHS && k != JOB_ORIGIN
    });
    out
}

/// Whether a failed run is a refusal of a repeated job ID (D32), which says
/// nothing about the job: no status in the body or headers.
pub fn is_job_id_refusal(state: Option<&ExecutionState>) -> bool {
    let refusals = [JOB_ID_IN_USE.0, JOB_ID_REUSED.0, JOB_IN_PROGRESS.0];
    state
        .and_then(|s| s.error_type.as_deref())
        .is_some_and(|t| refusals.contains(&t))
}

/// The error type and code of a refusal of a repeated job ID (D32) that
/// `/initiate` returns as its error (`"<type>: <message>"`), for hosts that
/// answer it.
pub fn job_id_refusal_of(err: &str) -> Option<(&'static str, u16)> {
    [JOB_ID_IN_USE, JOB_ID_REUSED, JOB_IN_PROGRESS]
        .into_iter()
        .find(|(t, _)| err.starts_with(&format!("{}: ", t)))
}

/// Where activities find a job's own webhook URLs (D24), as paths:
/// `_signal_paths.<wait name>`. The host adds its public base URL.
pub const SIGNAL_PATHS: &str = "_signal_paths";

/// Step traces as clients may see them (`?raw=1`): each trace's input and
/// output through [`public_data`], so the answer never carries the injected
/// values or the auth claims (D27). The job's own traces are untouched.
pub fn public_traces(bp: &WorkflowBlueprint, traces: &[StepExecutionTrace]) -> Vec<Value> {
    traces
        .iter()
        .map(|t| {
            let mut t = t.clone();
            t.input_payload = public_data(bp, &t.input_payload);
            t.output_payload = public_data(bp, &t.output_payload);
            t.to_value()
        })
        .collect()
}

/// The status and body for a failed run. Unexpected errors are hidden behind
/// a reference to the job unless the options expose them; an error the
/// blueprint raised on purpose (it has an error type) is shown.
pub fn failure_body(
    state: Option<&ExecutionState>,
    err: Option<&str>,
    opts: &EngineOptions,
) -> (u16, Value) {
    let code = failure_code(state);
    let mut err_type = "WorkflowExecutionError".to_string();
    let mut job_id = String::new();
    let mut status_val = Value::Null;
    let mut intentional = false;

    if let Some(st) = state {
        job_id = st.job_id.clone();
        if !is_job_id_refusal(Some(st)) {
            status_val = Value::String(st.status.as_str().to_string());
        }
        if let Some(ref et) = st.error_type {
            if !et.is_empty() {
                err_type = et.clone();
                intentional = true;
            }
        }
    }

    let mut msg = if !job_id.is_empty() {
        format!("An internal error occurred (reference {}).", job_id)
    } else {
        "An internal error occurred.".to_string()
    };

    let state_error = state
        .and_then(|s| s.error.as_ref())
        .filter(|e| !e.is_empty());
    if let (true, Some(e)) = (intentional || opts.expose_error_details, state_error) {
        msg = e.clone();
    } else if opts.expose_error_details {
        if let Some(e) = err.filter(|e| !e.is_empty()) {
            msg = e.to_string();
        }
    }

    let mut body = vmap! {
        "error" => err_type,
        "detail" => msg,
        "status_code" => code as i64,
        "job_id" => job_id,
        "status" => status_val,
    };
    // D34: a compensation failed while the job rolled back.
    if state.is_some_and(|s| s.compensation_failed()) {
        body.insert("compensation_failed".to_string(), Value::Bool(true));
    }
    (code, Value::Object(body))
}

/// The code a failed or rolled-back job is answered with: its exception's
/// `code`, else 500.
pub fn failure_code(state: Option<&ExecutionState>) -> u16 {
    state
        .and_then(|s| s.error_code)
        .filter(|&c| c > 0)
        .map(|c| c as u16)
        .unwrap_or(500)
}

/// The code a declared route answers on success: its `status_code`, 200
/// when the blueprint leaves it out.
pub fn route_success_code(ep: &APIEndpointConfig) -> u16 {
    if ep.status_code == 0 {
        200
    } else {
        ep.status_code
    }
}

/// The HTTP code a declared route whose success code is `route_code`
/// answers for a job (D29): the failure's code for a failed or rolled-back
/// job, the settle step's code for a job that settled at a step that sets
/// one, otherwise the route's. A job waiting for a signal answers `202`
/// (D24). The route's answer and the
/// job's recorded `status_code` both come from here, and a job that has
/// recorded one (a repeated `job_id` answered from the replay cache, which
/// keeps no traces) answers with it.
pub fn answer_code(state: &ExecutionState, route_code: u16) -> u16 {
    if let Some(code) = state.status_code.filter(|&c| c > 0) {
        return code as u16;
    }
    match state.status {
        ExecutionStatus::Failed | ExecutionStatus::RolledBack => failure_code(Some(state)),
        ExecutionStatus::AwaitingSignal => 202,
        _ => state.settle_status_code().unwrap_or(route_code),
    }
}

/// A job as the job lists (`/api/visualizer/jobs`, `/api/jobs`) show it.
/// `status_code` is the code the job was answered with (D29); for a job
/// that has none recorded (stored before D29, or started from code) it is
/// worked out as before: the failure's code for a failed or rolled-back
/// job, 200 for a completed one, otherwise 0. `settled_by` is the `settle`
/// step that ended the job, or null.
pub fn job_list_item(s: &ExecutionState) -> Value {
    let status_code = match s.status_code {
        Some(code) => code as i64,
        None => match s.status {
            ExecutionStatus::Failed | ExecutionStatus::RolledBack => failure_code(Some(s)) as i64,
            ExecutionStatus::Completed => 200,
            _ => 0,
        },
    };
    let client_host = [
        s.client_host.as_str(),
        s.data
            .get("client_host")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        s.data
            .get("client_ip")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    ]
    .into_iter()
    .find(|h| !h.is_empty())
    .unwrap_or("127.0.0.1")
    .to_string();
    let method = if s.method.is_empty() {
        "POST".to_string()
    } else {
        s.method.to_uppercase()
    };
    let route = if s.route.is_empty() {
        "-".to_string()
    } else {
        s.route.clone()
    };
    let opt = |v: &Option<String>| v.clone().map(Value::String).unwrap_or(Value::Null);
    Value::Object(vmap! {
        "job_id" => s.job_id.clone(),
        "workflow_name" => s.workflow_name.clone(),
        "workflow" => s.workflow_name.clone(),
        "status" => s.status.as_str(),
        "status_code" => status_code,
        "settled_by" => s
            .settled_by()
            .map(|t| Value::String(t.step_id.clone()))
            .unwrap_or(Value::Null),
        "route" => route,
        "method" => method,
        "source_ip" => client_host.clone(),
        "client_host" => client_host,
        "duration_ms" => s.duration_ms,
        "started_at" => s.started_at.clone(),
        "finished_at" => opt(&s.finished_at),
        "error" => opt(&s.error),
        "error_type" => opt(&s.error_type),
        "compensation_failed" => s.compensation_failed(),
    })
}

/// A declared `api:` route, as a host mounts it.
#[derive(Clone, Debug)]
pub struct DeclaredRoute {
    pub workflow_name: String,
    /// Upper case; POST when the blueprint leaves it out.
    pub method: String,
    /// With a leading `/`; path parameters in OpenAPI form (`/orders/{id}`).
    pub route: String,
    /// The success status, 200 unless the blueprint sets one.
    pub status_code: u16,
    pub endpoint: APIEndpointConfig,
}

impl DeclaredRoute {
    pub fn new(workflow_name: &str, ep: &APIEndpointConfig) -> Self {
        let method = if ep.method.is_empty() {
            "POST".to_string()
        } else {
            ep.method.to_uppercase()
        };
        let route = if ep.route.starts_with('/') {
            ep.route.clone()
        } else {
            format!("/{}", ep.route)
        };
        let status_code = route_success_code(ep);
        Self {
            workflow_name: workflow_name.to_string(),
            method,
            route,
            status_code,
            endpoint: ep.clone(),
        }
    }

    pub fn has_body(&self) -> bool {
        matches!(self.method.as_str(), "POST" | "PUT" | "PATCH")
    }
}

/// Whether a declared route can pause for a signal (D24), so it may answer
/// `202`: a step it runs (its own, else the blueprint's), or one in their
/// branches, has `await_signal` or `human_step`. For a host's API docs.
pub fn route_can_wait(bp: &WorkflowBlueprint, ep: &APIEndpointConfig) -> bool {
    fn walk(steps: &[WorkflowStep]) -> bool {
        steps.iter().any(|st| {
            st.signal_wait().is_some()
                || walk(&st.then_steps)
                || walk(&st.else_steps)
                || walk(&st.then)
                || walk(&st.r#else)
                || st
                    .condition
                    .as_ref()
                    .is_some_and(|c| walk(&c.then_steps) || walk(&c.else_steps))
        })
    }
    walk(if ep.steps.is_empty() {
        &bp.steps
    } else {
        &ep.steps
    })
}

/// The declared routes of every blueprint, in blueprint order.
pub fn declared_routes(blueprints: &[WorkflowBlueprint]) -> Vec<DeclaredRoute> {
    blueprints
        .iter()
        .flat_map(|bp| {
            bp.api
                .iter()
                .map(|ep| DeclaredRoute::new(&bp.workflow_name, ep))
        })
        .collect()
}

/// A call to a declared route, as the host read it.
#[derive(Clone, Debug, Default)]
pub struct RouteRequest {
    /// The JSON body, then query parameters, then path parameters, each
    /// overriding the one before.
    pub payload: ValueMap,
    /// The job ID candidates, in [`choose_job_id`] order.
    pub job_id_candidates: Vec<String>,
    pub client_ip: String,
    /// What middleware stored on the request.
    pub injections: Option<Value>,
    pub auth_claims: Option<Value>,
    /// The caller, as auth middleware recorded it in the request context
    /// (D30): its `auth`, `client_id` and `user_id`; and its `roles` (D31).
    pub auth: Option<Value>,
    pub client_id: Option<Value>,
    pub user_id: Option<Value>,
    pub roles: Option<Value>,
    /// `?raw=true`: answer with the job's traces instead of its output.
    /// The host sets it only for a caller its tooling rule lets in (D47).
    pub raw: bool,
    /// The descriptors of the files the request uploaded (D43, D45), each
    /// already in `payload` under its name. The job's data lists their ids
    /// under `_uploads`, so a retry is the same request (D44); a repeat that
    /// runs nothing lets go of them.
    pub uploads: Vec<Value>,
}

/// How to answer a declared route.
#[derive(Clone, Debug)]
pub struct RouteAnswer {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    /// Null for `204`, which answers with no body.
    pub body: Value,
}

/// Runs a declared route's workflow and builds the answer.
pub fn run_declared_route(
    engine: &dyn IWorkflowEngine,
    bp: &WorkflowBlueprint,
    route: &DeclaredRoute,
    opts: &EngineOptions,
    req: RouteRequest,
) -> RouteAnswer {
    let mut payload = req.payload;
    let job_id = choose_job_id(opts, &req.job_id_candidates);
    payload.insert("job_id".to_string(), Value::String(job_id));
    let client_ip = if req.client_ip.is_empty() {
        "127.0.0.1".to_string()
    } else {
        req.client_ip
    };
    payload.insert("client_host".to_string(), Value::String(client_ip.clone()));
    payload.insert("client_ip".to_string(), Value::String(client_ip));
    apply_injections(
        &mut payload,
        req.injections.as_ref(),
        req.auth_claims.as_ref(),
    );
    apply_caller(
        &mut payload,
        req.auth.as_ref(),
        req.client_id.as_ref(),
        req.user_id.as_ref(),
        req.roles.as_ref(),
    );
    let upload_ids: Vec<Value> = req
        .uploads
        .iter()
        .filter_map(|d| d.get("id").cloned())
        .collect();
    if !upload_ids.is_empty() {
        // Set after apply_injections, which drops a client's `_uploads`.
        payload.insert(UPLOADS.to_string(), Value::Array(upload_ids.clone()));
    }

    let start = Instant::now();
    let res = engine.execute_endpoint_sync(
        &route.workflow_name,
        Some(&route.endpoint),
        &route.route,
        &route.method,
        payload,
    );
    let duration_ms = start.elapsed().as_micros() as f64 / 1000.0;
    if !upload_ids.is_empty() {
        // A repeat (D32) is answered, or refused, without a run: no activity
        // reads this request's files (D44).
        let ran = match &res {
            Ok(st) => st.data.get(UPLOADS) == Some(&Value::Array(upload_ids.clone())),
            Err((Some(st), _)) => st.data.get(UPLOADS) == Some(&Value::Array(upload_ids.clone())),
            Err((None, _)) => false,
        };
        if !ran {
            for d in &req.uploads {
                crate::uploads::discard_file(d);
            }
        }
    }

    let mut headers = BTreeMap::new();
    let mut job_headers = |st: &ExecutionState| {
        // A failure's answer carries the headers of the `exceptions` entry
        // or global handler that mapped it (the tutorial's 1), under the
        // job's own.
        if matches!(
            st.status,
            ExecutionStatus::Failed | ExecutionStatus::RolledBack
        ) {
            headers.extend(st.error_headers.clone());
        }
        headers.insert("X-Job-ID".to_string(), st.job_id.clone());
        if !is_job_id_refusal(Some(st)) {
            headers.insert(
                "X-Execution-Status".to_string(),
                st.status.as_str().to_string(),
            );
        }
        headers.insert(
            "X-Execution-Duration-Ms".to_string(),
            format!("{:.2}", duration_ms),
        );
    };

    let (status, body) = match res {
        Ok(state) => {
            job_headers(&state);
            let code = answer_code(&state, route.status_code);
            if state.status == ExecutionStatus::Failed
                || state.status == ExecutionStatus::RolledBack
            {
                failure_body(Some(&state), state.error.as_deref(), opts)
            } else if state.status == ExecutionStatus::AwaitingSignal {
                // The real output so far, as a declared route answers (D5).
                let paused = paused_answer(bp, &state, state.route_output.clone());
                headers.extend(paused.headers);
                (paused.status, paused.body)
            } else if code == 204 {
                // No Content: the body stays empty, raw or not.
                (code, Value::Null)
            } else if req.raw {
                let traces = public_traces(bp, &state.traces);
                (
                    code,
                    Value::Object(vmap! {
                        "job_id" => state.job_id.clone(),
                        "workflow_name" => state.workflow_name.clone(),
                        "route" => route.route.clone(),
                        "method" => route.method.clone(),
                        "status" => state.status.as_str(),
                        "data" => Value::Object(public_data(bp, &state.data)),
                        "traces" => Value::Array(traces),
                    }),
                )
            } else {
                // A declared route responds with the real output; the stored
                // state is masked (decision D5).
                let out = state
                    .route_output
                    .clone()
                    .unwrap_or_else(|| public_data(bp, &state.data));
                (code, Value::Object(out))
            }
        }
        Err((state, err)) => {
            if let Some(ref st) = state {
                job_headers(st);
            }
            failure_body(state.as_ref(), Some(&err), opts)
        }
    };
    RouteAnswer {
        status,
        headers,
        body,
    }
}

/// Runs a declared route that takes files (`files:`, D43, D45) on a
/// `multipart/form-data` body, and builds the answer as
/// [`run_declared_route`] does. `content_type` is the request's header and
/// `body` all of it: a host refuses a `Content-Length` over
/// [`crate::uploads::body_cap`] before it reads the body, and reads no more.
/// The form's text fields go under `req.payload`'s values (the query's and
/// the path's), and each file's descriptor over them; a text field `job_id`
/// is a candidate after the host's (D32). The files are kept in the
/// process's store under `owner` (the engine's), which lets go of them when
/// the engine closes. An upload the route can't take is answered 415, 413
/// or 400 before a job starts, and keeps nothing. A route without files
/// runs as [`run_declared_route`].
#[allow(clippy::too_many_arguments)]
pub fn run_upload_route(
    engine: &dyn IWorkflowEngine,
    bp: &WorkflowBlueprint,
    route: &DeclaredRoute,
    opts: &EngineOptions,
    mut req: RouteRequest,
    owner: &str,
    content_type: &str,
    body: &[u8],
) -> RouteAnswer {
    if route.endpoint.files.is_empty() {
        return run_declared_route(engine, bp, route, opts, req);
    }
    let up = match crate::uploads::take(&route.endpoint.files, owner, content_type, body) {
        Ok(up) => up,
        Err(refusal) => return upload_refused(refusal),
    };
    if let Some(Value::String(id)) = up.fields.get("job_id") {
        req.job_id_candidates.push(id.clone());
    }
    let mut payload = up.fields;
    for (k, v) in std::mem::take(&mut req.payload).into_iter() {
        payload.insert(k, v);
    }
    // Last, so neither the query nor the path replaces a file.
    for (k, v) in up.files.into_iter() {
        payload.insert(k, v);
    }
    req.payload = payload;
    req.uploads = up.descriptors;
    run_declared_route(engine, bp, route, opts, req)
}

/// Runs a workflow for `POST <prefix>/execute` and builds the answer: the
/// job's data (masked, D5), its traces too with `?raw=1`, the failure for a
/// failed job, and the paused answer for a job waiting for a signal (D24).
pub fn run_execute(
    engine: &dyn IWorkflowEngine,
    bp: &WorkflowBlueprint,
    opts: &EngineOptions,
    req: RouteRequest,
) -> RouteAnswer {
    let mut payload = req.payload;
    let job_id = choose_job_id(opts, &req.job_id_candidates);
    payload.insert("job_id".to_string(), Value::String(job_id));
    let client_ip = if req.client_ip.is_empty() {
        "127.0.0.1".to_string()
    } else {
        req.client_ip
    };
    payload.insert("client_host".to_string(), Value::String(client_ip.clone()));
    payload.insert("client_ip".to_string(), Value::String(client_ip));
    apply_injections(
        &mut payload,
        req.injections.as_ref(),
        req.auth_claims.as_ref(),
    );
    apply_caller(
        &mut payload,
        req.auth.as_ref(),
        req.client_id.as_ref(),
        req.user_id.as_ref(),
        req.roles.as_ref(),
    );

    let start = Instant::now();
    let res = engine.execute_sync(&bp.workflow_name, payload);
    let duration_ms = start.elapsed().as_micros() as f64 / 1000.0;
    let mut headers = BTreeMap::new();
    let mut job_headers = |st: &ExecutionState| {
        // A failure's answer carries the headers of the `exceptions` entry
        // or global handler that mapped it (the tutorial's 1), under the
        // job's own.
        if matches!(
            st.status,
            ExecutionStatus::Failed | ExecutionStatus::RolledBack
        ) {
            headers.extend(st.error_headers.clone());
        }
        headers.insert("X-Job-ID".to_string(), st.job_id.clone());
        if !is_job_id_refusal(Some(st)) {
            headers.insert(
                "X-Execution-Status".to_string(),
                st.status.as_str().to_string(),
            );
        }
        headers.insert(
            "X-Execution-Duration-Ms".to_string(),
            format!("{:.2}", duration_ms),
        );
    };
    let (status, body) = match res {
        Ok(state) => {
            job_headers(&state);
            match state.status {
                ExecutionStatus::Failed | ExecutionStatus::RolledBack => {
                    failure_body(Some(&state), state.error.as_deref(), opts)
                }
                ExecutionStatus::AwaitingSignal => {
                    let output = state.output_data.as_ref().map(|od| public_data(bp, od));
                    let paused = paused_answer(bp, &state, output);
                    headers.extend(paused.headers);
                    (paused.status, paused.body)
                }
                _ if req.raw => (
                    200,
                    Value::Object(vmap! {
                        "job_id" => state.job_id.clone(),
                        "workflow_name" => state.workflow_name.clone(),
                        "status" => state.status.as_str(),
                        "data" => Value::Object(public_data(bp, &state.data)),
                        "traces" => Value::Array(public_traces(bp, &state.traces)),
                    }),
                ),
                _ => (200, Value::Object(public_data(bp, &state.data))),
            }
        }
        Err((state, err)) => {
            if let Some(ref st) = state {
                job_headers(st);
            }
            failure_body(state.as_ref(), Some(&err), opts)
        }
    };
    RouteAnswer {
        status,
        headers,
        body,
    }
}

// --- D24: waiting for a signal -------------------------------------------

/// Who calls a lookup or signal route (D24), as the host read the request.
#[derive(Clone, Debug, Default)]
pub struct Caller {
    /// The request carries the engine API key, or the engine has none.
    pub api_key_ok: bool,
    /// The verified claims an auth middleware recorded (`auth_claims`).
    pub claims: Option<ValueMap>,
    /// The caller's roles (D31).
    pub roles: Vec<String>,
}

impl Caller {
    /// From what middleware stored on the request: `auth_claims`, and
    /// `roles` (else the claims' `roles` or `role`).
    pub fn from_context(
        api_key_ok: bool,
        auth_claims: Option<&Value>,
        roles: Option<&Value>,
    ) -> Self {
        let claims = auth_claims.and_then(|v| v.as_object()).cloned();
        let listed = |v: Option<&Value>| -> Vec<String> {
            match v {
                Some(Value::Array(items)) => items.iter().map(|i| i.to_display_string()).collect(),
                Some(Value::Null) | None => Vec::new(),
                Some(v) => vec![v.to_display_string()],
            }
        };
        let roles = match roles {
            Some(Value::Array(_)) => listed(roles),
            _ => claims
                .as_ref()
                .map(|c| listed(c.get("roles").or_else(|| c.get("role"))))
                .unwrap_or_default(),
        };
        Self {
            api_key_ok,
            claims,
            roles,
        }
    }

    /// The verified subject.
    pub fn sub(&self) -> Option<String> {
        self.claims
            .as_ref()
            .and_then(|c| c.get("sub"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    fn holds_any(&self, roles: &[String]) -> bool {
        roles.iter().any(|r| self.roles.contains(r))
    }
}

/// The verified `sub` of whoever started the job, as it recorded it.
fn started_by(state: &ExecutionState) -> Option<String> {
    state
        .data
        .get("_auth_claims")
        .and_then(|c| c.get("sub"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The wait a job is paused at, read from its blueprint.
fn current_wait(bp: &WorkflowBlueprint, state: &ExecutionState) -> Option<SignalWait> {
    if state.status != ExecutionStatus::AwaitingSignal {
        return None;
    }
    bp.find_step(&state.current_step_id)
        .and_then(|s| s.signal_wait())
}

/// Where a job is looked up (D24): `<prefix>/result/<job_id>`.
pub fn status_url(bp: &WorkflowBlueprint, job_id: &str) -> String {
    format!("{}/result/{}", bp.api_prefix(), job_id)
}

/// An upload a route can't take (D43, D45), answered before a job starts:
/// `{error, detail, status_code}`, with no job ID.
pub fn upload_refused(refusal: crate::uploads::Refusal) -> RouteAnswer {
    let (status, error, detail) = refusal;
    RouteAnswer {
        status,
        headers: BTreeMap::new(),
        body: Value::Object(vmap! {
            "error" => error,
            "detail" => detail,
            "status_code" => status as i64,
        }),
    }
}

fn error_answer(status: u16, error: &str, detail: &str) -> RouteAnswer {
    RouteAnswer {
        status,
        headers: BTreeMap::new(),
        body: Value::Object(vmap! { "error" => error, "detail" => detail }),
    }
}

fn unauthorized() -> RouteAnswer {
    RouteAnswer {
        status: 401,
        headers: BTreeMap::new(),
        body: Value::Object(vmap! { "error" => "Unauthorized API Key" }),
    }
}

/// The answer for a job waiting for a signal (D24): `202` with where to
/// look it up, the wait's name and when it times out, and `output`, what
/// the route returned before the wait (a prompt to the client), when it
/// returned something. Never a signal URL: whoever started the job mustn't
/// be handed the means to approve it.
pub fn paused_answer(
    bp: &WorkflowBlueprint,
    state: &ExecutionState,
    output: Option<ValueMap>,
) -> RouteAnswer {
    let wait = state
        .traces
        .iter()
        .rev()
        .find(|t| t.status == ExecutionStatus::AwaitingSignal.as_str());
    let field = |k: &str| {
        wait.and_then(|t| t.output_payload.get(k))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let url = status_url(bp, &state.job_id);
    let mut headers = BTreeMap::new();
    headers.insert("Location".to_string(), url.clone());
    headers.insert("X-Job-ID".to_string(), state.job_id.clone());
    headers.insert(
        "X-Execution-Status".to_string(),
        state.status.as_str().to_string(),
    );
    let mut body = vmap! {
        "job_id" => state.job_id.clone(),
        "status" => state.status.as_str(),
        "waiting_for" => field("signal"),
        "expires_at" => field("expires_at"),
        "status_url" => url,
    };
    if let Some(out) = output.filter(|o| !o.is_empty()) {
        body.insert("output".to_string(), Value::Object(out));
    }
    RouteAnswer {
        status: 202,
        headers,
        body: Value::Object(body),
    }
}

/// `GET <prefix>/result/<job_id>` (D24): `202` with the paused body while
/// the job waits (or runs), `200` with what the request that started it
/// would have answered once it completed, the failure once it failed, and
/// `404` for a job this workflow doesn't have. Masked fields stay masked.
/// Who may look: whoever started the job (by its verified `sub`), a caller
/// with the wait's `roles`, or the engine API key.
pub fn result_answer(
    engine: &dyn IWorkflowEngine,
    bp: &WorkflowBlueprint,
    opts: &EngineOptions,
    job_id: &str,
    caller: &Caller,
) -> RouteAnswer {
    if !caller.api_key_ok && caller.claims.is_none() {
        return unauthorized();
    }
    let not_found = || error_answer(404, "NotFound", &format!("Job '{}' not found", job_id));
    let Some(state) = engine
        .get_execution_state(job_id)
        .ok()
        .filter(|s| s.workflow_name == bp.workflow_name)
    else {
        return not_found();
    };
    let allowed = caller.api_key_ok
        || caller.sub().is_some_and(|s| Some(s) == started_by(&state))
        || current_wait(bp, &state)
            .is_some_and(|w| !w.roles.is_empty() && caller.holds_any(&w.roles));
    if !allowed {
        return error_answer(
            403,
            "Forbidden",
            "Only whoever started the job, a caller with the wait's roles, or the engine API key can look it up.",
        );
    }
    let mut headers = BTreeMap::new();
    headers.insert("X-Job-ID".to_string(), state.job_id.clone());
    headers.insert(
        "X-Execution-Status".to_string(),
        state.status.as_str().to_string(),
    );
    let (status, body) = match state.status {
        ExecutionStatus::AwaitingSignal => {
            let output = state.output_data.as_ref().map(|od| public_data(bp, od));
            return paused_answer(bp, &state, output);
        }
        ExecutionStatus::Failed | ExecutionStatus::RolledBack => {
            failure_body(Some(&state), state.error.as_deref(), opts)
        }
        ExecutionStatus::Completed | ExecutionStatus::Cancelled => {
            // `/execute` answers with the data; a declared route (or
            // `/initiate`'s job) with its output when it has one.
            let out = match &state.output_data {
                Some(od) if !state.route.is_empty() && !od.is_empty() => public_data(bp, od),
                _ => public_data(bp, &state.data),
            };
            (200, Value::Object(out))
        }
        _ => {
            let url = status_url(bp, &state.job_id);
            headers.insert("Location".to_string(), url.clone());
            (
                202,
                Value::Object(vmap! {
                    "job_id" => state.job_id.clone(),
                    "status" => state.status.as_str(),
                    "waiting_for" => Value::Null,
                    "expires_at" => Value::Null,
                    "status_url" => url,
                }),
            )
        }
    };
    RouteAnswer {
        status,
        headers,
        body,
    }
}

/// `POST <prefix>/signal/<job_id>` (D24): a person's signal. The job
/// resumes inside the request, which answers `200` with `{job_id, status,
/// output}`. A wait with `roles` takes the signal only from a caller whose
/// verified claims hold one of them; otherwise the engine API key is needed.
/// Whoever started the job can't send it (`403`) unless the wait has
/// `allow_self`. `409` for a wrong name, `404` when no wait is open.
pub fn signal_answer(
    engine: &dyn IWorkflowEngine,
    bp: &WorkflowBlueprint,
    opts: &EngineOptions,
    job_id: &str,
    name: &str,
    data: ValueMap,
    caller: &Caller,
) -> RouteAnswer {
    let state = engine
        .get_execution_state(job_id)
        .ok()
        .filter(|s| s.workflow_name == bp.workflow_name);
    let wait = state.as_ref().and_then(|s| current_wait(bp, s));
    match &wait {
        Some(w) if !w.roles.is_empty() => {
            if !caller.holds_any(&w.roles) {
                return error_answer(
                    403,
                    "Forbidden",
                    &format!(
                        "The signal {:?} needs one of the roles {}.",
                        w.name,
                        w.roles.join(", ")
                    ),
                );
            }
        }
        _ => {
            if !caller.api_key_ok {
                return unauthorized();
            }
        }
    }
    if let (Some(w), Some(st)) = (&wait, &state) {
        if !w.allow_self && caller.sub().is_some_and(|s| Some(s) == started_by(st)) {
            return error_answer(
                403,
                "Forbidden",
                "Whoever started the job can't send its signal (allow_self: true allows it).",
            );
        }
    }
    let by = caller.claims.clone().unwrap_or_default();
    match engine.signal(job_id, name, data, by) {
        Ok(state) => {
            if state.status == ExecutionStatus::Failed
                || state.status == ExecutionStatus::RolledBack
            {
                let (status, body) = failure_body(Some(&state), state.error.as_deref(), opts);
                return RouteAnswer {
                    status,
                    headers: BTreeMap::new(),
                    body,
                };
            }
            let mut headers = BTreeMap::new();
            headers.insert("X-Job-ID".to_string(), state.job_id.clone());
            headers.insert(
                "X-Execution-Status".to_string(),
                state.status.as_str().to_string(),
            );
            let out = state
                .output_data
                .as_ref()
                .map(|od| public_data(bp, od))
                .unwrap_or_default();
            RouteAnswer {
                status: 200,
                headers,
                body: Value::Object(vmap! {
                    "job_id" => state.job_id.clone(),
                    "status" => state.status.as_str(),
                    "output" => Value::Object(out),
                }),
            }
        }
        Err((_, e)) if e == ERR_NO_SUSPENSION => error_answer(404, "NoSuspension", &e),
        Err((_, e)) if e == ERR_SIGNAL_MISMATCH => error_answer(409, "SignalMismatch", &e),
        Err((_, e)) if e.starts_with(ERR_SIGNAL_DATA) => {
            // The job still waits (D37): the answer says so, with its ID.
            let detail = e
                .strip_prefix(ERR_SIGNAL_DATA)
                .unwrap_or(&e)
                .trim_start_matches(':')
                .trim();
            let mut answer = error_answer(
                422,
                ERR_SIGNAL_DATA,
                &format!("The signal's data doesn't fit the wait: {}.", detail),
            );
            if let Value::Object(body) = &mut answer.body {
                body.insert("job_id".to_string(), Value::String(job_id.to_string()));
                body.insert(
                    "status".to_string(),
                    Value::String(ExecutionStatus::AwaitingSignal.as_str().to_string()),
                );
            }
            answer
                .headers
                .insert("X-Job-ID".to_string(), job_id.to_string());
            answer
        }
        Err((state, e)) => {
            let (status, body) = failure_body(state.as_ref(), Some(&e), opts);
            RouteAnswer {
                status,
                headers: BTreeMap::new(),
                body,
            }
        }
    }
}

/// A header, by name in any case.
fn header_of<'a>(headers: &'a BTreeMap<String, String>, name: &str) -> &'a str {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
        .unwrap_or("")
}

/// The value at a dotted path in a JSON body (`data.object.id`).
fn at_path<'a>(body: &'a ValueMap, path: &str) -> Option<&'a Value> {
    let mut parts = path.split('.');
    let mut cur = body.get(parts.next()?)?;
    for p in parts {
        cur = cur.as_object()?.get(p)?;
    }
    Some(cur)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

/// Checks a webhook's request against the wait's `verify`, in constant
/// time. The secret is read from its environment variable on each request;
/// an unset or empty one refuses everything.
pub fn webhook_verified(
    verify: &SignalVerify,
    headers: &BTreeMap<String, String>,
    raw_body: &[u8],
) -> bool {
    let secret = crate::env::var(verify.secret_env()).unwrap_or_default();
    if secret.is_empty() {
        eprintln!(
            "octopus: webhook verify: {} is not set, so every request is refused",
            verify.secret_env()
        );
        return false;
    }
    let given = header_of(headers, verify.header());
    match verify {
        SignalVerify::ApiKey { .. } => constant_time_eq(given.as_bytes(), secret.as_bytes()),
        SignalVerify::HmacSha256 { .. } => {
            let given = given
                .strip_prefix("sha256=")
                .unwrap_or(given)
                .to_ascii_lowercase();
            let want = hex(&hmac_sha256(secret.as_bytes(), raw_body));
            constant_time_eq(given.as_bytes(), want.as_bytes())
        }
    }
}

/// `POST <prefix>/webhook/<name>` (the shared URL, which finds the job by
/// `correlate`) and `POST <prefix>/webhook/<name>/<job_id>` (the job's own
/// URL), D24. In order: the raw body is verified (`401`, nothing kept); an
/// event not in `events` answers `200 {"ignored": true}`; the job's wait is
/// taken and the job resumes in the background (`202 {"job_id", "status":
/// "accepted"}`); a second delivery answers `200 {"status":
/// "already_received"}`; a signal for a wait not reached yet is kept
/// (`202`).
pub fn webhook_answer(
    engine: &dyn IWorkflowEngine,
    bp: &WorkflowBlueprint,
    name: &str,
    job_id: Option<&str>,
    headers: &BTreeMap<String, String>,
    raw_body: &[u8],
) -> RouteAnswer {
    let Some(step) = bp.webhook_step(name) else {
        return error_answer(
            404,
            "NotFound",
            &format!("No webhook wait is named {:?}.", name),
        );
    };
    let wait = step.signal_wait().expect("a webhook step waits");
    let Some(verify) = wait.verify.as_ref() else {
        return error_answer(404, "NotFound", "The wait has no verify.");
    };
    if !webhook_verified(verify, headers, raw_body) {
        return error_answer(
            401,
            "Unauthorized",
            "The webhook's signature or key is wrong.",
        );
    }
    let body = if raw_body.iter().all(|b| b.is_ascii_whitespace()) {
        ValueMap::new()
    } else {
        match std::str::from_utf8(raw_body).ok().map(Value::parse_json) {
            Some(Ok(Value::Object(m))) => m,
            _ => {
                return error_answer(
                    400,
                    "MalformedJsonException",
                    "A webhook's body must be a JSON object.",
                )
            }
        }
    };
    let event = if wait.event_field.is_empty() {
        wait.name.clone()
    } else {
        at_path(&body, &wait.event_field)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    if !wait.accepted_events().contains(&event) {
        return RouteAnswer {
            status: 200,
            headers: BTreeMap::new(),
            body: Value::Object(vmap! { "ignored" => true }),
        };
    }
    let correlation = match (job_id, &wait.correlate) {
        (Some(_), _) => None,
        (None, None) => {
            return error_answer(
                404,
                "NotFound",
                &format!(
                    "The wait {:?} has no correlate, so only each job's own URL ({}/webhook/{}/<job_id>) works.",
                    name,
                    bp.api_prefix(),
                    name
                ),
            )
        }
        (None, Some(c)) => match correlation_text(at_path(&body, &c.body)) {
            Some(v) => Some(v),
            None => {
                return error_answer(
                    400,
                    "CorrelationMissing",
                    &format!("The body has no value at {:?} to find the job by.", c.body),
                )
            }
        },
    };
    let delivery = WebhookDelivery {
        workflow_name: bp.workflow_name.clone(),
        step_id: step.id.clone(),
        timeout_seconds: step.timeout_seconds,
        wait: wait.clone(),
        job_id: job_id.map(str::to_string),
        correlation,
        event,
        data: body,
    };
    let ok = |status: u16, body: Value| RouteAnswer {
        status,
        headers: BTreeMap::new(),
        body,
    };
    match engine.deliver_webhook(delivery) {
        Ok(WebhookOutcome::Accepted { job_id }) => ok(
            202,
            Value::Object(vmap! { "job_id" => job_id, "status" => "accepted" }),
        ),
        Ok(WebhookOutcome::Kept) => {
            let mut body = vmap! { "status" => "accepted" };
            if let Some(id) = job_id {
                body.insert("job_id".to_string(), Value::String(id.to_string()));
            }
            ok(202, Value::Object(body))
        }
        Ok(WebhookOutcome::AlreadyReceived) => {
            ok(200, Value::Object(vmap! { "status" => "already_received" }))
        }
        Err(e) => error_answer(404, "NotFound", &e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(allow_ids: bool, expose: bool) -> EngineOptions {
        EngineOptions {
            allow_client_job_ids: allow_ids,
            expose_error_details: expose,
            ..Default::default()
        }
    }

    #[test]
    fn a_route_that_runs_a_wait_can_answer_202() {
        let bp = WorkflowBlueprint::from_yaml_str(
            "workflow_name: refunds\nsteps:\n  - id: top\n    await_signal: approve\napi:\n  - route: /refund\n    steps:\n      - id: check\n        activity: Check\n        condition:\n          rule: \"amount > 10\"\n          then_steps:\n            - id: ask\n              human_step: approve\n  - route: /quote\n    steps:\n      - id: price\n        activity: Price\n  - route: /legacy\n",
        )
        .unwrap();
        let waits: Vec<bool> = bp.api.iter().map(|ep| route_can_wait(&bp, ep)).collect();
        // A wait in a branch counts; a route without steps runs the blueprint's.
        assert_eq!(waits, vec![true, false, true]);
    }

    #[test]
    fn client_job_ids_only_when_allowed_and_valid() {
        let ids = vec![String::new(), "bad id!".to_string(), "job-7".to_string()];
        assert_eq!(choose_job_id(&opts(true, false), &ids), "job-7");
        assert_ne!(choose_job_id(&opts(false, false), &ids), "job-7");
        assert!(!is_valid_client_job_id(&"x".repeat(129)));
    }

    #[test]
    fn unexpected_errors_are_hidden_unless_exposed() {
        let state = ExecutionState {
            job_id: "j1".into(),
            status: ExecutionStatus::Failed,
            error: Some("db password wrong".into()),
            ..Default::default()
        };
        let (code, body) =
            failure_body(Some(&state), Some("db password wrong"), &opts(false, false));
        assert_eq!(code, 500);
        let detail = body.as_object().unwrap()["detail"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(detail, "An internal error occurred (reference j1).");
        let (_, body) = failure_body(Some(&state), None, &opts(false, true));
        assert_eq!(
            body.as_object().unwrap()["detail"].as_str(),
            Some("db password wrong")
        );

        let raised = ExecutionState {
            error_type: Some("OutOfStock".into()),
            error_code: Some(409),
            ..state
        };
        let (code, body) = failure_body(Some(&raised), None, &opts(false, false));
        assert_eq!(code, 409);
        assert_eq!(
            body.as_object().unwrap()["error"].as_str(),
            Some("OutOfStock")
        );
        assert_eq!(
            body.as_object().unwrap()["detail"].as_str(),
            Some("db password wrong")
        );
    }

    #[test]
    fn injections_replace_what_the_client_sent() {
        let mut payload = ValueMap::new();
        payload.insert("_injected_role".into(), Value::String("admin".into()));
        payload.insert("_auth_claims".into(), Value::String("forged".into()));
        payload.insert(UPLOADS.into(), Value::Array(vec![Value::from("forged")]));
        let inj = Value::Object(vmap! { "user_id" => "u1" });
        apply_injections(&mut payload, Some(&inj), None);
        assert!(!payload.contains_key("_injected_role"));
        assert!(!payload.contains_key("_auth_claims"));
        assert!(!payload.contains_key(UPLOADS));
        assert_eq!(payload["_injected_user_id"].as_str(), Some("u1"));
        // D33: never under the bare name.
        assert!(!payload.contains_key("user_id"));
        let bp = WorkflowBlueprint::default();
        assert!(!public_data(&bp, &payload).contains_key("_injected_user_id"));
    }
}
