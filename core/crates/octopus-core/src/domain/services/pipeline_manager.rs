use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::crypto::{format_rfc3339_nano, new_job_id, now_utc, sha256};
use crate::domain::models::{
    step_retry_policy, to_int, APIEndpointConfig, CompensationRecord, EngineOptions,
    ExecutionState, ExecutionStatus, LiveEvent, MiddlewareExceptionConfig, RetryPolicy, SignalWait,
    StepExecutionTrace, Suspension, WebhookDelivery, WebhookOutcome, WorkflowBlueprint,
    WorkflowStep, SETTLE_ACTIVITY,
};
use crate::domain::ports::{
    IActivityExecutor, IAsyncActivityDispatcher, IBlueprintRepository, IStateStore,
    ISuspensionStore, IWorkflowEngine,
};
use crate::domain::services::condition_evaluator::ConditionEvaluator;
use crate::domain::services::idempotency_manager::IdempotencyManager;
use crate::domain::services::masking_service::{copy_map_recursive, mask_payload};
use crate::domain::services::middleware::OctopusMiddlewareError;
use crate::domain::services::routes::{answer_code, route_success_code, SIGNAL_PATHS};
use crate::domain::services::saga_manager::{
    compensation_dispatch_id, compensation_error, compensation_trace_id, SagaAction, SagaManager,
    COMPENSATED,
};
use crate::json::{Value, ValueMap};
use crate::vmap;

pub const ERR_NO_SUSPENSION: &str = "no workflow is awaiting a signal for this job";
pub const ERR_SIGNAL_MISMATCH: &str = "the workflow is waiting for a different signal";
/// The start of the error for a signal whose data doesn't fit the wait's
/// `fields` (D37); the problems follow. The wait stays open.
pub const ERR_SIGNAL_DATA: &str = "SignalDataInvalid";

/// Where a job keeps who started it and what they sent (D32): `{caller:
/// {auth, client_id, user_id}, sha256}`. Answers leave it out
/// (`routes::public_data`), and a wait's `input` keeps it.
pub const JOB_ORIGIN: &str = "_job_origin";

/// Where a request's data lists the ids of the files it uploaded (D43,
/// D44), set by the SDK that took them: [`request_origin`] counts each of
/// those files by what the client sent, without its id.
pub const UPLOADS: &str = "_uploads";

/// D32's refusals of a repeated job ID, as `(error type, code)`.
pub const JOB_ID_IN_USE: (&str, u16) = ("JobIdInUse", 409);
pub const JOB_ID_REUSED: (&str, u16) = ("JobIdReused", 422);
pub const JOB_IN_PROGRESS: (&str, u16) = ("JobInProgress", 409);

/// Who sent a request and what (D32). The caller is what auth middleware
/// recorded (D30): `_injected_auth`, `_injected_client_id`, and the verified
/// claims' `sub` as `user_id`; each null when nobody authenticated, so every
/// such caller is the same one. The fingerprint is the SHA-256 of the
/// client's fields as canonical JSON (sorted keys, no spaces): every key
/// but `job_id`, `client_ip`, `client_host`, those starting with `_`, which
/// the engine and its middleware own, and those holding what middleware
/// recorded for them, under `_injected_<key>` or in `_auth_claims` (a
/// token's claims copied under their bare names, whose `iat` and `exp`
/// change with every token). A file the request uploaded, one whose
/// descriptor's `id` is listed under `_uploads`, counts without that id,
/// which the SDK gives each upload (D44).
pub fn request_origin(payload: &ValueMap) -> Value {
    let claims = match payload.get("_auth_claims") {
        Some(Value::Object(c)) => Some(c),
        _ => None,
    };
    let from_middleware = |k: &str, v: &Value| {
        payload.get(&format!("_injected_{}", k)) == Some(v)
            || claims.and_then(|c| c.get(k)) == Some(v)
    };
    let ids: Vec<&Value> = match payload.get(UPLOADS) {
        Some(Value::Array(ids)) => ids
            .iter()
            .filter(|i| matches!(i, Value::String(_)))
            .collect(),
        _ => Vec::new(),
    };
    // An uploaded file as the client sent it: its descriptor without the id
    // it was given, new with each upload.
    fn as_sent(v: &Value, ids: &[&Value]) -> Value {
        match v {
            Value::Object(d) if d.get("id").is_some_and(|id| ids.contains(&id)) => Value::Object(
                d.iter()
                    .filter(|(k, _)| k.as_str() != "id")
                    .map(|(k, x)| (k.clone(), x.clone()))
                    .collect(),
            ),
            Value::Array(items) => Value::Array(items.iter().map(|x| as_sent(x, ids)).collect()),
            _ => v.clone(),
        }
    }
    let sent: ValueMap = payload
        .iter()
        .filter(|(k, v)| {
            !k.starts_with('_')
                && !matches!(k.as_str(), "job_id" | "client_ip" | "client_host")
                && !from_middleware(k, v)
        })
        .map(|(k, v)| (k.clone(), as_sent(v, &ids)))
        .collect();
    let hash: String = sha256(Value::Object(sent).to_json_string().as_bytes())
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect();
    let user_id = payload
        .get("_auth_claims")
        .and_then(|c| c.get("sub"))
        .cloned()
        .unwrap_or(Value::Null);
    let field = |k: &str| payload.get(k).cloned().unwrap_or(Value::Null);
    Value::Object(vmap! {
        "caller" => Value::Object(vmap! {
            "auth" => field("_injected_auth"),
            "client_id" => field("_injected_client_id"),
            "user_id" => user_id,
        }),
        "sha256" => hash,
    })
}

/// A refusal of a repeated job ID (D32), as a run's error: a state that is
/// never saved, carrying the error's type and code and nothing of the job.
fn job_id_refusal(
    job_id: &str,
    workflow_name: &str,
    (error_type, code): (&str, u16),
) -> (Option<ExecutionState>, String) {
    let msg = match error_type {
        "JobIdReused" => format!(
            "Job ID '{}' was already used for a different request.",
            job_id
        ),
        "JobInProgress" => format!("Job '{}' is still running.", job_id),
        _ => format!("Job ID '{}' is already in use.", job_id),
    };
    let st = ExecutionState {
        job_id: job_id.to_string(),
        workflow_name: workflow_name.to_string(),
        status: ExecutionStatus::Failed,
        error: Some(msg.clone()),
        error_code: Some(code as i32),
        error_type: Some(error_type.to_string()),
        ..Default::default()
    };
    (Some(st), msg)
}

/// What a request with a job ID the engine already has gets (D32).
enum Repeat {
    /// The first answer again (D6), or the paused answer of a job waiting
    /// for a signal (D24).
    Answer(Box<Result<ExecutionState, (Option<ExecutionState>, String)>>),
    Refuse((&'static str, u16)),
}

#[derive(Clone)]
struct AsyncOutcome {
    result: ValueMap,
    err: Option<String>,
    at: String,
}

/// A webhook's signal that came before its job reached the wait (D24).
struct EarlySignal {
    event: String,
    data: ValueMap,
    by: ValueMap,
    expires: Instant,
}

/// Webhook signals kept for a wait not reached yet, and the waits already
/// taken (so a second delivery answers `already_received`), each until its
/// retention ends: the wait's `timeout_seconds`, else an hour (a taken wait
/// at least an hour). Keyed by [`book_key`]. In memory: a restart forgets
/// them.
#[derive(Default)]
struct WebhookBook {
    early: HashMap<String, EarlySignal>,
    received: HashMap<String, Instant>,
}

impl WebhookBook {
    fn prune(&mut self) {
        let now = Instant::now();
        self.early.retain(|key, e| {
            let keep = e.expires > now;
            if !keep {
                eprintln!(
                    "octopus: dropped an early webhook signal ({}) that no job reached in time",
                    key.replace('\u{1f}', " / ")
                );
            }
            keep
        });
        self.received.retain(|_, until| *until > now);
    }
}

/// How long a taken webhook wait is remembered at least (an hour), so a
/// late duplicate on the shared URL answers `already_received` instead of
/// being kept for a later job with the same correlation value.
const TAKEN_FOR: u64 = 3600;

/// A wait restored from the job store whose timeout passed while no engine
/// ran times out this long after it is restored, so the host has time to
/// register its activities and blueprints first (D38).
const RESTORED_TIMEOUT_GRACE: Duration = Duration::from_secs(3);

/// How often a timeout whose workflow isn't loaded yet looks again (D38).
const TIMEOUT_RETRY: Duration = Duration::from_secs(1);

/// A wait's key in the [`WebhookBook`]: by its job (`job:<id>`) or by its
/// correlation value (`corr:<value>`).
fn book_key(workflow: &str, wait: &str, kind: &str, value: &str) -> String {
    format!("{}\u{1f}{}\u{1f}{}:{}", workflow, wait, kind, value)
}

/// The keys a suspended webhook wait is known by.
fn wait_keys(s: &Suspension) -> Vec<String> {
    let mut keys = vec![book_key(&s.workflow_name, &s.wait.name, "job", &s.job_id)];
    if !s.correlation.is_empty() {
        keys.push(book_key(
            &s.workflow_name,
            &s.wait.name,
            "corr",
            &s.correlation,
        ));
    }
    keys
}

/// A correlation value as text: a string as it is, a number as written.
pub fn correlation_text(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Int(i)) => Some(i.to_string()),
        Some(Value::Float(f)) => Some(Value::Float(*f).to_display_string()),
        _ => None,
    }
}

pub struct MemorySuspensions {
    by_id: Mutex<HashMap<String, Suspension>>,
}

impl MemorySuspensions {
    pub fn new() -> Self {
        Self {
            by_id: Mutex::new(HashMap::new()),
        }
    }
}

impl Default for MemorySuspensions {
    fn default() -> Self {
        Self::new()
    }
}

impl ISuspensionStore for MemorySuspensions {
    fn save(&self, s: Suspension) -> Result<(), String> {
        self.by_id.lock().unwrap().insert(s.job_id.clone(), s);
        Ok(())
    }

    fn take(&self, job_id: &str) -> Result<Suspension, String> {
        self.by_id
            .lock()
            .unwrap()
            .remove(job_id)
            .ok_or_else(|| ERR_NO_SUSPENSION.to_string())
    }

    fn list(&self) -> Result<Vec<Suspension>, String> {
        Ok(self.by_id.lock().unwrap().values().cloned().collect())
    }
}

pub struct PipelineManager {
    blueprint_repo: Arc<dyn IBlueprintRepository>,
    activity_executor: Arc<dyn IActivityExecutor>,
    state_store: RwLock<Arc<dyn IStateStore>>,
    async_dispatcher: RwLock<Option<Arc<dyn IAsyncActivityDispatcher>>>,
    condition_evaluator: ConditionEvaluator,
    saga_manager: SagaManager,
    idempotency_manager: IdempotencyManager,
    options: RwLock<EngineOptions>,
    suspensions: RwLock<Arc<dyn ISuspensionStore>>,
    /// Held while a wait is taken or saved, so a webhook signal and the job
    /// reaching its wait can't miss each other.
    webhooks: Mutex<WebhookBook>,
    timers: Mutex<HashMap<String, Arc<std::sync::atomic::AtomicBool>>>,
    save_mu: Mutex<()>,
    outcomes_mu: RwLock<(HashMap<String, AsyncOutcome>, Vec<String>)>,
    self_weak: RwLock<std::sync::Weak<PipelineManager>>,
    /// Job IDs this process is starting or running (D32), held from the
    /// repeat check until the run ends or pauses, so two requests with one
    /// ID can't both run.
    claims: Mutex<HashSet<String>>,
    /// Runs on background threads that may still write to the store: a 202's
    /// job, a webhook's resume, and async work when there's no dispatcher
    /// (D42).
    in_flight: Arc<crate::workers::InFlight>,
}

impl PipelineManager {
    pub fn new(
        repo: Arc<dyn IBlueprintRepository>,
        executor: Arc<dyn IActivityExecutor>,
        store: Arc<dyn IStateStore>,
    ) -> Arc<Self> {
        Self::new_with_dispatcher(repo, executor, store, None)
    }

    pub fn new_with_dispatcher(
        repo: Arc<dyn IBlueprintRepository>,
        executor: Arc<dyn IActivityExecutor>,
        store: Arc<dyn IStateStore>,
        dispatcher: Option<Arc<dyn IAsyncActivityDispatcher>>,
    ) -> Arc<Self> {
        let saga = SagaManager::new(Arc::clone(&executor));
        let p = Arc::new(Self {
            blueprint_repo: repo,
            activity_executor: executor,
            state_store: RwLock::new(store),
            async_dispatcher: RwLock::new(None),
            condition_evaluator: ConditionEvaluator::new(),
            saga_manager: saga,
            idempotency_manager: IdempotencyManager::new(10000, Duration::from_secs(3600)),
            options: RwLock::new(EngineOptions::default()),
            suspensions: RwLock::new(Arc::new(MemorySuspensions::new())),
            webhooks: Mutex::new(WebhookBook::default()),
            timers: Mutex::new(HashMap::new()),
            save_mu: Mutex::new(()),
            outcomes_mu: RwLock::new((HashMap::new(), Vec::new())),
            self_weak: RwLock::new(std::sync::Weak::new()),
            claims: Mutex::new(HashSet::new()),
            in_flight: crate::workers::InFlight::new(),
        });
        *p.self_weak.write().unwrap() = Arc::downgrade(&p);
        if let Some(d) = dispatcher {
            p.set_async_dispatcher(Some(d));
        }
        p
    }

    fn clone_handle(&self) -> Arc<Self> {
        self.self_weak
            .read()
            .unwrap()
            .upgrade()
            .expect("PipelineManager must be constructed via PipelineManager::new*")
    }

    pub fn set_async_dispatcher(&self, dispatcher: Option<Arc<dyn IAsyncActivityDispatcher>>) {
        if let Some(ref d) = dispatcher {
            let weak = self.self_weak.read().unwrap().clone();
            d.set_completion_hook(Arc::new(move |job_id, step_id, activity, result, err| {
                if let Some(pm) = weak.upgrade() {
                    pm.on_async_done(job_id, step_id, activity, result, err);
                }
            }));
        }
        *self.async_dispatcher.write().unwrap() = dispatcher;
    }

    /// Waits until the work this pipeline started in the background has
    /// finished (a 202's job, a webhook's resume, async steps, compensations
    /// and post-request activities, with the writes each makes), or
    /// `deadline` passes; true if it has (D42). A paused job's timer isn't
    /// work in flight: it fires when it's due.
    pub fn wait_idle(&self, deadline: Instant) -> bool {
        let dispatcher = self.async_dispatcher.read().unwrap().clone();
        // A 202's job may hand async steps to the dispatcher as it ends, so
        // the pipeline's own work first, then the dispatcher's.
        self.in_flight.wait_idle(deadline)
            && dispatcher.is_none_or(|d| d.wait_idle(deadline))
            && self.in_flight.wait_idle(deadline)
    }

    pub fn set_options(&self, opts: EngineOptions) {
        *self.options.write().unwrap() = opts;
    }

    /// The store the jobs are kept in now.
    pub fn state_store(&self) -> Arc<dyn IStateStore> {
        self.state_store.read().unwrap().clone()
    }

    pub fn set_state_store(&self, store: Arc<dyn IStateStore>) {
        let keeps_waits = store.waits().is_some();
        *self.state_store.write().unwrap() = store;
        if keeps_waits {
            self.restore_kept_waits();
        }
    }

    pub fn set_suspension_store(&self, store: Arc<dyn ISuspensionStore>) {
        *self.suspensions.write().unwrap() = store;
    }

    pub fn restore_suspensions(&self) -> Result<(), String> {
        self.restore_kept_waits();
        let list = self.suspensions.read().unwrap().list()?;
        for susp in list {
            self.schedule_timeout(&susp);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn run_steps(
        &self,
        bp: &WorkflowBlueprint,
        mut state: ExecutionState,
        mut steps: Vec<WorkflowStep>,
        mut step_index: usize,
        mut saga_actions: Vec<SagaAction>,
        pipeline_start_time: Instant,
        idem_key: &str,
    ) -> (ExecutionState, Option<String>) {
        let job_id = state.job_id.clone();

        while step_index < steps.len() {
            let step = steps[step_index].clone();
            state.current_index = step_index;
            state.current_step_id = step.id.clone();

            // Pause until a signal arrives (or the step's timeout passes),
            // unless a webhook's signal came first (D24).
            if let Some(wait) = step.signal_wait() {
                let mut book = self.webhooks.lock().unwrap();
                if let Some(early) = self.take_early(&mut book, bp, &state, &step, &wait) {
                    drop(book);
                    self.receive_signal(
                        &mut state,
                        &step.id,
                        &early.event,
                        early.data,
                        early.by,
                        false,
                    );
                    step_index += 1;
                    continue;
                }
                let rest = steps[step_index + 1..].to_vec();
                let out = self.suspend(bp, state, &step, wait, rest, saga_actions, idem_key);
                drop(book);
                return out;
            }

            // Pre-execution delay
            if step.delay_seconds > 0.0 {
                std::thread::sleep(Duration::from_secs_f64(step.delay_seconds));
            }

            // Early termination / settlement
            if step.terminate || step.settle {
                let reason = if step.reason.is_empty() {
                    "Workflow settled gracefully".to_string()
                } else {
                    step.reason.clone()
                };
                let mut out_payload = self.mask_step_payload(
                    &vmap! {
                        "settled" => true,
                        "reason" => reason,
                    },
                    Some(bp),
                    Some(&step),
                );
                // The code the route answers with (D29); never masked, as it
                // comes from the blueprint, not the job's data.
                if let Some(code) = step.status_code {
                    out_payload.insert("status_code".to_string(), Value::Int(code));
                }
                let now = now_utc();
                let trace = StepExecutionTrace {
                    step_id: step.id.clone(),
                    activity_name: SETTLE_ACTIVITY.to_string(),
                    status: "COMPLETED".to_string(),
                    is_async: false,
                    input_payload: ValueMap::new(),
                    output_payload: out_payload,
                    error_message: String::new(),
                    attempts: 0,
                    started_at: now.clone(),
                    finished_at: now,
                    duration_ms: 0.0,
                };
                state.traces.push(trace);
                state.status = ExecutionStatus::Completed;
                break;
            }

            // Declarative compensation trigger
            if step.compensate || step.rollback || step.trigger_compensation {
                let reason = if step.reason.is_empty() {
                    format!("Declarative compensation triggered at step '{}'", step.id)
                } else {
                    step.reason.clone()
                };
                // D34: the blueprint's own reason, shown, with the step's
                // status_code (400-599), else 500.
                state.error = Some(reason.clone());
                state.error_type = Some("Compensated".to_string());
                state.error_code = Some(step.status_code.map(|c| c as i32).unwrap_or(500));
                state.status = ExecutionStatus::RolledBack;

                self.compensate(bp, &mut state, &saga_actions);

                let now = now_utc();
                state.finished_at = Some(now);
                state.duration_ms = (pipeline_start_time.elapsed().as_micros() as f64) / 1000.0;
                record_answer_code(&mut state);
                let _ = self.save(&state, bp);
                self.emit(&job_id, "workflow_rolled_back", || {
                    self.snapshot(&state, bp).to_value()
                });
                return (state, Some(reason));
            }

            // Evaluate branching condition if present
            let has_branches = !step.get_then_steps().is_empty()
                || !step.get_else_steps().is_empty()
                || step.condition.is_some()
                || step.conditions.is_some()
                || !step.branching_step.is_empty();
            if has_branches {
                let eval_result = self.condition_evaluator.evaluate_step(&step, &state.data);
                let (branch_steps, mut branch) = if eval_result {
                    (step.get_then_steps().to_vec(), "then")
                } else {
                    (step.get_else_steps().to_vec(), "else")
                };
                if branch_steps.is_empty() {
                    branch = "skip";
                }
                let runs_work =
                    !step.activity.is_empty() || step.r#loop.is_some() || step.for_each.is_some();
                let skipped = runs_work && !eval_result;
                if !runs_work || skipped {
                    let now = now_utc();
                    let mut output_payload = vmap! {
                        "result" => eval_result,
                        "branch" => branch,
                    };
                    if skipped {
                        output_payload.insert("skipped".to_string(), Value::Bool(true));
                    }
                    state.traces.push(StepExecutionTrace {
                        step_id: step.id.clone(),
                        activity_name: "condition".to_string(),
                        status: "COMPLETED".to_string(),
                        is_async: false,
                        input_payload: self.mask_step_payload(
                            &self
                                .condition_evaluator
                                .condition_fields(&step, &state.data),
                            Some(bp),
                            Some(&step),
                        ),
                        output_payload,
                        error_message: String::new(),
                        attempts: 0,
                        started_at: now.clone(),
                        finished_at: now,
                        duration_ms: 0.0,
                    });
                }

                if !branch_steps.is_empty() {
                    let mut new_steps = steps[..=step_index].to_vec();
                    new_steps.extend(branch_steps);
                    new_steps.extend_from_slice(&steps[step_index + 1..]);
                    steps = new_steps;
                    state.total_steps = steps.len();
                }

                // A false condition gates the step's own work (decision D1).
                if !runs_work || skipped {
                    step_index += 1;
                    continue;
                }
            }

            // Loop execution
            if step.r#loop.is_some() || step.for_each.is_some() {
                // A failed item fails the step with the item's own error,
                // which the step's `exceptions`, the middlewares' and the
                // global handler map as for any step (the tutorial's 23).
                if let Err(item_err) = self.execute_loop_step(&step, &mut state, bp) {
                    return self.fail_step(
                        state,
                        bp,
                        &step,
                        &item_err,
                        &saga_actions,
                        pipeline_start_time,
                    );
                }
                // A loop step is compensated like any other (the tutorial's
                // 24): its compensation gets the data, `collect` included.
                if !step.compensation.is_empty() {
                    saga_actions.push(SagaAction {
                        step_id: step.id.clone(),
                        compensation: step.compensation.clone(),
                        payload: state.data.clone(),
                    });
                }
                step_index += 1;
                continue;
            }

            // Activity Execution (Sync or Async)
            if !step.activity.is_empty() {
                if step.r#async || step.is_async {
                    self.dispatch_async_activity(&step, &mut state, bp);
                } else {
                    self.emit(&job_id, "step_started", || {
                        Value::Object(vmap! {
                            "step_id" => step.id.clone(),
                            "activity" => step.activity.clone(),
                            "index" => step_index as i64,
                            "total_steps" => state.total_steps as i64,
                        })
                    });

                    let start_t = Instant::now();
                    let started_at_str = now_utc();
                    let (out_payload, act_err, attempts) =
                        self.run_activity(&step, bp, &step.activity, &state.data);
                    let duration = (start_t.elapsed().as_micros() as f64) / 1000.0;

                    let mut trace = StepExecutionTrace {
                        step_id: step.id.clone(),
                        activity_name: step.activity.clone(),
                        status: String::new(),
                        is_async: false,
                        attempts,
                        input_payload: self.mask_step_payload(&state.data, Some(bp), Some(&step)),
                        output_payload: self.mask_step_payload(&out_payload, Some(bp), Some(&step)),
                        error_message: String::new(),
                        started_at: started_at_str,
                        finished_at: now_utc(),
                        duration_ms: duration,
                    };

                    if let Some(err_str) = act_err {
                        let clean_err_msg = OctopusMiddlewareError::parse_from_error_str(&err_str)
                            .map(|e| e.message)
                            .unwrap_or_else(|| err_str.clone());
                        trace.status = "FAILED".to_string();
                        trace.error_message = clean_err_msg;
                        state.traces.push(trace);
                        return self.fail_step(
                            state,
                            bp,
                            &step,
                            &err_str,
                            &saga_actions,
                            pipeline_start_time,
                        );
                    }

                    trace.status = "COMPLETED".to_string();
                    state.traces.push(trace);

                    for (k, v) in &out_payload {
                        state.data.insert(k.clone(), v.clone());
                    }

                    if step.is_output || step.output || state.output_data.is_none() {
                        state.output_data = Some(out_payload.clone());
                    }

                    if !step.compensation.is_empty() {
                        saga_actions.push(SagaAction {
                            step_id: step.id.clone(),
                            compensation: step.compensation.clone(),
                            payload: state.data.clone(),
                        });
                    }

                    self.emit(&job_id, "step_completed", || {
                        state
                            .traces
                            .last()
                            .map(|t| t.to_value())
                            .unwrap_or_default()
                    });
                }
            }

            // Pivot: clears earlier saga compensations
            if step.pivot && !saga_actions.is_empty() {
                saga_actions.clear();
                let now = now_utc();
                state.traces.push(StepExecutionTrace {
                    step_id: format!("{}.pivot", step.id),
                    activity_name: "pivot".to_string(),
                    status: "COMPLETED".to_string(),
                    is_async: false,
                    input_payload: ValueMap::new(),
                    output_payload: vmap! { "compensations_cleared" => true },
                    error_message: String::new(),
                    attempts: 0,
                    started_at: now.clone(),
                    finished_at: now,
                    duration_ms: 0.0,
                });
            }

            // Jump by step index
            if let Some(idx) = step.jump_to_step_index {
                if idx < steps.len() {
                    step_index = idx;
                    continue;
                }
            }
            if let Some(idx) = step.rewind_to_step_index {
                if idx < steps.len() {
                    step_index = idx;
                    continue;
                }
            }

            // Named jump_to
            if !step.jump_to.is_empty() {
                if let Some(target_idx) = steps.iter().position(|s| s.id == step.jump_to) {
                    step_index = target_idx;
                    continue;
                }
            }

            step_index += 1;
        }

        if state.status == ExecutionStatus::Running {
            state.status = ExecutionStatus::Completed;
        }
        if state.output_data.is_none() {
            state.output_data = Some(state.data.clone());
        }
        let now = now_utc();
        state.finished_at = Some(now);
        state.duration_ms = (pipeline_start_time.elapsed().as_micros() as f64) / 1000.0;
        record_answer_code(&mut state);
        self.idempotency_manager.set(idem_key, replay_copy(&state));
        let _ = self.save(&state, bp);

        self.emit(&job_id, "workflow_completed", || {
            self.snapshot(&state, bp).to_value()
        });

        (state, None)
    }

    /// Ends a job whose step failed with `err_str` (its trace is already
    /// recorded): the step's, then the middlewares', `exceptions`, then the
    /// global handler, map the failure and run their activity; completed
    /// steps are compensated. A loop step's failed item ends it here too,
    /// with the item's own error (the tutorial's 23).
    fn fail_step(
        &self,
        mut state: ExecutionState,
        bp: &WorkflowBlueprint,
        step: &WorkflowStep,
        err_str: &str,
        saga_actions: &[SagaAction],
        pipeline_start_time: Instant,
    ) -> (ExecutionState, Option<String>) {
        let job_id = state.job_id.clone();
        let job_id = job_id.as_str();
        let err_str = err_str.to_string();
        let mw_err = OctopusMiddlewareError::parse_from_error_str(&err_str);
        let clean_err_msg = mw_err
            .as_ref()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| err_str.clone());
        if let Some(exc_cfg) =
            self.find_exception_config(Some(step), Some(bp), &err_str, mw_err.as_ref())
        {
            let msg = if exc_cfg.message.is_empty() {
                clean_err_msg.clone()
            } else {
                exc_cfg.message.clone()
            };
            let code = if exc_cfg.code == 0 { 400 } else { exc_cfg.code };
            // A catch-all (`*`, `exception`, `error`, the
            // global handler) names the error's own type
            // when it has one, not `*` (the tutorial's 4).
            let err_type = if is_catch_all(&exc_cfg.exception) {
                OctopusMiddlewareError::type_chain(&err_str)
                    .into_iter()
                    .next()
                    .or_else(|| mw_err.as_ref().map(|e| e.name.clone()))
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| exc_cfg.exception.clone())
            } else {
                exc_cfg.exception.clone()
            };
            state.error = Some(msg.clone());
            state.error_code = Some(code);
            state.error_type = Some(err_type.clone());
            // The entry's headers go with the answer (the
            // tutorial's 1).
            state.error_headers = exc_cfg.headers.clone();

            if !exc_cfg.activity.is_empty() {
                let snap_data = self.snapshot(&state, bp).data;
                let act_payload = vmap! {
                    "exception" => err_type.clone(),
                    "error" => err_type.clone(),
                    "error_type" => err_type.clone(),
                    "error_message" => clean_err_msg.clone(),
                    "message" => msg,
                    "status_code" => code as i64,
                    "job_id" => job_id.to_string(),
                    "workflow_name" => bp.workflow_name.clone(),
                    "failing_step_id" => step.id.clone(),
                    "route" => state.route.clone(),
                    "path" => state.route.clone(),
                    "method" => state.method.clone(),
                    "client_host" => "127.0.0.1",
                    "timestamp" => now_utc(),
                    "data" => Value::Object(snap_data),
                };

                if exc_cfg.get_is_async() {
                    let disp_opt = self.async_dispatcher.read().unwrap().clone();
                    let dispatcher_type = disp_opt
                        .as_ref()
                        .map(|d| d.get_dispatcher_type().to_string())
                        .unwrap_or_else(|| "IN_MEMORY".to_string());
                    let now = now_utc();
                    let exc_step_id = format!("exc_{}", exc_cfg.activity.to_lowercase());
                    state.traces.push(StepExecutionTrace {
                        step_id: exc_step_id.clone(),
                        activity_name: exc_cfg.activity.clone(),
                        status: "ASYNC_DISPATCHED".to_string(),
                        is_async: true,
                        input_payload: self.mask_step_payload(&act_payload, Some(bp), Some(step)),
                        output_payload: self.mask_step_payload(
                            &vmap! {
                                "async_dispatched" => true,
                                "dispatcher" => dispatcher_type,
                            },
                            Some(bp),
                            Some(step),
                        ),
                        error_message: String::new(),
                        attempts: 0,
                        started_at: now.clone(),
                        finished_at: now,
                        duration_ms: 0.0,
                    });

                    if let Some(disp) = disp_opt {
                        disp.dispatch(
                            &exc_cfg.activity,
                            act_payload,
                            job_id,
                            &exc_step_id,
                            Arc::clone(&self.activity_executor),
                        );
                    } else {
                        let exec_clone = Arc::clone(&self.activity_executor);
                        let act_name = exc_cfg.activity.clone();
                        crate::workers::spawn(move || {
                            let _ = exec_clone.execute_activity(&act_name, &act_payload);
                        });
                    }
                } else {
                    let act_start = Instant::now();
                    if let Ok(act_res) = self
                        .activity_executor
                        .execute_activity(&exc_cfg.activity, &act_payload)
                    {
                        let dur_ms = (act_start.elapsed().as_micros() as f64) / 1000.0;
                        let now = now_utc();
                        state.traces.push(StepExecutionTrace {
                            step_id: format!("exc_{}", exc_cfg.activity.to_lowercase()),
                            activity_name: exc_cfg.activity.clone(),
                            status: "COMPLETED".to_string(),
                            is_async: false,
                            input_payload: self.mask_step_payload(
                                &act_payload,
                                Some(bp),
                                Some(step),
                            ),
                            output_payload: self.mask_step_payload(&act_res, Some(bp), Some(step)),
                            error_message: String::new(),
                            attempts: 1,
                            duration_ms: dur_ms,
                            started_at: now.clone(),
                            finished_at: now,
                        });
                    }
                }
            }
        } else {
            state.error = Some(clean_err_msg.clone());
            let mut default_code = 500;
            if let Some(mwe) = mw_err {
                default_code = mwe.code;
                state.error_type = Some(mwe.name);
            }
            state.error_code = Some(default_code);
        }

        if !saga_actions.is_empty() {
            self.compensate(bp, &mut state, saga_actions);
            state.status = ExecutionStatus::RolledBack;
        } else {
            state.status = ExecutionStatus::Failed;
        }

        let now = now_utc();
        state.finished_at = Some(now);
        state.duration_ms = (pipeline_start_time.elapsed().as_micros() as f64) / 1000.0;
        record_answer_code(&mut state);
        let _ = self.save(&state, bp);
        self.emit(job_id, "workflow_failed", || {
            self.snapshot(&state, bp).to_value()
        });
        (state, Some(clean_err_msg))
    }

    /// Runs a job's compensations, newest first, and records a trace for
    /// each under `<step>.compensation`. In the sync mode their outputs are
    /// merged into the job data and each trace says how it went
    /// (`COMPENSATED`, `FAILED` or `SKIPPED`); under `compensation_mode:
    /// async` they are handed off, and each trace says `DISPATCHED`.
    fn compensate(
        &self,
        bp: &WorkflowBlueprint,
        state: &mut ExecutionState,
        saga_actions: &[SagaAction],
    ) {
        if bp.compensation_mode == "async" {
            // Taken before dispatching: one may finish (and record its
            // `finished_at`) before this function goes on.
            let now = now_utc();
            self.dispatch_compensations(saga_actions, &state.job_id);
            for action in saga_actions.iter().rev() {
                if action.compensation.is_empty() {
                    continue;
                }
                state.traces.push(StepExecutionTrace {
                    step_id: compensation_trace_id(&action.step_id),
                    activity_name: action.compensation.clone(),
                    status: "DISPATCHED".to_string(),
                    is_async: true,
                    input_payload: action.payload.clone(),
                    started_at: now.clone(),
                    finished_at: now.clone(),
                    ..Default::default()
                });
            }
        } else {
            let (output, _, traces) = self.saga_manager.run_compensations_traced(saga_actions);
            state.data.extend(output);
            state.traces.extend(traces);
        }
    }

    /// Runs a job's compensations under `compensation_mode: async`, for a
    /// failed step and for a rollback a step asks for alike. With an async
    /// dispatcher (in memory by default, Temporal in hybrid mode) each
    /// compensation is dispatched, newest first; without one, a background
    /// worker runs them in that order. Either way each outcome comes back
    /// through `on_async_done`, which records it in the stored job (D4).
    fn dispatch_compensations(&self, saga_actions: &[SagaAction], job_id: &str) {
        let disp_opt = self.async_dispatcher.read().unwrap().clone();
        if let Some(disp) = disp_opt {
            for action in saga_actions.iter().rev() {
                if action.compensation.is_empty() {
                    continue;
                }
                disp.dispatch(
                    &action.compensation,
                    action.payload.clone(),
                    job_id,
                    &compensation_dispatch_id(&action.step_id),
                    Arc::clone(&self.activity_executor),
                );
            }
        } else {
            let actions = saga_actions.to_vec();
            let executor = Arc::clone(&self.activity_executor);
            let pm = self.clone_handle();
            let jid = job_id.to_string();
            let busy = self.in_flight.busy();
            crate::workers::spawn(move || {
                let _busy = busy;
                for action in actions.iter().rev() {
                    if action.compensation.is_empty() {
                        continue;
                    }
                    let (out, err) =
                        match executor.execute_activity(&action.compensation, &action.payload) {
                            Ok(out) => (out, None),
                            Err(e) => (ValueMap::new(), Some(e)),
                        };
                    pm.on_async_done(
                        &jid,
                        &compensation_dispatch_id(&action.step_id),
                        &action.compensation,
                        out,
                        err.as_deref(),
                    );
                }
            });
        }
    }

    fn dispatch_async_activity(
        &self,
        step: &WorkflowStep,
        state: &mut ExecutionState,
        bp: &WorkflowBlueprint,
    ) {
        let disp_opt = self.async_dispatcher.read().unwrap().clone();
        let dispatcher_type = disp_opt
            .as_ref()
            .map(|d| d.get_dispatcher_type().to_string())
            .unwrap_or_else(|| "IN_MEMORY".to_string());

        let data_copy = self.async_payload(step, &state.data, bp);
        let now = now_utc();
        let trace = StepExecutionTrace {
            step_id: step.id.clone(),
            activity_name: step.activity.clone(),
            status: "ASYNC_DISPATCHED".to_string(),
            is_async: true,
            input_payload: mask_payload(&data_copy, &[], ""),
            output_payload: self.mask_step_payload(
                &vmap! {
                    "async_dispatched" => true,
                    "dispatcher" => dispatcher_type,
                },
                Some(bp),
                Some(step),
            ),
            error_message: String::new(),
            attempts: 0,
            started_at: now.clone(),
            finished_at: now,
            duration_ms: 0.0,
        };
        state.traces.push(trace);

        if let Some(disp) = disp_opt {
            disp.dispatch_step(
                step,
                data_copy,
                &state.job_id,
                Arc::clone(&self.activity_executor),
            );
        } else {
            let pm = self.clone_handle();
            let job_id = state.job_id.clone();
            let step_copy = step.clone();
            let bp_copy = bp.clone();
            let act_name = step.activity.clone();
            let busy = self.in_flight.busy();
            crate::workers::spawn(move || {
                let _busy = busy;
                let (out, err, _) = pm.run_activity(&step_copy, &bp_copy, &act_name, &data_copy);
                pm.on_async_done(&job_id, &step_copy.id, &act_name, out, err.as_deref());
            });
        }
    }

    fn execute_loop_step(
        &self,
        step: &WorkflowStep,
        state: &mut ExecutionState,
        bp: &WorkflowBlueprint,
    ) -> Result<(), String> {
        let loop_cfg = step.r#loop.as_ref().or(step.for_each.as_ref());
        let Some(loop_cfg) = loop_cfg else {
            return Ok(());
        };

        let mut items: Vec<Value> = Vec::new();
        let mut items_field = loop_cfg
            .get("items_field")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if items_field.is_empty() {
            items_field = loop_cfg
                .get("items")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
        }
        if !items_field.is_empty() {
            if let Some(Value::Array(arr)) = state.data.get(&items_field) {
                items = arr.clone();
            }
        } else if let Some(Value::Array(arr)) = loop_cfg.get("items") {
            items = arr.clone();
        }

        let mut max_iter = 100usize;
        if let Some(v) = loop_cfg.get("max_iterations") {
            let n = to_int(v);
            if n > 0 {
                max_iter = n as usize;
            }
        }
        let continue_on_error = loop_cfg
            .get("continue_on_error")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let item_var_name = loop_cfg
            .get("item_variable")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("item")
            .to_string();

        // `collect` names a data field for the per-item outcomes (D22).
        let collect_field = loop_cfg
            .get("collect")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut collected = LoopCollector::default();

        let mut loop_results: Vec<Value> = Vec::new();
        let mut failures: Vec<Value> = Vec::new();
        let start_t = now_utc();

        for (i, item) in items.into_iter().enumerate() {
            if i >= max_iter {
                break;
            }
            let mut item_payload = state.data.clone();
            item_payload.insert("_item".to_string(), item.clone());
            item_payload.insert("_index".to_string(), Value::Int(i as i64));
            item_payload.insert(item_var_name.clone(), item.clone());

            if step.activity.is_empty() {
                continue;
            }
            let (out, err, _) = self.run_activity(step, bp, &step.activity, &item_payload);
            if let Some(err_str) = err {
                // The message without a host's `[types:code]` prefix, as a step's trace has it.
                let message = OctopusMiddlewareError::parse_from_error_str(&err_str)
                    .map(|e| e.message)
                    .unwrap_or_else(|| err_str.clone());
                failures.push(Value::String(format!("item {}: {}", i, message)));
                collected.failed(i, item, &message);
                if !continue_on_error {
                    collected.write(collect_field.as_deref(), &mut state.data);
                    state.traces.push(StepExecutionTrace {
                        step_id: step.id.clone(),
                        activity_name: step.activity.clone(),
                        status: "FAILED".to_string(),
                        is_async: false,
                        input_payload: self.mask_step_payload(&item_payload, Some(bp), Some(step)),
                        output_payload: ValueMap::new(),
                        error_message: message,
                        attempts: 1,
                        started_at: start_t,
                        finished_at: now_utc(),
                        duration_ms: 0.0,
                    });
                    // The item's own error, so it maps as a step's does.
                    return Err(err_str);
                }
                loop_results.push(Value::Object(vmap! {
                    "_error" => message,
                    "_index" => i as i64,
                }));
                continue;
            }
            loop_results.push(Value::Object(out.clone()));
            collected.succeeded(i, item, &out);
            for (k, v) in out {
                state.data.insert(k, v);
            }
        }

        state.data.insert(
            format!("{}_results", step.id),
            Value::Array(loop_results.clone()),
        );
        collected.write(collect_field.as_deref(), &mut state.data);
        let trace = StepExecutionTrace {
            step_id: step.id.clone(),
            activity_name: step.activity.clone(),
            status: "COMPLETED".to_string(),
            is_async: false,
            input_payload: self.mask_step_payload(&state.data, Some(bp), Some(step)),
            output_payload: self.mask_step_payload(
                &vmap! {
                    "iterations" => loop_results.len() as i64,
                    "results" => Value::Array(loop_results),
                    "failures" => Value::Array(failures),
                },
                Some(bp),
                Some(step),
            ),
            error_message: String::new(),
            attempts: 1,
            started_at: start_t,
            finished_at: now_utc(),
            duration_ms: 0.0,
        };
        state.traces.push(trace);
        Ok(())
    }

    /// Whether a failed attempt is tried again (D35): not when the error
    /// carries a 4xx status of its own, nor when an `exceptions` entry that
    /// names its type (the step's, then a middleware's; not a catch-all or
    /// the global handler) gives it a 4xx `code`. Before D35 that entry's
    /// code didn't count, so a declined card was charged `max_attempts`
    /// times before it answered 402 (the tutorial's 8).
    fn retryable(&self, step: &WorkflowStep, bp: &WorkflowBlueprint, err_str: &str) -> bool {
        let mw_err = OctopusMiddlewareError::parse_from_error_str(err_str);
        if let Some(e) = &mw_err {
            if (400..500).contains(&e.code) {
                return false;
            }
        }
        if let Some(ec) =
            self.find_exception_entry(Some(step), Some(bp), err_str, mw_err.as_ref(), false)
        {
            if (400..500).contains(&ec.code) {
                return false;
            }
        }
        true
    }

    fn run_activity(
        &self,
        step: &WorkflowStep,
        bp: &WorkflowBlueprint,
        name: &str,
        input: &ValueMap,
    ) -> (ValueMap, Option<String>, usize) {
        let rp = step_retry_policy(
            Some(step),
            RetryPolicy {
                max_attempts: 1,
                initial_interval: Duration::from_millis(200),
                backoff_coefficient: 2.0,
                maximum_interval: Duration::ZERO,
            },
        );
        let mut delay = rp.initial_interval;
        let mut out = ValueMap::new();
        let mut last_err: Option<String> = None;
        let mut attempt = 0usize;

        while attempt < rp.max_attempts {
            attempt += 1;
            match self.run_once(step, name, input) {
                Ok(res) => {
                    out = res;
                    last_err = None;
                    break;
                }
                Err(e) => {
                    let is_retryable = self.retryable(step, bp, &e);
                    last_err = Some(e);
                    if !is_retryable || attempt >= rp.max_attempts {
                        break;
                    }
                }
            }
            std::thread::sleep(delay);
            delay = Duration::from_secs_f64(delay.as_secs_f64() * rp.backoff_coefficient);
            if !rp.maximum_interval.is_zero() && delay > rp.maximum_interval {
                delay = rp.maximum_interval;
            }
        }

        (out, last_err, attempt)
    }

    fn run_once(
        &self,
        step: &WorkflowStep,
        name: &str,
        input: &ValueMap,
    ) -> Result<ValueMap, String> {
        if step.timeout_seconds <= 0 {
            return self.activity_executor.execute_activity(name, input);
        }
        let timeout = Duration::from_secs(step.timeout_seconds as u64);
        let deadline = Instant::now() + timeout;
        let (tx, rx) = std::sync::mpsc::channel();
        let exec = Arc::clone(&self.activity_executor);
        let act_name = name.to_string();
        let inp = input.clone();
        crate::workers::spawn(move || {
            // A host that can stop the call reads its time left (D39).
            let res = crate::deadline::within(deadline, || exec.execute_activity(&act_name, &inp));
            let _ = tx.send(res);
        });
        match rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(_) => {
                let mw_err = OctopusMiddlewareError {
                    name: "ActivityTimeout".to_string(),
                    code: 504,
                    message: format!(
                        "Activity '{}' did not finish within {}s.",
                        name, step.timeout_seconds
                    ),
                    details: ValueMap::new(),
                    headers: std::collections::BTreeMap::new(),
                };
                Err(mw_err.to_string())
            }
        }
    }

    fn abort(
        &self,
        mut state: ExecutionState,
        bp: &WorkflowBlueprint,
        saga: &[SagaAction],
        err_str: &str,
        start: Instant,
    ) -> (ExecutionState, Option<String>) {
        let mw_err = OctopusMiddlewareError::parse_from_error_str(err_str);
        let clean_msg = mw_err
            .as_ref()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| err_str.to_string());
        let mut code = 500;
        if let Some(mwe) = mw_err {
            code = mwe.code;
            state.error_type = Some(mwe.name);
        }
        state.error = Some(clean_msg.clone());
        state.error_code = Some(code);
        state.status = ExecutionStatus::Failed;
        if !saga.is_empty() {
            let (output, _, traces) = self.saga_manager.run_compensations_traced(saga);
            state.data.extend(output);
            state.traces.extend(traces);
            state.status = ExecutionStatus::RolledBack;
        }
        let now = now_utc();
        state.finished_at = Some(now);
        state.duration_ms = (start.elapsed().as_micros() as f64) / 1000.0;
        record_answer_code(&mut state);
        let _ = self.save(&state, bp);
        self.emit(&state.job_id, "workflow_failed", || {
            self.snapshot(&state, bp).to_value()
        });
        (state, Some(clean_msg))
    }

    fn find_exception_config(
        &self,
        step: Option<&WorkflowStep>,
        blueprint: Option<&WorkflowBlueprint>,
        err_str: &str,
        mw_err: Option<&OctopusMiddlewareError>,
    ) -> Option<MiddlewareExceptionConfig> {
        self.find_exception_entry(step, blueprint, err_str, mw_err, true)
    }

    /// The entry that answers an error: the step's named entries, its
    /// catch-all, the middlewares' named entries, their catch-all, then the
    /// global handler. With `catch_alls` false, only the named entries
    /// (D35's retry rule, which a catch-all doesn't change).
    fn find_exception_entry(
        &self,
        step: Option<&WorkflowStep>,
        blueprint: Option<&WorkflowBlueprint>,
        err_str: &str,
        mw_err: Option<&OctopusMiddlewareError>,
        catch_alls: bool,
    ) -> Option<MiddlewareExceptionConfig> {
        // The type and its base types (D14); a bare message has none.
        let mut types = OctopusMiddlewareError::type_chain(err_str);
        if types.is_empty() {
            types.extend(mw_err.map(|e| e.name.clone()));
        }
        let is_type = |name: &str| types.iter().any(|t| t.eq_ignore_ascii_case(name));
        let err_lower = err_str.to_lowercase();

        // A named entry: the error's type, or a word of its message. A
        // catch-all is never named: `error` and `exception` used to match
        // by message, so a step's catch-all answered only for messages
        // that happened to contain the word, and `*` never (D36).
        let named = |ec: &MiddlewareExceptionConfig| {
            !is_catch_all(&ec.exception)
                && (is_type(&ec.exception)
                    || (!ec.exception.is_empty()
                        && err_lower.contains(&ec.exception.to_lowercase())))
        };

        // 1. The step's own entries: its named ones, then its catch-all
        // (D36; the tutorial's 37).
        if let Some(s) = step {
            if let Some(ec) = s.exceptions.iter().find(|ec| named(ec)) {
                return Some(ec.clone());
            }
            if catch_alls {
                if let Some(ec) = s.exceptions.iter().find(|ec| is_catch_all(&ec.exception)) {
                    return Some(ec.clone());
                }
            }
        }

        // 2. Check workflow-level middleware exceptions
        if let Some(bp) = blueprint {
            for mw in &bp.middlewares {
                if let Some(ec) = mw.exceptions.iter().find(|ec| named(ec)) {
                    return Some(ec.clone());
                }
            }
            if !catch_alls {
                return None;
            }

            // 3. Middleware Wildcard '*'
            for mw in &bp.middlewares {
                for ec in &mw.exceptions {
                    if is_catch_all(&ec.exception) {
                        return Some(ec.clone());
                    }
                }
            }

            // 4. Global Exception Handler
            let gh = bp
                .error_handling
                .as_ref()
                .and_then(|eh| eh.global_handler.as_ref())
                .or(bp.global_exception_handler.as_ref());

            if let Some(gh) = gh {
                if !gh.activity.is_empty() {
                    let code = if gh.code == 0 { 500 } else { gh.code };
                    return Some(MiddlewareExceptionConfig {
                        exception: "*".to_string(),
                        code,
                        message: gh.message.clone(),
                        activity: gh.activity.clone(),
                        is_async: gh.get_is_async(),
                        r#async: gh.get_is_async(),
                        headers: gh.headers.clone(),
                    });
                }
            }
        }
        None
    }

    fn mask_step_payload(
        &self,
        payload: &ValueMap,
        bp: Option<&WorkflowBlueprint>,
        step: Option<&WorkflowStep>,
    ) -> ValueMap {
        let Some(bp) = bp else {
            return copy_map_recursive(payload);
        };
        let (fields, mask_val) = bp.step_mask_config(step);
        mask_payload(payload, &fields, &mask_val)
    }

    /// What execute hands back: masked like the stored job (decision D5),
    /// plus the real output for a declared route's response. Activities
    /// always receive the real values.
    /// Background compensations aren't applied to it, even those already
    /// finished: under `compensation_mode: async` the returned state never
    /// has their outcome, only the stored job does (D4).
    fn returned(&self, state: &ExecutionState, bp: &WorkflowBlueprint) -> ExecutionState {
        let mut cp = self.masked(state, bp, false);
        cp.route_output = state.output_data.clone();
        cp
    }

    /// The job as it is stored and shown live: masked, with the outcomes
    /// of whatever it handed off that has finished.
    pub fn snapshot(&self, state: &ExecutionState, bp: &WorkflowBlueprint) -> ExecutionState {
        self.masked(state, bp, true)
    }

    fn masked(
        &self,
        state: &ExecutionState,
        bp: &WorkflowBlueprint,
        compensations: bool,
    ) -> ExecutionState {
        let (fields, mask_value) = bp.all_mask_fields();
        let mut cp = state.clone();
        cp.route_output = None;
        cp.data = mask_payload(&state.data, &fields, &mask_value);
        if let Some(ref od) = state.output_data {
            cp.output_data = Some(mask_payload(od, &fields, &mask_value));
        }
        cp.traces = state
            .traces
            .iter()
            .map(|t| {
                // A step's own `mask_value` stays on its trace (the
                // tutorial's 17).
                let step_value = bp.mask_value_for_step_id(&t.step_id);
                let mut tc = t.clone();
                tc.input_payload = mask_payload(&t.input_payload, &fields, &step_value);
                tc.output_payload = mask_payload(&t.output_payload, &fields, &step_value);
                tc
            })
            .collect();
        self.apply_async_outcomes(&mut cp, &fields, &mask_value, compensations);
        cp
    }

    /// Publishes a live event, building its data only when someone can
    /// receive it.
    fn emit(&self, job_id: &str, event: &str, data: impl FnOnce() -> Value) {
        if !self.state_store.read().unwrap().has_listeners(job_id) {
            return;
        }
        let event = LiveEvent {
            event: event.to_string(),
            data: data(),
        };
        let _ = self
            .state_store
            .read()
            .unwrap()
            .publish_event(job_id, event);
    }

    fn save(&self, state: &ExecutionState, bp: &WorkflowBlueprint) -> Result<(), String> {
        let _guard = self.save_mu.lock().unwrap();
        let snap = self.snapshot(state, bp);
        self.state_store.read().unwrap().save_state(snap)
    }

    fn apply_async_outcomes(
        &self,
        st: &mut ExecutionState,
        fields: &[String],
        mask_value: &str,
        compensations: bool,
    ) {
        let (outcomes, _) = &*self.outcomes_mu.read().unwrap();
        let mut undone = ValueMap::new();
        for t in &mut st.traces {
            // A background step (D7).
            if t.status == "ASYNC_DISPATCHED" {
                let key = format!("{}|{}", st.job_id, t.step_id);
                let Some(o) = outcomes.get(&key) else {
                    continue;
                };
                t.finished_at = o.at.clone();
                if let Some(ref e) = o.err {
                    t.status = "ASYNC_FAILED".to_string();
                    t.error_message = e.clone();
                } else {
                    t.status = "ASYNC_COMPLETED".to_string();
                    t.output_payload = mask_payload(&o.result, fields, mask_value);
                }
                continue;
            }
            // A background compensation (`compensation_mode: async`): its
            // trace takes the outcome, and its output is merged into the
            // stored job's data, as the sync mode merges it into the job's
            // (D4). Masked like the rest of the stored job.
            if !compensations || t.status != "DISPATCHED" {
                continue;
            }
            let Some(step_id) = t.step_id.strip_suffix(".compensation") else {
                continue;
            };
            let key = format!("{}|{}", st.job_id, compensation_dispatch_id(step_id));
            let Some(o) = outcomes.get(&key) else {
                continue;
            };
            t.finished_at = o.at.clone();
            t.attempts = 1;
            if let Some(ref e) = o.err {
                t.status = "FAILED".to_string();
                t.error_message = compensation_error(&t.activity_name, step_id, e);
            } else {
                t.status = COMPENSATED.to_string();
                t.output_payload = mask_payload(&o.result, fields, mask_value);
                // Newest first, as they were dispatched: an older step's
                // compensation, merged later, wins a shared key, as in sync.
                undone.extend(t.output_payload.clone());
            }
        }
        st.data.extend(undone);
    }

    fn on_async_done(
        &self,
        job_id: &str,
        step_id: &str,
        _activity: &str,
        result: ValueMap,
        err: Option<&str>,
    ) {
        if job_id.is_empty() {
            return;
        }
        let _save_guard = self.save_mu.lock().unwrap();
        let key = format!("{}|{}", job_id, step_id);
        {
            let mut guard = self.outcomes_mu.write().unwrap();
            if !guard.0.contains_key(&key) {
                guard.1.push(key.clone());
                if guard.1.len() > 2000 {
                    let oldest = guard.1.remove(0);
                    guard.0.remove(&oldest);
                }
            }
            guard.0.insert(
                key,
                AsyncOutcome {
                    result: copy_map_recursive(&result),
                    err: err.map(|s| s.to_string()),
                    at: now_utc(),
                },
            );
        }

        let store = self.state_store.read().unwrap().clone();
        let Ok(mut stored) = store.get_state(job_id) else {
            return;
        };
        let (fields, mask_value) = self
            .blueprint_repo
            .get_blueprint(&stored.workflow_name)
            .map(|bp| bp.all_mask_fields())
            .unwrap_or_default();
        self.apply_async_outcomes(&mut stored, &fields, &mask_value, true);
        let _ = store.save_state(stored);
    }

    fn async_payload(
        &self,
        step: &WorkflowStep,
        data: &ValueMap,
        bp: &WorkflowBlueprint,
    ) -> ValueMap {
        let mut out = ValueMap::new();
        if !step.input.is_empty() {
            for k in &step.input {
                if let Some(v) = data.get(k) {
                    out.insert(k.clone(), v.clone());
                }
            }
            if let Some(v) = data.get("job_id") {
                out.insert("job_id".to_string(), v.clone());
            }
            return out;
        }
        let (fields, mask_value) = bp.all_mask_fields();
        let sensitive: std::collections::HashSet<String> =
            fields.iter().map(|f| f.to_lowercase()).collect();
        for (k, v) in data {
            let k_lower = k.to_lowercase();
            let stripped = k.strip_prefix("_injected_").unwrap_or(k).to_lowercase();
            if !sensitive.contains(&k_lower) && !sensitive.contains(&stripped) {
                out.insert(k.clone(), v.clone());
            }
        }
        // A masked field deeper in the data is masked, not sent (D25).
        if fields.is_empty() {
            out
        } else {
            mask_payload(&out, &fields, &mask_value)
        }
    }

    /// The early signal kept for this wait, if one came (D24): by the job,
    /// or by its correlation value. Called with the book held.
    fn take_early(
        &self,
        book: &mut WebhookBook,
        bp: &WorkflowBlueprint,
        state: &ExecutionState,
        step: &WorkflowStep,
        wait: &SignalWait,
    ) -> Option<EarlySignal> {
        if !wait.is_webhook() {
            return None;
        }
        book.prune();
        let mut keys = vec![book_key(
            &bp.workflow_name,
            &wait.name,
            "job",
            &state.job_id,
        )];
        if let Some(value) = Self::correlation_of(state, wait) {
            keys.push(book_key(&bp.workflow_name, &wait.name, "corr", &value));
        }
        let found = keys.iter().find_map(|k| book.early.remove(k))?;
        let until = Instant::now()
            + Duration::from_secs(TAKEN_FOR.max(SignalWait::retention_secs(step.timeout_seconds)));
        for k in keys {
            book.early.remove(&k);
            book.received.insert(k, until);
        }
        Some(found)
    }

    /// The job's value for a webhook wait's `correlate.job_field`.
    fn correlation_of(state: &ExecutionState, wait: &SignalWait) -> Option<String> {
        let c = wait.correlate.as_ref()?;
        correlation_text(state.data.get(&c.job_field))
    }

    /// Puts a signal in the job's data and its trace: what the steps after
    /// the wait read.
    fn receive_signal(
        &self,
        state: &mut ExecutionState,
        step_id: &str,
        name: &str,
        data: ValueMap,
        by: ValueMap,
        timed_out: bool,
    ) {
        let now = now_utc();
        state.data.insert(
            "signal".to_string(),
            Value::Object(vmap! {
                "name" => name.to_string(),
                "data" => Value::Object(data.clone()),
                "by" => Value::Object(by.clone()),
                "timed_out" => timed_out,
                "received_at" => now.clone(),
            }),
        );
        let status = if timed_out {
            "SIGNAL_TIMED_OUT"
        } else {
            "SIGNAL_RECEIVED"
        };
        state.traces.push(StepExecutionTrace {
            step_id: step_id.to_string(),
            activity_name: String::new(),
            status: status.to_string(),
            is_async: false,
            input_payload: vmap! {
                "signal" => name.to_string(),
                "data" => Value::Object(data),
                "by" => Value::Object(by),
            },
            output_payload: ValueMap::new(),
            error_message: String::new(),
            attempts: 0,
            started_at: now.clone(),
            finished_at: now,
            duration_ms: 0.0,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn suspend(
        &self,
        bp: &WorkflowBlueprint,
        mut state: ExecutionState,
        step: &WorkflowStep,
        wait: SignalWait,
        rest: Vec<WorkflowStep>,
        saga: Vec<SagaAction>,
        idem_key: &str,
    ) -> (ExecutionState, Option<String>) {
        let now = now_utc();
        let expires_at = (step.timeout_seconds > 0).then(|| {
            let at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                + Duration::from_secs(step.timeout_seconds as u64);
            format_rfc3339_nano(at.as_secs(), at.subsec_nanos())
        });
        state.status = ExecutionStatus::AwaitingSignal;
        state.traces.push(StepExecutionTrace {
            step_id: step.id.clone(),
            activity_name: String::new(),
            status: ExecutionStatus::AwaitingSignal.as_str().to_string(),
            is_async: false,
            input_payload: ValueMap::new(),
            output_payload: vmap! {
                "signal" => wait.name.clone(),
                "timeout_seconds" => step.timeout_seconds as i64,
                "expires_at" => expires_at.clone().map(Value::String).unwrap_or(Value::Null),
            },
            error_message: String::new(),
            attempts: 0,
            started_at: now.clone(),
            finished_at: now,
            duration_ms: 0.0,
        });

        let mut data = state.data.clone();
        if !step.input.is_empty() {
            let mut filtered = vmap! { "job_id" => state.job_id.clone() };
            // The engine's own keys stay: who started the job, which the
            // lookup and `allow_self` read, and its origin (D32).
            for k in step
                .input
                .iter()
                .map(String::as_str)
                .chain(["_auth_claims", JOB_ORIGIN])
            {
                if let Some(v) = state.data.get(k) {
                    filtered.insert(k.to_string(), v.clone());
                }
            }
            data = filtered;
        }

        let compensations: Vec<CompensationRecord> = saga
            .iter()
            .map(|a| CompensationRecord {
                step_id: a.step_id.clone(),
                compensation: a.compensation.clone(),
                payload: a.payload.clone(),
            })
            .collect();

        let deadline = if step.timeout_seconds > 0 {
            Some(Instant::now() + Duration::from_secs(step.timeout_seconds as u64))
        } else {
            None
        };

        let susp = Suspension {
            job_id: state.job_id.clone(),
            workflow_name: state.workflow_name.clone(),
            step_id: step.id.clone(),
            signal: wait.name.clone(),
            route: state.route.clone(),
            method: state.method.clone(),
            idem_key: idem_key.to_string(),
            started_at: state.started_at.clone(),
            deadline,
            steps: rest,
            data,
            output_data: state.output_data.clone(),
            traces: state.traces.clone(),
            compensations,
            correlation: if wait.is_webhook() {
                Self::correlation_of(&state, &wait).unwrap_or_default()
            } else {
                String::new()
            },
            wait,
            expires_at,
            kept: false,
            wait_step: step.source.clone(),
        };
        // Kept with the job, when the store can (D38), so a restart or
        // another engine on the store can still take it.
        let susp = self.keep_wait(susp);

        if let Err(e) = self.suspensions.read().unwrap().save(susp.clone()) {
            return self.abort(
                state,
                bp,
                &saga,
                &format!("suspending at '{}': {}", step.id, e),
                Instant::now(),
            );
        }
        self.schedule_timeout(&susp);
        record_answer_code(&mut state);
        let _ = self.save(&state, bp);
        self.emit(&state.job_id, "workflow_suspended", || {
            self.snapshot(&state, bp).to_value()
        });
        (state, None)
    }

    fn schedule_timeout(&self, susp: &Suspension) {
        let Some(deadline) = susp.deadline else {
            return;
        };
        let job_id = susp.job_id.clone();
        let signal = susp.signal.clone();
        let wait = deadline.saturating_duration_since(Instant::now());

        let cancel_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let mut timers = self.timers.lock().unwrap();
            if let Some(prev) = timers.insert(job_id.clone(), Arc::clone(&cancel_flag)) {
                prev.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }

        let weak = self.self_weak.read().unwrap().clone();
        let workflow = susp.workflow_name.clone();
        std::thread::spawn(move || {
            let mut wait = wait;
            loop {
                std::thread::sleep(wait);
                if cancel_flag.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                let Some(pm) = weak.upgrade() else {
                    return;
                };
                // A wait restored before its blueprint is loaded (D38)
                // keeps waiting for it rather than being lost.
                if pm.blueprint_repo.get_blueprint(&workflow).is_err() {
                    wait = TIMEOUT_RETRY;
                    continue;
                }
                let _ = pm.resume(&job_id, &signal, ValueMap::new(), ValueMap::new(), true);
                return;
            }
        });
    }

    /// Stops every timeout timer, as a process that ended would.
    #[cfg(test)]
    pub(crate) fn cancel_timers_for_tests(&self) {
        for (_, flag) in self.timers.lock().unwrap().drain() {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Keeps a new wait in the job store too, when the store can (D38).
    /// A store that fails leaves it in memory only, as before.
    fn keep_wait(&self, mut susp: Suspension) -> Suspension {
        let store = self.state_store.read().unwrap().clone();
        let Some(waits) = store.waits() else {
            return susp;
        };
        let Some(body) = susp.to_kept() else {
            return susp;
        };
        match waits.save_wait(&susp.job_id, &susp.workflow_name, &body) {
            Ok(()) => susp.kept = true,
            Err(e) => eprintln!(
                "⚠️ [OCTOPUS] job {}: the store couldn't keep its wait, so a restart loses it: {}",
                susp.job_id, e
            ),
        }
        susp
    }

    /// Takes the job's wait: from memory, and from the job store when it
    /// keeps waits (D38). A wait another engine on the store took isn't
    /// this engine's to resume.
    fn take_wait(&self, job_id: &str) -> Result<Suspension, String> {
        let mem = self.suspensions.read().unwrap().take(job_id);
        let store = self.state_store.read().unwrap().clone();
        let Some(waits) = store.waits() else {
            return mem;
        };
        match mem {
            // Never kept (the store failed when it paused): memory has it.
            Ok(s) if !s.kept => Ok(s),
            mem => match waits.take_wait(job_id) {
                Ok(Some(body)) => mem.or_else(|_| {
                    Suspension::from_kept(&body)
                        .ok_or_else(|| format!("job {}: its kept wait can't be read", job_id))
                }),
                Ok(None) => Err(ERR_NO_SUSPENSION.to_string()),
                // The store is down: the copy in memory, if there is one.
                Err(e) => {
                    eprintln!("⚠️ [OCTOPUS] job {}: taking its kept wait: {}", job_id, e);
                    mem
                }
            },
        }
    }

    /// Puts back a wait that was taken but not used (the wrong signal, data
    /// that doesn't fit), in memory and in the store if it was kept there.
    fn put_back(&self, susp: Suspension) {
        let susp = if susp.kept {
            self.keep_wait(Suspension {
                kept: false,
                ..susp
            })
        } else {
            susp
        };
        let _ = self.suspensions.read().unwrap().save(susp);
    }

    /// Reads back the waits the job store keeps (D38) and starts their
    /// timers, so a job paused before a restart can still be signalled or
    /// time out. Called whenever a store is installed; returns how many.
    pub fn restore_kept_waits(&self) -> usize {
        let store = self.state_store.read().unwrap().clone();
        let Some(waits) = store.waits() else {
            return 0;
        };
        let bodies = match waits.list_waits() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("⚠️ [OCTOPUS] reading the store's kept waits: {}", e);
                return 0;
            }
        };
        let mem = self.suspensions.read().unwrap().clone();
        let mut restored = 0;
        for body in bodies {
            let Some(mut susp) = Suspension::from_kept(&body) else {
                eprintln!("⚠️ [OCTOPUS] a kept wait can't be read; it stays in the store");
                continue;
            };
            if let Some(d) = susp.deadline {
                susp.deadline = Some(d.max(Instant::now() + RESTORED_TIMEOUT_GRACE));
            }
            if mem.save(susp.clone()).is_ok() {
                self.schedule_timeout(&susp);
                restored += 1;
            }
        }
        restored
    }

    fn resume(
        &self,
        job_id: &str,
        name: &str,
        data: ValueMap,
        by: ValueMap,
        timed_out: bool,
    ) -> Result<ExecutionState, (Option<ExecutionState>, String)> {
        let susp = {
            let mut book = self.webhooks.lock().unwrap();
            let susp = self
                .take_wait(job_id)
                .map_err(|_| (None, ERR_NO_SUSPENSION.to_string()))?;
            if !name.is_empty() && name != susp.signal {
                self.put_back(susp);
                return Err((None, ERR_SIGNAL_MISMATCH.to_string()));
            }
            // The data is checked before the wait is taken (D37), so a
            // signal that doesn't fit leaves the job waiting for one that
            // does. A timeout has no data to check.
            if !timed_out {
                if let Err(problems) = susp.wait.check_data(&data) {
                    self.put_back(susp);
                    return Err((None, format!("{}: {}", ERR_SIGNAL_DATA, problems)));
                }
            }
            self.taken(&mut book, &susp);
            susp
        };
        let event = susp.signal.clone();
        self.resume_taken(susp, &event, data, by, timed_out)
    }

    /// A wait was taken (D24): its timer stops, and a webhook wait is
    /// remembered, so a late or second delivery answers `already_received`.
    /// Called with the book held.
    fn taken(&self, book: &mut WebhookBook, susp: &Suspension) {
        if let Some(flag) = self.timers.lock().unwrap().remove(&susp.job_id) {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        if susp.wait.is_webhook() {
            let timeout = susp
                .deadline
                .map(|d| d.saturating_duration_since(Instant::now()).as_secs() as i32)
                .unwrap_or(0);
            let until = Instant::now()
                + Duration::from_secs(TAKEN_FOR.max(SignalWait::retention_secs(timeout)));
            for k in wait_keys(susp) {
                book.received.insert(k, until);
            }
        }
    }

    /// Resumes a job whose wait was taken, with the signal `name` (the
    /// wait's name, or a webhook's event).
    fn resume_taken(
        &self,
        susp: Suspension,
        name: &str,
        data: ValueMap,
        by: ValueMap,
        timed_out: bool,
    ) -> Result<ExecutionState, (Option<ExecutionState>, String)> {
        let job_id = susp.job_id.clone();
        let job_id = job_id.as_str();
        let bp = self
            .blueprint_repo
            .get_blueprint(&susp.workflow_name)
            .map_err(|e| (None, e))?;
        let total_steps = susp.traces.len() + susp.steps.len();
        // The code the request that started the job was answered with (D29)
        // stays with it: it records what that client got.
        let kept_code = self
            .state_store
            .read()
            .unwrap()
            .get_state(job_id)
            .ok()
            .and_then(|s| s.status_code);
        let mut state = ExecutionState {
            job_id: susp.job_id.clone(),
            workflow_name: susp.workflow_name.clone(),
            status: ExecutionStatus::Running,
            route: susp.route.clone(),
            method: susp.method.clone(),
            current_step_id: String::new(),
            current_index: 0,
            total_steps,
            data: susp.data.clone(),
            output_data: susp.output_data.filter(|m| !m.is_empty()),
            traces: susp.traces,
            started_at: susp.started_at,
            finished_at: None,
            client_host: "127.0.0.1".to_string(),
            duration_ms: 0.0,
            error: None,
            error_code: None,
            error_type: None,
            route_output: None,
            status_code: kept_code,
            route_status_code: None,
            error_headers: Default::default(),
        };

        self.receive_signal(&mut state, &susp.step_id, name, data, by, timed_out);

        let saga: Vec<SagaAction> = susp
            .compensations
            .into_iter()
            .map(|c| SagaAction {
                step_id: c.step_id,
                compensation: c.compensation,
                payload: c.payload,
            })
            .collect();

        self.emit(job_id, "workflow_resumed", || {
            self.snapshot(&state, &bp).to_value()
        });

        let (final_state, err_opt) = self.run_steps(
            &bp,
            state,
            susp.steps,
            0,
            saga,
            Instant::now(),
            &susp.idem_key,
        );
        let final_state = self.returned(&final_state, &bp);
        if let Some(err) = err_opt {
            Err((Some(final_state), err))
        } else {
            Ok(final_state)
        }
    }
}

impl PipelineManager {
    /// Runs a job to its end or its first pause. `answered` is the code
    /// the request that started it was already answered with (202 for
    /// `/initiate`); otherwise a declared route's request records the code
    /// it answers (D29). `claimed`: the caller already checked the job ID
    /// and claimed it (`/initiate`), so this run only releases it.
    #[allow(clippy::too_many_arguments)]
    fn run_job(
        &self,
        workflow_name: &str,
        endpoint: Option<&APIEndpointConfig>,
        route: &str,
        method: &str,
        payload: ValueMap,
        answered: Option<i32>,
        claimed: bool,
    ) -> Result<ExecutionState, (Option<ExecutionState>, String)> {
        let pipeline_start_time = Instant::now();
        let bp = self
            .blueprint_repo
            .get_blueprint(workflow_name)
            .map_err(|e| {
                (
                    None,
                    format!("workflow blueprint '{}' not found: {}", workflow_name, e),
                )
            })?;

        let job_id = payload
            .get("job_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(new_job_id);

        let idem_key = if let Some(ep) = endpoint {
            format!(
                "{}|{}|{}|{}",
                workflow_name,
                ep.method.to_uppercase(),
                ep.route,
                job_id
            )
        } else {
            format!("{}|{}|{}|{}", workflow_name, method, route, job_id)
        };

        let req_route = if !route.is_empty() {
            route.to_string()
        } else if let Some(ep) = endpoint {
            ep.route.clone()
        } else {
            String::new()
        };

        let req_method = if !method.is_empty() {
            method.to_string()
        } else if let Some(ep) = endpoint {
            ep.method.clone()
        } else {
            String::new()
        };

        let origin = request_origin(&payload);
        if !claimed {
            if let Some(repeat) = self.claim_job_id(
                &bp,
                &job_id,
                &idem_key,
                (workflow_name, &req_route, &req_method),
                &origin,
            ) {
                return match repeat {
                    Repeat::Answer(answer) => *answer,
                    Repeat::Refuse(refusal) => Err(job_id_refusal(&job_id, workflow_name, refusal)),
                };
            }
        }

        let steps_to_run = if let Some(ep) = endpoint {
            if !ep.steps.is_empty() {
                ep.steps.clone()
            } else if !bp.steps.is_empty() {
                bp.steps.clone()
            } else if !bp.api.is_empty() && !bp.api[0].steps.is_empty() {
                bp.api[0].steps.clone()
            } else {
                Vec::new()
            }
        } else if !bp.steps.is_empty() {
            bp.steps.clone()
        } else if !bp.api.is_empty() && !bp.api[0].steps.is_empty() {
            bp.api[0].steps.clone()
        } else {
            Vec::new()
        };

        let client_host = client_host_of(&payload);

        let mut data = payload;
        data.insert("job_id".to_string(), Value::String(job_id.clone()));
        data.insert(JOB_ORIGIN.to_string(), origin);
        // The job's own webhook URLs (D24), for activities that hand a
        // provider its callback URL.
        let paths: ValueMap = bp
            .all_steps()
            .into_iter()
            .filter_map(|s| s.signal_wait().filter(|w| w.is_webhook()))
            .map(|w| {
                let path = format!("{}/webhook/{}/{}", bp.api_prefix(), w.name, job_id);
                (w.name, Value::String(path))
            })
            .collect();
        if paths.is_empty() {
            data.remove(SIGNAL_PATHS);
        } else {
            data.insert(SIGNAL_PATHS.to_string(), Value::Object(paths));
        }

        let state = ExecutionState {
            job_id: job_id.clone(),
            workflow_name: workflow_name.to_string(),
            status: ExecutionStatus::Running,
            route: req_route,
            method: req_method,
            current_step_id: String::new(),
            current_index: 0,
            total_steps: steps_to_run.len(),
            data,
            output_data: None,
            traces: Vec::new(),
            started_at: now_utc(),
            finished_at: None,
            client_host,
            duration_ms: 0.0,
            error: None,
            error_code: None,
            error_type: None,
            route_output: None,
            status_code: answered,
            route_status_code: endpoint.map(route_success_code),
            error_headers: Default::default(),
        };

        let _ = self.save(&state, &bp);
        self.emit(&job_id, "workflow_started", || {
            self.snapshot(&state, &bp).to_value()
        });

        let (final_state, err_opt) = self.run_steps(
            &bp,
            state,
            steps_to_run,
            0,
            Vec::new(),
            pipeline_start_time,
            &idem_key,
        );
        // Ended or paused: a repeat now finds the stored job.
        self.claims.lock().unwrap().remove(&job_id);
        let final_state = self.returned(&final_state, &bp);
        if let Some(err) = err_opt {
            Err((Some(final_state), err))
        } else {
            Ok(final_state)
        }
    }

    /// Checks a job ID before a run (D32). A new ID is claimed for the run,
    /// which releases it when it ends or pauses, and `None` comes back. An
    /// ID the engine already has (running here, in the replay cache, or in
    /// the job store) is a repeat: the first answer for the same caller
    /// sending the same request, a refusal otherwise. Nothing is run or
    /// saved for a repeat, so a stored job is never overwritten.
    fn claim_job_id(
        &self,
        bp: &WorkflowBlueprint,
        job_id: &str,
        idem_key: &str,
        (workflow_name, route, method): (&str, &str, &str),
        origin: &Value,
    ) -> Option<Repeat> {
        let mut claims = self.claims.lock().unwrap();
        let running_here = claims.contains(job_id);
        let existing = self
            .idempotency_manager
            .get(idem_key)
            .or_else(|| self.state_store.read().unwrap().get_state(job_id).ok());
        let Some(existing) = existing else {
            if running_here {
                // Claimed, not saved yet.
                return Some(Repeat::Refuse(JOB_IN_PROGRESS));
            }
            claims.insert(job_id.to_string());
            return None;
        };
        drop(claims);

        // Another workflow's or route's job, or one stored before D32 (no
        // origin to compare): in use, and nothing about it is shown.
        let same_place = existing.workflow_name == workflow_name
            && existing.route == route
            && existing.method.eq_ignore_ascii_case(method);
        let Some(first) = existing.data.get(JOB_ORIGIN).filter(|_| same_place) else {
            return Some(Repeat::Refuse(JOB_ID_IN_USE));
        };
        if first.get("caller") != origin.get("caller") {
            return Some(Repeat::Refuse(JOB_ID_IN_USE));
        }
        if first.get("sha256") != origin.get("sha256") {
            return Some(Repeat::Refuse(JOB_ID_REUSED));
        }
        Some(match existing.status {
            ExecutionStatus::Completed => {
                Repeat::Answer(Box::new(Ok(self.returned(&existing, bp))))
            }
            // The paused answer again, as `result/<job_id>` gives it (D24).
            ExecutionStatus::AwaitingSignal => {
                Repeat::Answer(Box::new(Ok(self.returned(&existing, bp))))
            }
            // A failure is replayed too (D32 answer 3): the client sends a
            // new ID to try again.
            ExecutionStatus::Failed | ExecutionStatus::RolledBack | ExecutionStatus::Cancelled => {
                let err = existing.error.clone().unwrap_or_default();
                Repeat::Answer(Box::new(Err((Some(self.returned(&existing, bp)), err))))
            }
            _ => Repeat::Refuse(JOB_IN_PROGRESS),
        })
    }
}

/// Records the code a declared route's request answers (D29) when the job
/// ends or pauses. A job that already has one keeps it: a resumed job keeps
/// what its first request was answered with.
fn record_answer_code(state: &mut ExecutionState) {
    if state.status_code.is_none() {
        if let Some(route_code) = state.route_status_code {
            state.status_code = Some(answer_code(state, route_code) as i32);
        }
    }
}

/// What the replay cache keeps of a completed run (D6): everything a repeat
/// answers with, the data (which `/execute` returns) and the output (which a
/// declared route returns), but not the traces, which no answer uses.
fn replay_copy(state: &ExecutionState) -> ExecutionState {
    let mut cp = state.clone();
    cp.output_data = state.output_data.as_ref().map(copy_map_recursive);
    cp.traces = Vec::new();
    cp
}

impl IWorkflowEngine for PipelineManager {
    fn execute_sync(
        &self,
        workflow_name: &str,
        payload: ValueMap,
    ) -> Result<ExecutionState, (Option<ExecutionState>, String)> {
        self.execute_endpoint_sync(workflow_name, None, "", "", payload)
    }

    fn execute_endpoint_sync(
        &self,
        workflow_name: &str,
        endpoint: Option<&APIEndpointConfig>,
        route: &str,
        method: &str,
        payload: ValueMap,
    ) -> Result<ExecutionState, (Option<ExecutionState>, String)> {
        self.run_job(workflow_name, endpoint, route, method, payload, None, false)
    }

    fn initiate_async_from(
        &self,
        workflow_name: &str,
        route: &str,
        method: &str,
        payload: ValueMap,
    ) -> Result<ExecutionState, String> {
        let bp = self
            .blueprint_repo
            .get_blueprint(workflow_name)
            .map_err(|e| format!("workflow blueprint '{}' not found: {}", workflow_name, e))?;

        let mut data = payload;
        let job_id = data
            .get("job_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(new_job_id);

        // The same check as a run's (D32); the run this starts only
        // releases the claim.
        let origin = request_origin(&data);
        let idem_key = format!("{}|{}|{}|{}", workflow_name, method, route, job_id);
        if let Some(repeat) = self.claim_job_id(
            &bp,
            &job_id,
            &idem_key,
            (workflow_name, route, method),
            &origin,
        ) {
            return match repeat {
                Repeat::Answer(answer) => match *answer {
                    Ok(st) | Err((Some(st), _)) => Ok(self.snapshot(&st, &bp)),
                    Err((None, err)) => Err(err),
                },
                Repeat::Refuse(refusal) => {
                    let (_, msg) = job_id_refusal(&job_id, workflow_name, refusal);
                    Err(format!("{}: {}", refusal.0, msg))
                }
            };
        }
        data.insert("job_id".to_string(), Value::String(job_id.clone()));
        data.insert(JOB_ORIGIN.to_string(), origin);

        let state = ExecutionState {
            job_id,
            workflow_name: workflow_name.to_string(),
            status: ExecutionStatus::Running,
            route: route.to_string(),
            method: method.to_string(),
            current_step_id: String::new(),
            current_index: 0,
            total_steps: 0,
            data: data.clone(),
            output_data: None,
            traces: Vec::new(),
            started_at: now_utc(),
            finished_at: None,
            client_host: client_host_of(&data),
            duration_ms: 0.0,
            error: None,
            error_code: None,
            error_type: None,
            route_output: None,
            status_code: Some(202),
            route_status_code: None,
            error_headers: Default::default(),
        };
        let _ = self.save(&state, &bp);
        let snap = self.snapshot(&state, &bp);

        let pm_clone = self.clone_handle();
        let wf = workflow_name.to_string();
        let (route, method) = (route.to_string(), method.to_string());
        // The run records the same origin and the 202 this request answers
        // (D29), so its saves keep them.
        let busy = self.in_flight.busy();
        crate::workers::spawn(move || {
            let _busy = busy;
            let _ = pm_clone.run_job(&wf, None, &route, &method, data, Some(202), true);
        });

        Ok(snap)
    }

    fn signal(
        &self,
        job_id: &str,
        name: &str,
        data: ValueMap,
        by: ValueMap,
    ) -> Result<ExecutionState, (Option<ExecutionState>, String)> {
        self.resume(job_id, name, data, by, false)
    }

    fn deliver_webhook(&self, d: WebhookDelivery) -> Result<WebhookOutcome, String> {
        let key = match (&d.job_id, &d.correlation) {
            (Some(id), _) => book_key(&d.workflow_name, &d.wait.name, "job", id),
            (None, Some(v)) => book_key(&d.workflow_name, &d.wait.name, "corr", v),
            (None, None) => {
                return Err("a webhook signal needs its job's URL, or a correlate value".into())
            }
        };
        // The job's own URL names a job of this workflow. The job is stored
        // from the request that starts it, before an activity can hand its
        // URL out, so an unknown job is a URL built wrong: it answers 404,
        // not a kept signal that tells the provider all is well (the
        // tutorial's 35).
        let stored = match &d.job_id {
            Some(id) => match self.state_store.read().unwrap().get_state(id) {
                Ok(st) => Some(st),
                Err(_) => {
                    return Err(format!(
                        "no job {:?}: a job's own webhook URL names a job that has started",
                        id
                    ))
                }
            },
            None => None,
        };
        if stored
            .as_ref()
            .is_some_and(|st| st.workflow_name != d.workflow_name)
        {
            return Err(format!(
                "job {:?} doesn't belong to workflow {:?}",
                d.job_id.unwrap_or_default(),
                d.workflow_name
            ));
        }

        let mut book = self.webhooks.lock().unwrap();
        book.prune();
        let waiting = self
            .suspensions
            .read()
            .unwrap()
            .list()?
            .into_iter()
            .find(|s| {
                s.workflow_name == d.workflow_name
                    && s.wait.is_webhook()
                    && s.wait.name == d.wait.name
                    && match (&d.job_id, &d.correlation) {
                        (Some(id), _) => &s.job_id == id,
                        (None, Some(v)) => &s.correlation == v,
                        (None, None) => false,
                    }
            });
        // A wait kept by another engine on the store (D38) isn't in this
        // one's memory: the job's own URL looks in the store too.
        let candidate = waiting.map(|s| s.job_id).or_else(|| {
            let keeps = self.state_store.read().unwrap().waits().is_some();
            d.job_id.clone().filter(|_| keeps)
        });
        // Taking is atomic: of two deliveries, one gets the wait.
        let taken = candidate
            .and_then(|id| self.take_wait(&id).ok())
            .and_then(|s| {
                if s.workflow_name == d.workflow_name
                    && s.wait.is_webhook()
                    && s.wait.name == d.wait.name
                {
                    Some(s)
                } else {
                    self.put_back(s);
                    None
                }
            });
        if let Some(susp) = taken {
            self.taken(&mut book, &susp);
            drop(book);
            let job_id = susp.job_id.clone();
            let by = vmap! { "source" => "webhook", "name" => d.wait.name.clone() };
            let pm = self.clone_handle();
            let (event, data) = (d.event, d.data);
            let busy = self.in_flight.busy();
            crate::workers::spawn(move || {
                let _busy = busy;
                let _ = pm.resume_taken(susp, &event, data, by, false);
            });
            return Ok(WebhookOutcome::Accepted { job_id });
        }

        if book.received.contains_key(&key) || book.early.contains_key(&key) {
            return Ok(WebhookOutcome::AlreadyReceived);
        }
        // The job is past the wait (it ended, or the wait was signalled or
        // timed out before this engine started remembering).
        if let Some(st) = &stored {
            let past = matches!(
                st.status,
                ExecutionStatus::Completed
                    | ExecutionStatus::Failed
                    | ExecutionStatus::RolledBack
                    | ExecutionStatus::Cancelled
            ) || st.traces.iter().any(|t| {
                t.step_id == d.step_id
                    && (t.status == "SIGNAL_RECEIVED" || t.status == "SIGNAL_TIMED_OUT")
            });
            if past {
                return Ok(WebhookOutcome::AlreadyReceived);
            }
        }
        // Early: kept until the job reaches the wait.
        book.early.insert(
            key,
            EarlySignal {
                event: d.event,
                data: d.data,
                by: vmap! { "source" => "webhook", "name" => d.wait.name.clone() },
                expires: Instant::now()
                    + Duration::from_secs(SignalWait::retention_secs(d.timeout_seconds)),
            },
        );
        Ok(WebhookOutcome::Kept)
    }

    fn stream_events(
        &self,
        job_id: &str,
    ) -> Result<crate::domain::ports::EventSubscription, String> {
        self.state_store.read().unwrap().subscribe_events(job_id)
    }

    fn get_execution_state(&self, job_id: &str) -> Result<ExecutionState, String> {
        self.state_store.read().unwrap().get_state(job_id)
    }

    fn list_execution_states(
        &self,
        workflow_name: &str,
        limit: usize,
    ) -> Result<Vec<ExecutionState>, String> {
        self.state_store
            .read()
            .unwrap()
            .list_states(workflow_name, limit)
    }
}

/// A loop's per-item outcomes, for its `collect` field (decision D22):
/// `{"total", "succeeded": [{"index", "item", "output"}], "failed":
/// [{"index", "item", "error"}]}`, in item order.
#[derive(Default)]
struct LoopCollector {
    succeeded: Vec<Value>,
    failed: Vec<Value>,
}

impl LoopCollector {
    fn succeeded(&mut self, index: usize, item: Value, output: &ValueMap) {
        self.succeeded.push(Value::Object(vmap! {
            "index" => index as i64,
            "item" => item,
            "output" => Value::Object(output.clone()),
        }));
    }

    fn failed(&mut self, index: usize, item: Value, error: &str) {
        self.failed.push(Value::Object(vmap! {
            "index" => index as i64,
            "item" => item,
            "error" => error,
        }));
    }

    /// Puts the outcomes so far in `field` of the job's data, if the loop
    /// names one.
    fn write(&self, field: Option<&str>, data: &mut ValueMap) {
        let Some(field) = field else {
            return;
        };
        data.insert(
            field.to_string(),
            Value::Object(vmap! {
                "total" => (self.succeeded.len() + self.failed.len()) as i64,
                "succeeded" => Value::Array(self.succeeded.clone()),
                "failed" => Value::Array(self.failed.clone()),
            }),
        );
    }
}

/// Where a request came from, as the host put it in the payload
/// (`client_host`, else `client_ip`); `127.0.0.1` when it didn't.
fn client_host_of(payload: &ValueMap) -> String {
    ["client_host", "client_ip"]
        .iter()
        .filter_map(|k| payload.get(*k).and_then(|v| v.as_str()))
        .find(|s| !s.is_empty())
        .unwrap_or("127.0.0.1")
        .to_string()
}

/// An `exceptions` entry that matches any error: `*`, `exception` or
/// `error` (the global handler matches as `*`).
fn is_catch_all(exception: &str) -> bool {
    exception == "*"
        || exception.eq_ignore_ascii_case("exception")
        || exception.eq_ignore_ascii_case("error")
}
