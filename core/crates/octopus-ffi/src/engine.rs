//! The engine exports: one `OctopusEngine` per host engine, blueprints,
//! activity callbacks, runs, jobs, routes, middleware, live events and the
//! visualizer.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use std::sync::mpsc::Receiver;

use octopus_core::adapters::outbound::{ActivityResolver, InMemoryStateStore};
use octopus_core::domain::models::{EngineOptions, ExecutionState, LiveEvent, MiddlewareConfig};
use octopus_core::domain::ports::IActivityExecutor;
use octopus_core::domain::ports::{IBlueprintRepository, IStateStore};
use octopus_core::domain::services::{
    build_middleware, job_list_item, paused_answer, Caller, DeclaredRoute, Middleware, RequestMeta,
    ResponseMeta, RouteAnswer, RouteRequest, ToolingDecision,
};
use octopus_core::json::{self, Value, ValueMap};
use octopus_core::net::IpNet;
use octopus_core::visualizer_html::{render_visualizer_html, render_visualizer_html_for};
use octopus_core::{vmap, Engine};

use crate::{
    guard, json_arg, opt_text, text, write_json, write_out, Error, OctopusBuf,
    OCTOPUS_ERR_WORKFLOW, OCTOPUS_OK, OCTOPUS_STATE_NO_TRACE_PAYLOADS,
};

/// An engine. Opaque to the host; create it with [`octopus_engine_new`] and
/// free it with [`octopus_engine_free`].
///
/// Register blueprints and activities before running workflows: registration
/// waits for running calls to finish.
pub struct OctopusEngine {
    engine: RwLock<Engine>,
    subscriptions: Mutex<HashMap<u64, Subscription>>,
    next_subscription: AtomicU64,
}

/// A live-event subscription: the thread that calls the host's callback, and
/// what ends it.
struct Subscription {
    stopped: Arc<AtomicBool>,
    unsubscribe: Box<dyn FnOnce() + Send>,
    delivery: std::thread::JoinHandle<()>,
}

impl Subscription {
    /// Ends the subscription. When this returns, the callback isn't running
    /// and won't be called again, so the host may free its `user_data`.
    /// Called from the callback itself, it can't wait for the callback to
    /// return, but no other call follows.
    fn end(self) {
        self.stopped.store(true, Ordering::SeqCst);
        (self.unsubscribe)();
        if self.delivery.thread().id() != std::thread::current().id() {
            let _ = self.delivery.join();
        }
    }
}

/// How often a delivery thread with no events checks whether it was stopped.
const DELIVERY_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Collects an activity's result; see [`octopus_out_write`].
pub struct OctopusOut {
    bytes: Vec<u8>,
}

/// An activity implemented by the host. It gets the step input as JSON and
/// writes its result with [`octopus_out_write`]: a JSON object when it returns
/// `OCTOPUS_OK`, otherwise an error message. It may run on any thread the
/// core owns, concurrently with other calls.
pub type OctopusActivityFn = Option<
    unsafe extern "C" fn(
        user_data: *mut c_void,
        input: *const u8,
        input_len: usize,
        out: *mut OctopusOut,
    ) -> i32,
>;

/// Runs an activity the host keeps in its own registry; see
/// [`octopus_set_activity_resolver`]. It gets the activity's name (UTF-8) and
/// its input as JSON, and answers as an [`OctopusActivityFn`] does.
pub type OctopusResolveFn = Option<
    unsafe extern "C" fn(
        user_data: *mut c_void,
        name: *const u8,
        name_len: usize,
        input: *const u8,
        input_len: usize,
        out: *mut OctopusOut,
    ) -> i32,
>;

/// Whether the host knows the named activity (UTF-8).
pub type OctopusHasFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, name: *const u8, name_len: usize) -> bool>;

/// Receives one live event as JSON `{event, data}`, on a thread the core owns.
pub type OctopusEventFn =
    Option<unsafe extern "C" fn(user_data: *mut c_void, event: *const u8, event_len: usize)>;

/// A host pointer handed back to its callbacks. The host keeps it valid for as
/// long as the callback is registered and makes it safe to use from any thread.
#[derive(Clone, Copy)]
struct UserData(*mut c_void);

unsafe impl Send for UserData {}
unsafe impl Sync for UserData {}

unsafe fn engine_ref<'a>(engine: *const OctopusEngine) -> Result<&'a OctopusEngine, Error> {
    engine
        .as_ref()
        .ok_or_else(|| Error::argument("the engine is null"))
}

/// How to write states: whether traces keep their payloads. Unknown bits are
/// refused, so a host can't ask an older core for something it ignores.
fn trace_payloads(flags: u32) -> Result<bool, Error> {
    let known = OCTOPUS_STATE_NO_TRACE_PAYLOADS;
    let unknown = flags & !known;
    if unknown != 0 {
        return Err(Error::argument(format!("unknown flags {:#x}", unknown)));
    }
    Ok(flags & OCTOPUS_STATE_NO_TRACE_PAYLOADS == 0)
}

/// A state as JSON. A run's own result also carries `route_output`: the
/// unmasked output a declared route answers its caller with, while everything
/// else is masked as the stored job is (decision D5). Stored states never
/// carry it.
fn state_value(state: &ExecutionState, payloads: bool) -> Value {
    let mut v = state.to_value_with(payloads);
    if let (Some(out), Value::Object(m)) = (&state.route_output, &mut v) {
        m.insert("route_output".to_string(), Value::Object(out.clone()));
    }
    v
}

fn object(v: Value, what: &str) -> Result<ValueMap, Error> {
    match v {
        Value::Object(m) => Ok(m),
        Value::Null => Ok(ValueMap::new()),
        _ => Err(Error::argument(format!("{} must be a JSON object", what))),
    }
}

fn workflow_error(state: Option<&ExecutionState>, message: &str) -> Error {
    let kind = state
        .and_then(|s| s.error_type.clone())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "WorkflowError".to_string());
    Error::new(OCTOPUS_ERR_WORKFLOW, &kind, message)
}

// --- Lifecycle ---

/// A new engine. `config_json` (may be null) is `{api_key, options}`, where
/// `options` uses `EngineOptions`' field names. Returns null on failure; see
/// [`octopus_last_error`].
///
/// # Safety
/// `config_json` is null or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn octopus_engine_new(config_json: *const c_char) -> *mut OctopusEngine {
    let mut created: *mut OctopusEngine = std::ptr::null_mut();
    guard(|| {
        let cfg = json_arg(config_json, "config_json")?;
        let get = |k: &str| cfg.as_object().and_then(|m| m.get(k));
        let api_key = get("api_key").and_then(|v| v.as_str()).unwrap_or("");
        let mut engine = Engine::new(api_key);
        if let Some(opts) = get("options") {
            engine.set_options(EngineOptions::from_value(opts));
        }
        created = Box::into_raw(Box::new(OctopusEngine {
            engine: RwLock::new(engine),
            subscriptions: Mutex::new(HashMap::new()),
            next_subscription: AtomicU64::new(1),
        }));
        Ok(OCTOPUS_OK)
    });
    created
}

/// Frees an engine and ends its event subscriptions. When it returns, no
/// event callback is running or will run.
///
/// # Safety
/// `engine` came from [`octopus_engine_new`], no call on it is running, and it
/// is not used again.
#[no_mangle]
pub unsafe extern "C" fn octopus_engine_free(engine: *mut OctopusEngine) {
    if engine.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let engine = Box::from_raw(engine);
        let subs = std::mem::take(&mut *engine.subscriptions.lock().unwrap());
        for (_, sub) in subs {
            sub.end();
        }
        engine.engine.read().unwrap().stop_embedded_worker();
    }));
}

// --- Blueprints and activities ---

/// Registers a blueprint written as YAML or JSON.
///
/// # Safety
/// `engine` is a live engine; `blueprint` is a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn octopus_register_blueprint(
    engine: *const OctopusEngine,
    blueprint: *const c_char,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let text = text(blueprint, "blueprint")?;
        e.engine
            .write()
            .unwrap()
            .register_blueprint_yaml(text)
            .map_err(Error::engine)?;
        Ok(OCTOPUS_OK)
    })
}

/// Registers an activity the host implements. Registering a name again
/// replaces it.
///
/// # Safety
/// `engine` is a live engine and `name` a NUL-terminated string. `callback`
/// and `user_data` stay valid while the engine lives.
#[no_mangle]
pub unsafe extern "C" fn octopus_register_activity(
    engine: *const OctopusEngine,
    name: *const c_char,
    callback: OctopusActivityFn,
    user_data: *mut c_void,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let name = text(name, "name")?;
        let callback = callback.ok_or_else(|| Error::argument("the callback is null"))?;
        let user_data = UserData(user_data);
        e.engine.read().unwrap().register_activity_func(
            name,
            Arc::new(move |input: &ValueMap| {
                let user_data = user_data;
                let input = Value::Object(input.clone()).to_json_string();
                let mut out = OctopusOut { bytes: Vec::new() };
                let status = callback(user_data.0, input.as_ptr(), input.len(), &mut out);
                activity_result(status, &out)
            }),
        );
        Ok(OCTOPUS_OK)
    })
}

/// What an activity callback answered: its result object, or its error.
fn activity_result(status: i32, out: &OctopusOut) -> Result<ValueMap, String> {
    let text = String::from_utf8_lossy(&out.bytes);
    if status != OCTOPUS_OK {
        return Err(if text.is_empty() {
            format!("activity failed with status {}", status)
        } else {
            text.into_owned()
        });
    }
    match json::parse(&text) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(Value::Null) => Ok(ValueMap::new()),
        Ok(_) => Err("the activity's result is not a JSON object".to_string()),
        Err(e) => Err(format!("the activity's result is not JSON: {}", e)),
    }
}

/// Lets the host run activities it keeps in its own registry, as an SDK's
/// executor does: an activity with no handler registered by name is run by
/// `call`. `has` tells the core which names the host knows; null means every
/// name. A null `call` removes the resolver. Handlers registered with
/// [`octopus_register_activity`] still come first.
///
/// # Safety
/// `engine` is a live engine. `call`, `has` and `user_data` stay valid while
/// the engine lives, and are safe to use from any thread.
#[no_mangle]
pub unsafe extern "C" fn octopus_set_activity_resolver(
    engine: *const OctopusEngine,
    call: OctopusResolveFn,
    has: OctopusHasFn,
    user_data: *mut c_void,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let Some(call) = call else {
            e.engine.read().unwrap().set_activity_resolver(None);
            return Ok(OCTOPUS_OK);
        };
        let user_data = UserData(user_data);
        let resolver = ActivityResolver {
            call: Arc::new(move |name: &str, input: &ValueMap| {
                let user_data = user_data;
                let input = Value::Object(input.clone()).to_json_string();
                let mut out = OctopusOut { bytes: Vec::new() };
                let status = call(
                    user_data.0,
                    name.as_ptr(),
                    name.len(),
                    input.as_ptr(),
                    input.len(),
                    &mut out,
                );
                activity_result(status, &out)
            }),
            has: Arc::new(move |name: &str| {
                let user_data = user_data;
                match has {
                    None => true,
                    Some(f) => f(user_data.0, name.as_ptr(), name.len()),
                }
            }),
        };
        e.engine
            .read()
            .unwrap()
            .set_activity_resolver(Some(resolver));
        Ok(OCTOPUS_OK)
    })
}

/// A state store the host implements, such as an SDK's own; see
/// [`octopus_set_host_state_store`]. States travel as JSON, in the shape
/// [`octopus_get_state`] writes. Each callback returns `OCTOPUS_OK`, or
/// writes an error message to `out` with [`octopus_out_write`] and returns
/// anything else. They may run on any thread the core owns, concurrently.
#[repr(C)]
pub struct OctopusStateStore {
    /// Stores a job's state, replacing the one stored before.
    pub save: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            state: *const u8,
            state_len: usize,
            out: *mut OctopusOut,
        ) -> i32,
    >,
    /// Writes the job's state to `out`, or `null` (or nothing) when the store
    /// has no such job.
    pub get: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            job_id: *const u8,
            job_id_len: usize,
            out: *mut OctopusOut,
        ) -> i32,
    >,
    /// Writes a JSON array of up to `limit` states of the workflow (UTF-8;
    /// empty for every workflow).
    pub list: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            workflow: *const u8,
            workflow_len: usize,
            limit: usize,
            out: *mut OctopusOut,
        ) -> i32,
    >,
    /// Receives one of the job's live events as JSON `{event, data}`, for a
    /// store that relays them to other instances. May be null. This process's
    /// subscribers ([`octopus_subscribe`]) get the events either way.
    pub publish: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            job_id: *const u8,
            job_id_len: usize,
            event: *const u8,
            event_len: usize,
            out: *mut OctopusOut,
        ) -> i32,
    >,
}

/// The host's store as the core's.
struct HostStateStore {
    save: unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut OctopusOut) -> i32,
    get: unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut OctopusOut) -> i32,
    list: unsafe extern "C" fn(*mut c_void, *const u8, usize, usize, *mut OctopusOut) -> i32,
    publish: Option<
        unsafe extern "C" fn(
            *mut c_void,
            *const u8,
            usize,
            *const u8,
            usize,
            *mut OctopusOut,
        ) -> i32,
    >,
    user_data: UserData,
    /// Live events for this process's subscribers.
    events: Arc<InMemoryStateStore>,
}

impl HostStateStore {
    /// What a callback wrote, or its error.
    fn answer(what: &str, status: i32, out: OctopusOut) -> Result<String, String> {
        let text = String::from_utf8_lossy(&out.bytes).into_owned();
        if status == OCTOPUS_OK {
            Ok(text)
        } else if text.is_empty() {
            Err(format!(
                "the host's state store failed to {} (status {})",
                what, status
            ))
        } else {
            Err(text)
        }
    }

    fn parse_state(text: &str) -> Result<Option<ExecutionState>, String> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        match json::parse(text)
            .map_err(|e| format!("the host's store answered invalid JSON: {}", e))?
        {
            Value::Null => Ok(None),
            v => ExecutionState::from_value(&v).map(Some).ok_or_else(|| {
                "the host's store answered something that is not a state".to_string()
            }),
        }
    }
}

impl IStateStore for HostStateStore {
    fn save_state(&self, state: ExecutionState) -> Result<(), String> {
        let json = state.to_value().to_json_string();
        let mut out = OctopusOut { bytes: Vec::new() };
        let status = unsafe { (self.save)(self.user_data.0, json.as_ptr(), json.len(), &mut out) };
        Self::answer("save", status, out).map(|_| ())
    }

    fn get_state(&self, job_id: &str) -> Result<ExecutionState, String> {
        let mut out = OctopusOut { bytes: Vec::new() };
        let status =
            unsafe { (self.get)(self.user_data.0, job_id.as_ptr(), job_id.len(), &mut out) };
        let text = Self::answer("get", status, out)?;
        Self::parse_state(&text)?.ok_or_else(|| format!("state for job '{}' not found", job_id))
    }

    fn list_states(
        &self,
        workflow_name: &str,
        limit: usize,
    ) -> Result<Vec<ExecutionState>, String> {
        let mut out = OctopusOut { bytes: Vec::new() };
        let status = unsafe {
            (self.list)(
                self.user_data.0,
                workflow_name.as_ptr(),
                workflow_name.len(),
                limit,
                &mut out,
            )
        };
        let text = Self::answer("list", status, out)?;
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }
        match json::parse(&text)
            .map_err(|e| format!("the host's store answered invalid JSON: {}", e))?
        {
            Value::Array(items) => items
                .iter()
                .map(|v| {
                    ExecutionState::from_value(v).ok_or_else(|| {
                        "the host's store listed something that is not a state".to_string()
                    })
                })
                .collect(),
            Value::Null => Ok(Vec::new()),
            _ => Err("the host's store must list states as a JSON array".to_string()),
        }
    }

    fn publish_event(&self, job_id: &str, event: LiveEvent) -> Result<(), String> {
        let Some(publish) = self.publish else {
            return self.events.publish_event(job_id, event);
        };
        let json =
            Value::Object(vmap! { "event" => event.event.as_str(), "data" => event.data.clone() })
                .to_json_string();
        let _ = self.events.publish_event(job_id, event);
        let mut out = OctopusOut { bytes: Vec::new() };
        let status = unsafe {
            publish(
                self.user_data.0,
                job_id.as_ptr(),
                job_id.len(),
                json.as_ptr(),
                json.len(),
                &mut out,
            )
        };
        Self::answer("publish", status, out).map(|_| ())
    }

    fn subscribe_events(
        &self,
        job_id: &str,
    ) -> Result<(Receiver<LiveEvent>, Box<dyn FnOnce() + Send>), String> {
        self.events.subscribe_events(job_id)
    }
}

/// Keeps the engine's jobs in one of the core's stores, set in code:
/// `store_type` as a blueprint's `persistence: store` names it (`sqlite`,
/// `duckdb`, `redis`, `postgres`, ...), with `config` its settings as JSON
/// (`{"sqlite_path": "..."}`, `{"redis_url": "..."}`; null for none). A
/// blueprint's `persistence:` store then doesn't replace it, and it keeps
/// waits as the core's stores do (D38). For a host's options, such as .NET's
/// `EngineOptions.StorePath` (the .NET tutorial's D17).
///
/// # Safety
/// `engine` is a live engine; `store_type` a NUL-terminated string and
/// `config` one or null.
#[no_mangle]
pub unsafe extern "C" fn octopus_set_state_store(
    engine: *const OctopusEngine,
    store_type: *const c_char,
    config: *const c_char,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let store_type = text(store_type, "store_type")?;
        let config = object(json_arg(config, "config")?, "config")?;
        let store =
            octopus_core::adapters::outbound::StoreFactory::new().create(store_type, Some(&config));
        e.engine.write().unwrap().set_state_store(store);
        Ok(OCTOPUS_OK)
    })
}

/// The seconds the activity call running on this thread has left, for a
/// host that can stop the call when its step's `timeout_seconds` runs out
/// (D39): .NET cancels the `CancellationToken` it gives the activity (the
/// .NET tutorial's D10). Negative when the step has no time limit, or no call
/// is running on this thread. Call it from inside the activity callback, on
/// the thread the core called it on.
#[no_mangle]
pub extern "C" fn octopus_activity_time_left() -> f64 {
    octopus_core::deadline::activity_time_left()
        .map(|d| d.as_secs_f64())
        .unwrap_or(-1.0)
}

/// Sets a value the core reads as the environment variable `name`
/// (`OCTOPUS_JWT_SECRET`, `OCTOPUS_API_KEYS`, a webhook's `secret_env`,
/// `SQLITE_PATH`, ...), over the process's own; a null `value` forgets it.
/// The values are the process's, as environment variables are. A host whose
/// own environment native code can't see sets them here: .NET's
/// `Environment.SetEnvironmentVariable` changes only .NET's copy on Linux and
/// macOS (the .NET tutorial's D13).
///
/// # Safety
/// `name` is a NUL-terminated string and `value` one or null.
#[no_mangle]
pub unsafe extern "C" fn octopus_set_env(name: *const c_char, value: *const c_char) -> i32 {
    guard(|| {
        let name = text(name, "name")?;
        if name.is_empty() || name.contains('=') {
            return Err(Error::argument("name: not an environment variable's name"));
        }
        octopus_core::env::set_var(name, opt_text(value, "value")?);
        Ok(OCTOPUS_OK)
    })
}

/// Keeps the engine's jobs in a store the host implements, such as an SDK's
/// own, instead of the core's. A blueprint's `persistence:` store then doesn't
/// replace it (its Temporal settings still apply). `save`, `get` and `list`
/// are required; a null `store` goes back to an in-memory store. The
/// callbacks and `user_data` are copied; the host keeps `user_data` valid
/// until the engine is freed or its store set again.
///
/// # Safety
/// `engine` is a live engine and `store` null or readable. The callbacks and
/// `user_data` are safe to use from any thread.
#[no_mangle]
pub unsafe extern "C" fn octopus_set_host_state_store(
    engine: *const OctopusEngine,
    store: *const OctopusStateStore,
    user_data: *mut c_void,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let Some(store) = store.as_ref() else {
            e.engine.write().unwrap().use_in_memory_state_store();
            return Ok(OCTOPUS_OK);
        };
        let (Some(save), Some(get), Some(list)) = (store.save, store.get, store.list) else {
            return Err(Error::argument("the store needs save, get and list"));
        };
        let host = HostStateStore {
            save,
            get,
            list,
            publish: store.publish,
            user_data: UserData(user_data),
            events: InMemoryStateStore::new(),
        };
        e.engine
            .write()
            .unwrap()
            .set_host_state_store(Arc::new(host));
        Ok(OCTOPUS_OK)
    })
}

/// Sets an activity's result, replacing anything written before.
///
/// # Safety
/// `out` is the pointer the activity was called with, and `bytes` points to
/// `len` readable bytes (or is null when `len` is 0).
#[no_mangle]
pub unsafe extern "C" fn octopus_out_write(out: *mut OctopusOut, bytes: *const u8, len: usize) {
    if let Some(out) = out.as_mut() {
        out.bytes.clear();
        if !bytes.is_null() && len > 0 {
            out.bytes
                .extend_from_slice(std::slice::from_raw_parts(bytes, len));
        }
    }
}

// --- Runs and jobs ---

/// Runs a workflow to its end (or to its first asynchronous step) and writes
/// the job's state to `out`, masked as stored, with `route_output` holding the
/// unmasked output (D5). Returns `OCTOPUS_ERR_WORKFLOW` when the run
/// failed; `out` then holds the state if the job was created. `flags` is 0 or
/// [`OCTOPUS_STATE_NO_TRACE_PAYLOADS`], as for every function that writes a
/// state.
///
/// # Safety
/// `engine` is a live engine, `workflow` a NUL-terminated string, `input_json`
/// null or a NUL-terminated JSON object, and `out` writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_execute(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    input_json: *const c_char,
    flags: u32,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let workflow = text(workflow, "workflow")?;
        let input = object(json_arg(input_json, "input_json")?, "input_json")?;
        let payloads = trace_payloads(flags)?;
        let res = e.engine.read().unwrap().execute_sync(workflow, input);
        match res {
            Ok(state) => {
                write_json(out, &state_value(&state, payloads))?;
                Ok(OCTOPUS_OK)
            }
            Err((state, msg)) => {
                if let Some(ref st) = state {
                    write_json(out, &state_value(st, payloads))?;
                }
                Err(workflow_error(state.as_ref(), &msg))
            }
        }
    })
}

/// Runs a workflow as one of its declared `api:` endpoints, as
/// [`octopus_execute`] does otherwise. `endpoint_index` is the endpoint's
/// position in the blueprint's `api` list, or -1 for none; `route` and
/// `method` (null for none) are recorded on the job and select the endpoint's
/// steps when no index is given.
///
/// # Safety
/// As [`octopus_execute`]; `route` and `method` are null or NUL-terminated.
#[no_mangle]
pub unsafe extern "C" fn octopus_execute_endpoint(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    endpoint_index: i64,
    route: *const c_char,
    method: *const c_char,
    input_json: *const c_char,
    flags: u32,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let workflow = text(workflow, "workflow")?;
        let route = opt_text(route, "route")?.unwrap_or("");
        let method = opt_text(method, "method")?.unwrap_or("");
        let input = object(json_arg(input_json, "input_json")?, "input_json")?;
        let payloads = trace_payloads(flags)?;
        let engine = e.engine.read().unwrap();
        let res = if endpoint_index < 0 && route.is_empty() && method.is_empty() {
            engine.execute_sync(workflow, input)
        } else {
            let bp = engine
                .blueprint_repo
                .get_blueprint(workflow)
                .map_err(Error::not_found)?;
            let endpoint = if endpoint_index < 0 {
                None
            } else {
                Some(bp.api.get(endpoint_index as usize).ok_or_else(|| {
                    Error::not_found(format!(
                        "workflow '{}' has no api entry {}",
                        workflow, endpoint_index
                    ))
                })?)
            };
            engine.execute_endpoint_sync(workflow, endpoint, route, method, input)
        };
        drop(engine);
        match res {
            Ok(state) => {
                write_json(out, &state_value(&state, payloads))?;
                Ok(OCTOPUS_OK)
            }
            Err((state, msg)) => {
                if let Some(ref st) = state {
                    write_json(out, &state_value(st, payloads))?;
                }
                Err(workflow_error(state.as_ref(), &msg))
            }
        }
    })
}

/// Starts a workflow in the background and writes the new job's state.
///
/// # Safety
/// As [`octopus_execute`].
#[no_mangle]
pub unsafe extern "C" fn octopus_initiate_async(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    input_json: *const c_char,
    flags: u32,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let workflow = text(workflow, "workflow")?;
        let input = object(json_arg(input_json, "input_json")?, "input_json")?;
        let payloads = trace_payloads(flags)?;
        let state = e
            .engine
            .read()
            .unwrap()
            .initiate_async(workflow, input)
            .map_err(|m| workflow_error(None, &m))?;
        write_json(out, &state_value(&state, payloads))?;
        Ok(OCTOPUS_OK)
    })
}

/// As [`octopus_initiate_async`], recording the request's `route` and
/// `method` on the job, as a declared route's job records its own. Either may
/// be null or empty. The client host comes from the input's `client_host` or
/// `client_ip`, as for a declared route.
///
/// # Safety
/// As [`octopus_execute`].
#[no_mangle]
pub unsafe extern "C" fn octopus_initiate_async_from(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    route: *const c_char,
    method: *const c_char,
    input_json: *const c_char,
    flags: u32,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let workflow = text(workflow, "workflow")?;
        let route = opt_text(route, "route")?.unwrap_or("");
        let method = opt_text(method, "method")?.unwrap_or("");
        let input = object(json_arg(input_json, "input_json")?, "input_json")?;
        let payloads = trace_payloads(flags)?;
        let state = e
            .engine
            .read()
            .unwrap()
            .initiate_async_from(workflow, route, method, input)
            .map_err(|m| workflow_error(None, &m))?;
        write_json(out, &state_value(&state, payloads))?;
        Ok(OCTOPUS_OK)
    })
}

/// Sends a signal to a job waiting on `await_signal`, resumes it and writes
/// its state. `data_json` and `by_json` may be null.
///
/// # Safety
/// As [`octopus_execute`]; `job_id` and `name` are NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn octopus_signal(
    engine: *const OctopusEngine,
    job_id: *const c_char,
    name: *const c_char,
    data_json: *const c_char,
    by_json: *const c_char,
    flags: u32,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let job_id = text(job_id, "job_id")?;
        let name = text(name, "name")?;
        let data = object(json_arg(data_json, "data_json")?, "data_json")?;
        let by = object(json_arg(by_json, "by_json")?, "by_json")?;
        let payloads = trace_payloads(flags)?;
        let res = e.engine.read().unwrap().signal(job_id, name, data, by);
        match res {
            Ok(state) => {
                write_json(out, &state_value(&state, payloads))?;
                Ok(OCTOPUS_OK)
            }
            Err((state, msg)) => {
                if let Some(ref st) = state {
                    write_json(out, &state_value(st, payloads))?;
                }
                Err(workflow_error(state.as_ref(), &msg))
            }
        }
    })
}

/// Stores a job's state, in the shape [`octopus_get_state`] writes, replacing
/// any state with the same `job_id`.
///
/// # Safety
/// `engine` is a live engine and `state_json` a NUL-terminated JSON object.
#[no_mangle]
pub unsafe extern "C" fn octopus_save_state(
    engine: *const OctopusEngine,
    state_json: *const c_char,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let value = json_arg(state_json, "state_json")?;
        let state = ExecutionState::from_value(&value)
            .ok_or_else(|| Error::argument("state_json is not an execution state"))?;
        e.engine
            .read()
            .unwrap()
            .save_state(state)
            .map_err(Error::engine)?;
        Ok(OCTOPUS_OK)
    })
}

/// Writes a job's state, as the state store holds it.
///
/// # Safety
/// As [`octopus_execute`]; `job_id` is a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn octopus_get_state(
    engine: *const OctopusEngine,
    job_id: *const c_char,
    flags: u32,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let job_id = text(job_id, "job_id")?;
        let payloads = trace_payloads(flags)?;
        let state = e
            .engine
            .read()
            .unwrap()
            .get_execution_state(job_id)
            .map_err(Error::not_found)?;
        write_json(out, &state_value(&state, payloads))?;
        Ok(OCTOPUS_OK)
    })
}

/// Writes the newest jobs as a JSON array; `workflow` null (or empty) means
/// every workflow.
///
/// # Safety
/// As [`octopus_execute`].
#[no_mangle]
pub unsafe extern "C" fn octopus_list_states(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    limit: usize,
    flags: u32,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let workflow = opt_text(workflow, "workflow")?.unwrap_or("");
        let payloads = trace_payloads(flags)?;
        let states = e
            .engine
            .read()
            .unwrap()
            .list_execution_states(workflow, limit)
            .map_err(Error::engine)?;
        let states = states.iter().map(|s| state_value(s, payloads)).collect();
        write_json(out, &Value::Array(states))?;
        Ok(OCTOPUS_OK)
    })
}

/// Writes the newest jobs as the job lists show them (`/api/visualizer/jobs`,
/// `/api/jobs`): a JSON array of `{job_id, workflow_name, workflow, status,
/// status_code, settled_by, route, method, source_ip, client_host,
/// duration_ms, started_at, finished_at, error, error_type}`. `status_code`
/// is the code the job was answered with (D29). `workflow` null (or empty)
/// means every workflow.
///
/// # Safety
/// `engine` is a live engine, `workflow` null or a NUL-terminated string,
/// and `out` writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_list_jobs(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    limit: usize,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let workflow = opt_text(workflow, "workflow")?.unwrap_or("");
        let states = e
            .engine
            .read()
            .unwrap()
            .list_execution_states(workflow, limit)
            .map_err(Error::engine)?;
        let items = states.iter().map(job_list_item).collect();
        write_json(out, &Value::Array(items))?;
        Ok(OCTOPUS_OK)
    })
}

// --- Declared routes ---

/// The declared `api:` routes as a JSON array of
/// `{workflow_name, method, route, status_code, has_body, can_wait}`; `route`
/// uses the OpenAPI path form (`/orders/{id}`), and `can_wait` says a step it
/// runs may pause for a signal, so it may answer `202` (D24). A route that takes files (D45) adds
/// `files` (each `{name, max_size, types, required, multiple, max_count,
/// keep, description}`), `body_cap`, the most its body may hold, and
/// `request_body`, its OpenAPI 3 `requestBody` (a `multipart/form-data`
/// form).
///
/// # Safety
/// `engine` is a live engine and `out` writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_declared_routes(
    engine: *const OctopusEngine,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let eng = e.engine.read().unwrap();
        let blueprints = eng.list_blueprints();
        let routes: Vec<Value> = eng
            .declared_routes()
            .iter()
            .map(|r| {
                let can_wait = blueprints
                    .iter()
                    .find(|bp| bp.workflow_name == r.workflow_name)
                    .is_some_and(|bp| {
                        octopus_core::domain::services::routes::route_can_wait(bp, &r.endpoint)
                    });
                let mut v = vmap! {
                    "workflow_name" => r.workflow_name.clone(),
                    "method" => r.method.clone(),
                    "route" => r.route.clone(),
                    "status_code" => r.status_code as i64,
                    "has_body" => r.has_body(),
                    "can_wait" => can_wait,
                };
                // D45: a route with files takes multipart/form-data, and its
                // body may be up to `body_cap` bytes.
                if !r.endpoint.files.is_empty() {
                    v.insert(
                        "files".into(),
                        Value::Array(r.endpoint.files.iter().map(|f| f.to_value()).collect()),
                    );
                    v.insert(
                        "body_cap".into(),
                        Value::Int(octopus_core::uploads::body_cap(&r.endpoint.files) as i64),
                    );
                    // The form, for the host's API docs (OpenAPI 3).
                    v.insert(
                        "request_body".into(),
                        octopus_core::uploads::openapi_request_body(&r.endpoint.files, None),
                    );
                }
                Value::Object(v)
            })
            .collect();
        write_json(out, &Value::Array(routes))?;
        Ok(OCTOPUS_OK)
    })
}

fn string_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// The declared route `method route`, and the request `request_json` names.
unsafe fn route_and_request(
    e: &OctopusEngine,
    method: *const c_char,
    route: *const c_char,
    request_json: *const c_char,
) -> Result<(DeclaredRoute, RouteRequest), Error> {
    let method = text(method, "method")?.to_uppercase();
    let route = text(route, "route")?;
    let req = object(json_arg(request_json, "request_json")?, "request_json")?;
    let declared = e
        .engine
        .read()
        .unwrap()
        .declared_routes()
        .into_iter()
        .find(|r| r.method == method && r.route == route)
        .ok_or_else(|| Error::not_found(format!("no declared route {} {}", method, route)))?;
    let request = RouteRequest {
        payload: object(
            req.get("payload").cloned().unwrap_or(Value::Null),
            "payload",
        )?,
        job_id_candidates: string_list(req.get("job_id_candidates")),
        client_ip: req
            .get("client_ip")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        injections: req.get("injections").cloned(),
        auth_claims: req.get("auth_claims").cloned(),
        auth: req.get("auth").cloned(),
        client_id: req.get("client_id").cloned(),
        user_id: req.get("user_id").cloned(),
        roles: req.get("roles").cloned(),
        raw: req.get("raw").and_then(|v| v.as_bool()).unwrap_or(false),
        uploads: Vec::new(),
    };
    Ok((declared, request))
}

/// Runs a declared route and writes the answer `{status, headers, body}`.
/// `request_json` is `{payload, job_id_candidates, client_ip, injections,
/// auth_claims, auth, client_id, user_id, roles, raw}`; every field is optional.
/// `auth`, `client_id`, `user_id` and `roles` are the caller auth middleware recorded in
/// the request context (D30, D31); activities get them as `_injected_auth`,
/// `_injected_client_id`, `_injected_user_id` and `_injected_roles` (D33).
///
/// # Safety
/// `engine` is a live engine; `method`, `route` and `request_json` are
/// NUL-terminated strings; `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_call_route(
    engine: *const OctopusEngine,
    method: *const c_char,
    route: *const c_char,
    request_json: *const c_char,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let (declared, request) = route_and_request(e, method, route, request_json)?;
        let answer = e.engine.read().unwrap().call_route(&declared, request);
        write_answer(out, answer)
    })
}

/// Runs a declared route that takes files (`files:`, D45) on a
/// `multipart/form-data` body, and writes the answer as
/// [`octopus_call_route`] does. `request_json` is as there, its `payload`
/// holding the query's and the path's values; `content_type` is the
/// request's header and `body` its bytes, all of them: read no more than the
/// route's `body_cap` (from [`octopus_declared_routes`]), and answer a
/// longer `Content-Length` with [`octopus_upload_too_large`] instead. An
/// upload the route can't take is answered 415, 413 or 400 with no job. A
/// route without files runs as [`octopus_call_route`].
///
/// # Safety
/// `engine` is a live engine; `method`, `route`, `request_json` and
/// `content_type` are NUL-terminated strings; `body` points to `body_len`
/// readable bytes (or is null with `body_len` 0); `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_call_route_upload(
    engine: *const OctopusEngine,
    method: *const c_char,
    route: *const c_char,
    request_json: *const c_char,
    content_type: *const c_char,
    body: *const u8,
    body_len: usize,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let (declared, request) = route_and_request(e, method, route, request_json)?;
        let content_type = if content_type.is_null() {
            ""
        } else {
            text(content_type, "content_type")?
        };
        let body: &[u8] = if body_len == 0 {
            &[]
        } else if body.is_null() {
            return Err(Error::argument("body is null"));
        } else {
            std::slice::from_raw_parts(body, body_len)
        };
        let answer =
            e.engine
                .read()
                .unwrap()
                .call_route_upload(&declared, request, content_type, body);
        write_answer(out, answer)
    })
}

/// A blueprint's declared route by the host's own `method` and `route`:
/// the route as the blueprint gives it, or as the engine mounts it under the
/// blueprint's prefix (`/api/v1.0.0/<workflow>/...`) when it doesn't start
/// with `/api/`.
fn host_route(
    engine: &Engine,
    workflow: &str,
    method: &str,
    route: &str,
) -> Result<DeclaredRoute, Error> {
    let bp = engine
        .blueprint_repo
        .get_blueprint(workflow)
        .map_err(|_| Error::not_found(format!("no blueprint named '{}'", workflow)))?;
    let route = if route.starts_with('/') {
        route.to_string()
    } else {
        format!("/{}", route)
    };
    let prefixed = format!("{}/{}", bp.api_prefix(), route.trim_start_matches('/'));
    engine
        .declared_routes()
        .into_iter()
        .find(|r| {
            r.workflow_name == workflow
                && r.method == method
                && (r.route == route || r.route == prefixed)
        })
        .ok_or_else(|| Error::not_found(format!("no declared route {} {}", method, route)))
}

/// What a declared route takes as files (D45), for a host that runs the
/// route itself: `null` for a route without files, else `{files, body_cap,
/// request_body}` as [`octopus_declared_routes`] gives them. `route` is the
/// blueprint's, with or without the engine's prefix.
///
/// # Safety
/// `engine` is a live engine; `workflow`, `method` and `route` are
/// NUL-terminated strings; `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_route_files(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    method: *const c_char,
    route: *const c_char,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let workflow = text(workflow, "workflow")?;
        let method = text(method, "method")?.to_uppercase();
        let route = text(route, "route")?;
        let r = host_route(&e.engine.read().unwrap(), workflow, &method, route)?;
        let files = &r.endpoint.files;
        let v = if files.is_empty() {
            Value::Null
        } else {
            Value::Object(vmap! {
                "files" => Value::Array(files.iter().map(|f| f.to_value()).collect()),
                "body_cap" => Value::Int(octopus_core::uploads::body_cap(files) as i64),
                "request_body" => octopus_core::uploads::openapi_request_body(files, None),
            })
        };
        write_json(out, &v)?;
        Ok(OCTOPUS_OK)
    })
}

/// Takes a request's files for a declared route (D45), for a host that runs
/// the route itself: checks the `multipart/form-data` body against the
/// route's `files`, keeps each file under the engine (its files go when it
/// closes) and writes `{"form": {fields, files, descriptors}}`: the text
/// fields, each file's descriptor under its name (a list for `multiple`,
/// null or an empty list for an optional file left out), and every
/// descriptor. The host puts `fields` under the query's and the path's
/// values and `files` over them, lists the descriptors' ids under
/// `_uploads` after dropping a client's (D44), and discards them
/// ([`octopus_upload_discard`]) when the request runs nothing, a repeat or a
/// refusal. An upload the route can't take writes `{"refused": {status,
/// headers, body}}`, the answer to send, and keeps nothing.
///
/// # Safety
/// `engine` is a live engine; `workflow`, `method`, `route` and
/// `content_type` are NUL-terminated strings; `body` points to `body_len`
/// readable bytes (or is null with `body_len` 0); `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_upload_take(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    method: *const c_char,
    route: *const c_char,
    content_type: *const c_char,
    body: *const u8,
    body_len: usize,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let workflow = text(workflow, "workflow")?;
        let method = text(method, "method")?.to_uppercase();
        let route = text(route, "route")?;
        let content_type = if content_type.is_null() {
            ""
        } else {
            text(content_type, "content_type")?
        };
        let body: &[u8] = if body_len == 0 {
            &[]
        } else if body.is_null() {
            return Err(Error::argument("body is null"));
        } else {
            std::slice::from_raw_parts(body, body_len)
        };
        let engine = e.engine.read().unwrap();
        let r = host_route(&engine, workflow, &method, route)?;
        let v = match octopus_core::uploads::take(
            &r.endpoint.files,
            engine.upload_owner(),
            content_type,
            body,
        ) {
            Ok(up) => Value::Object(vmap! {
                "form" => Value::Object(vmap! {
                    "fields" => Value::Object(up.fields),
                    "files" => Value::Object(up.files),
                    "descriptors" => Value::Array(up.descriptors),
                }),
            }),
            Err(refusal) => {
                let a = octopus_core::domain::services::upload_refused(refusal);
                let headers: ValueMap = a
                    .headers
                    .into_iter()
                    .map(|(k, v)| (k, Value::String(v)))
                    .collect();
                Value::Object(vmap! {
                    "refused" => Value::Object(vmap! {
                        "status" => a.status as i64,
                        "headers" => Value::Object(headers),
                        "body" => a.body,
                    }),
                })
            }
        };
        write_json(out, &v)?;
        Ok(OCTOPUS_OK)
    })
}

/// The answer to a body over a route's `body_cap` (D45): 413
/// `PayloadTooLargeException`, for a host that refuses the request by its
/// `Content-Length` without reading it. Written as `{status, headers, body}`.
///
/// # Safety
/// `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_upload_too_large(body_cap: u64, out: *mut OctopusBuf) -> i32 {
    guard(|| {
        write_answer(
            out,
            octopus_core::domain::services::upload_refused(octopus_core::uploads::too_large_body(
                body_cap,
            )),
        )
    })
}

/// Where the uploaded file a descriptor names is kept (D45), written as the
/// JSON string of its path. `descriptor_json` is the descriptor from the
/// job's data, `{id, sha256, ...}`: it must carry the file's hash as well as
/// its id. A file that isn't kept any more returns `OCTOPUS_ERR_NOT_FOUND`,
/// with `octopus_last_error`'s type `UploadGone` and its message
/// `[UploadGone,LookupError:410] ...`: an activity that fails with that
/// message answers 410, which isn't retried.
///
/// # Safety
/// `descriptor_json` is a NUL-terminated JSON object; `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_upload_path(
    descriptor_json: *const c_char,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let d = json_arg(descriptor_json, "descriptor_json")?;
        let path = octopus_core::uploads::file_path(&d).map_err(|m| {
            Error::new(
                crate::OCTOPUS_ERR_NOT_FOUND,
                octopus_core::uploads::UPLOAD_GONE,
                m,
            )
        })?;
        write_json(out, &Value::from(path.to_string_lossy().into_owned()))?;
        Ok(OCTOPUS_OK)
    })
}

/// Lets go of the uploaded file a descriptor names now, instead of when its
/// `keep` runs out (D45). A file that's gone already is no error.
///
/// # Safety
/// `descriptor_json` is a NUL-terminated JSON object.
#[no_mangle]
pub unsafe extern "C" fn octopus_upload_discard(descriptor_json: *const c_char) -> i32 {
    guard(|| {
        let d = json_arg(descriptor_json, "descriptor_json")?;
        octopus_core::uploads::discard_file(&d);
        Ok(OCTOPUS_OK)
    })
}

/// Writes a route answer as `{status, headers, body}`.
unsafe fn write_answer(out: *mut OctopusBuf, answer: RouteAnswer) -> Result<i32, Error> {
    let headers: ValueMap = answer
        .headers
        .into_iter()
        .map(|(k, v)| (k, Value::String(v)))
        .collect();
    write_json(
        out,
        &Value::Object(vmap! {
            "status" => answer.status as i64,
            "headers" => Value::Object(headers),
            "body" => answer.body,
        }),
    )?;
    Ok(OCTOPUS_OK)
}

/// Who calls a lookup or signal route, from `caller_json`:
/// `{api_key_ok, auth_claims, roles}`, every field optional. `api_key_ok` is
/// whether the host let the request in on the engine's key: it carries the
/// key, or the engine has none and the tooling rule lets the caller in.
unsafe fn caller_arg(caller_json: *const c_char) -> Result<Caller, Error> {
    let c = object(json_arg(caller_json, "caller_json")?, "caller_json")?;
    let api_key_ok = c
        .get("api_key_ok")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Ok(Caller::from_context(
        api_key_ok,
        c.get("auth_claims"),
        c.get("roles"),
    ))
}

// --- Waiting for a signal (D24) ---

/// The answer to a request whose job is waiting for a signal (D24): `202`
/// with `Location` (the lookup URL), `X-Job-ID` and `X-Execution-Status`,
/// and the body `{job_id, status, waiting_for, expires_at, status_url}`,
/// with `output` when `output_json` is a non-empty object (what the route
/// had returned before the wait). Written as `{status, headers, body}`. The
/// job is read from the engine's store; a job that isn't waiting gets the
/// same answer, from what its last wait recorded.
///
/// # Safety
/// `engine` is a live engine; `workflow` and `job_id` are NUL-terminated
/// strings; `output_json` is null or a NUL-terminated JSON object; `out` is
/// writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_paused_answer(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    job_id: *const c_char,
    output_json: *const c_char,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let workflow = text(workflow, "workflow")?;
        let job_id = text(job_id, "job_id")?;
        let output = object(json_arg(output_json, "output_json")?, "output_json")?;
        let engine = e.engine.read().unwrap();
        let bp = engine
            .blueprint_repo
            .get_blueprint(workflow)
            .map_err(Error::not_found)?;
        let state = engine
            .get_execution_state(job_id)
            .map_err(Error::not_found)?;
        drop(engine);
        write_answer(out, paused_answer(&bp, &state, Some(output)))
    })
}

/// `GET <prefix>/result/<job_id>` (D24): `202` while the job waits or runs,
/// then its answer; `404` for an unknown job or another workflow's. Written
/// as `{status, headers, body}`. The engine API key, the job's starter (the
/// claims' `sub`) or a role of the wait may look; `caller_json` is as for
/// [`octopus_call_signal`].
///
/// # Safety
/// `engine` is a live engine; `workflow` and `job_id` are NUL-terminated
/// strings; `caller_json` is null or a NUL-terminated JSON object; `out` is
/// writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_call_result(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    job_id: *const c_char,
    caller_json: *const c_char,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let workflow = text(workflow, "workflow")?;
        let job_id = text(job_id, "job_id")?;
        let caller = caller_arg(caller_json)?;
        let answer = e
            .engine
            .read()
            .unwrap()
            .call_result(workflow, job_id, &caller);
        write_answer(out, answer)
    })
}

/// `POST <prefix>/signal/<job_id>` (D24): a person's signal, which resumes
/// the job inside the call. `name` is the signal's (the request's `?signal=`
/// or the body's `signal`; null or empty for the wait's own), `data_json`
/// the request's body. `caller_json` is `{api_key_ok, auth_claims, roles}`:
/// a wait with `roles` takes the signal from a caller holding one; otherwise
/// `api_key_ok` is needed. Written as `{status, headers, body}`.
///
/// # Safety
/// `engine` is a live engine; `workflow` and `job_id` are NUL-terminated
/// strings; `name`, `data_json` and `caller_json` are null or NUL-terminated
/// (the JSON ones objects); `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_call_signal(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    job_id: *const c_char,
    name: *const c_char,
    data_json: *const c_char,
    caller_json: *const c_char,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let workflow = text(workflow, "workflow")?;
        let job_id = text(job_id, "job_id")?;
        let name = opt_text(name, "name")?.unwrap_or("");
        let data = object(json_arg(data_json, "data_json")?, "data_json")?;
        let caller = caller_arg(caller_json)?;
        let answer = e
            .engine
            .read()
            .unwrap()
            .call_signal(workflow, job_id, name, data, &caller);
        write_answer(out, answer)
    })
}

/// `POST <prefix>/webhook/<name>[/<job_id>]` (D24): a webhook's signal.
/// `job_id` is null on the shared URL, where the wait's `correlate` finds
/// the job. `headers_json` is the request's headers as a JSON object of
/// strings (names in any case); `body` and `body_len` its raw body, which
/// the wait's `verify` checks byte for byte. No API key: `verify` decides.
/// Written as `{status, headers, body}`.
///
/// # Safety
/// `engine` is a live engine; `workflow` and `name` are NUL-terminated
/// strings; `job_id` and `headers_json` are null or NUL-terminated; `body`
/// points to `body_len` readable bytes (or is null when `body_len` is 0);
/// `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_call_webhook(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    name: *const c_char,
    job_id: *const c_char,
    headers_json: *const c_char,
    body: *const u8,
    body_len: usize,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let workflow = text(workflow, "workflow")?;
        let name = text(name, "name")?;
        let job_id = opt_text(job_id, "job_id")?.filter(|j| !j.is_empty());
        let headers: BTreeMap<String, String> =
            object(json_arg(headers_json, "headers_json")?, "headers_json")?
                .into_iter()
                .map(|(k, v)| (k, v.to_display_string()))
                .collect();
        let raw: &[u8] = if body_len == 0 {
            &[]
        } else if body.is_null() {
            return Err(Error::argument("body is null"));
        } else {
            std::slice::from_raw_parts(body, body_len)
        };
        let answer = e
            .engine
            .read()
            .unwrap()
            .call_webhook(workflow, name, job_id, &headers, raw);
        write_answer(out, answer)
    })
}

// --- Access ---

/// Writes `{decision, detail}`, where `decision` is `allow`, `not_found`,
/// `ask_authorizer`, `require_api_key` or `deny`. `request_json` is
/// `{has_authorizer, client_is_loopback}`.
///
/// # Safety
/// `engine` is a live engine, `request_json` a NUL-terminated string and
/// `out` writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_tooling_decision(
    engine: *const OctopusEngine,
    request_json: *const c_char,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let req = object(json_arg(request_json, "request_json")?, "request_json")?;
        let flag = |k: &str| req.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
        let decision = e
            .engine
            .read()
            .unwrap()
            .tooling_decision(flag("has_authorizer"), flag("client_is_loopback"));
        let (name, detail) = match decision {
            ToolingDecision::Allow => ("allow", ""),
            ToolingDecision::NotFound => ("not_found", ""),
            ToolingDecision::AskAuthorizer => ("ask_authorizer", ""),
            ToolingDecision::RequireApiKey => ("require_api_key", ""),
            ToolingDecision::Deny(d) => ("deny", d),
        };
        write_json(
            out,
            &Value::Object(vmap! { "decision" => name, "detail" => detail }),
        )?;
        Ok(OCTOPUS_OK)
    })
}

/// Whether the `X-API-Key` header (or, when the options allow it, the
/// `api_key` query parameter) opens the engine's protected routes. Null
/// arguments count as empty; always true when the engine has no key.
///
/// # Safety
/// `engine` is a live engine; `header` and `query` are null or NUL-terminated.
#[no_mangle]
pub unsafe extern "C" fn octopus_api_key_allows(
    engine: *const OctopusEngine,
    header: *const c_char,
    query: *const c_char,
) -> bool {
    let mut allowed = false;
    guard(|| {
        let e = engine_ref(engine)?;
        let header = opt_text(header, "header")?.unwrap_or("");
        let query = opt_text(query, "query")?.unwrap_or("");
        allowed = e.engine.read().unwrap().api_key_allows(header, query);
        Ok(OCTOPUS_OK)
    });
    allowed
}

// --- Middleware ---

/// Writes the blueprints' middleware chain as `[{name, built_in, workflow,
/// entry}]`, in order: every declaration is a link (D46), and `workflow` and
/// `entry` name the blueprint and the index of its `middlewares:` entry it was
/// made from (null for the engine's own check). The host runs each link: a
/// built-in one through [`octopus_middleware_before`] and
/// [`octopus_middleware_after`] with its index, any other with its own
/// implementation of that entry.
///
/// # Safety
/// `engine` is a live engine and `out` writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_middleware_chain(
    engine: *const OctopusEngine,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let links: Vec<Value> = e
            .engine
            .read()
            .unwrap()
            .middleware_chain()
            .iter()
            .map(|l| {
                let (workflow, entry) = match &l.source {
                    Some((w, i)) => (Value::String(w.clone()), Value::Int(*i as i64)),
                    None => (Value::Null, Value::Null),
                };
                Value::Object(vmap! {
                    "name" => l.config.name.clone(),
                    "built_in" => l.middleware.is_some(),
                    "workflow" => workflow,
                    "entry" => entry,
                })
            })
            .collect();
        write_json(out, &Value::Array(links))?;
        Ok(OCTOPUS_OK)
    })
}

/// A request as JSON `{method, path, headers, query, client_ip, body,
/// context}`, owned so it can lend a `RequestMeta`. `query` maps each name to
/// a list of values; `body` is text.
struct OwnedRequest {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    query: BTreeMap<String, Vec<String>>,
    client_ip: String,
    body: Vec<u8>,
    context: ValueMap,
}

impl OwnedRequest {
    fn from_value(v: &ValueMap) -> Self {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let headers = match v.get("headers") {
            Some(Value::Object(m)) => m
                .iter()
                .filter_map(|(k, x)| x.as_str().map(|s| (k.clone(), s.to_string())))
                .collect(),
            _ => BTreeMap::new(),
        };
        let query = match v.get("query") {
            Some(Value::Object(m)) => m
                .iter()
                .map(|(k, x)| {
                    let vals = match x {
                        Value::String(s) => vec![s.clone()],
                        other => string_list(Some(other)),
                    };
                    (k.clone(), vals)
                })
                .collect(),
            _ => BTreeMap::new(),
        };
        let context = match v.get("context") {
            Some(Value::Object(m)) => m.clone(),
            _ => ValueMap::new(),
        };
        Self {
            method: s("method").to_uppercase(),
            path: s("path"),
            headers,
            query,
            client_ip: s("client_ip"),
            body: s("body").into_bytes(),
            context,
        }
    }

    fn meta(&self) -> RequestMeta<'_> {
        RequestMeta {
            method: &self.method,
            path: &self.path,
            headers: &self.headers,
            query: &self.query,
            client_ip: &self.client_ip,
            body: &self.body,
            context: &self.context,
        }
    }
}

/// A middleware's `before` on a request given as JSON; writes its decision.
unsafe fn run_before(
    mw: &dyn Middleware,
    request_json: *const c_char,
    out: *mut OctopusBuf,
) -> Result<i32, Error> {
    let req = OwnedRequest::from_value(&object(
        json_arg(request_json, "request_json")?,
        "request_json",
    )?);
    let d = mw.before(&req.meta());
    let headers: ValueMap = d
        .headers
        .into_iter()
        .map(|(k, v)| (k, Value::String(v)))
        .collect();
    let respond = match d.respond {
        None => Value::Null,
        Some(r) => Value::Object(vmap! {
            "status" => r.status as i64,
            "content_type" => r.content_type,
            "body" => String::from_utf8_lossy(&r.body).into_owned(),
        }),
    };
    write_json(
        out,
        &Value::Object(vmap! {
            "headers" => Value::Object(headers),
            "context" => Value::Object(d.context),
            "respond" => respond,
        }),
    )?;
    Ok(OCTOPUS_OK)
}

/// A middleware's `after`, with the request and response given as JSON.
unsafe fn run_after(
    mw: &dyn Middleware,
    request_json: *const c_char,
    response_json: *const c_char,
) -> Result<i32, Error> {
    let req = OwnedRequest::from_value(&object(
        json_arg(request_json, "request_json")?,
        "request_json",
    )?);
    let resp = object(json_arg(response_json, "response_json")?, "response_json")?;
    let body = resp
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .as_bytes()
        .to_vec();
    mw.after(
        &req.meta(),
        &ResponseMeta {
            status: resp.get("status").and_then(|v| v.as_i64()).unwrap_or(200) as u16,
            body: &body,
            duration_ms: resp
                .get("duration_ms")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
        },
    );
    Ok(OCTOPUS_OK)
}

unsafe fn built_in(
    e: &OctopusEngine,
    index: usize,
) -> Result<Arc<dyn octopus_core::domain::services::Middleware>, Error> {
    let chain = e.engine.read().unwrap().middleware_chain();
    chain
        .get(index)
        .and_then(|l| l.middleware.clone())
        .ok_or_else(|| Error::not_found(format!("no built-in middleware at index {}", index)))
}

/// Asks a built-in middleware about a request and writes its decision
/// `{headers, context, respond}`, where `respond` is null (go on) or
/// `{status, content_type, body}` (answer with this and stop).
///
/// # Safety
/// `engine` is a live engine, `request_json` a NUL-terminated string and
/// `out` writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_middleware_before(
    engine: *const OctopusEngine,
    index: usize,
    request_json: *const c_char,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let mw = built_in(e, index)?;
        run_before(mw.as_ref(), request_json, out)
    })
}

/// Tells a built-in middleware how the request was answered, once the rest
/// of the chain has run. `response_json` is `{status, body, duration_ms}`;
/// `request_json.context` holds what the handler left there.
///
/// # Safety
/// `engine` is a live engine; both JSON arguments are NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn octopus_middleware_after(
    engine: *const OctopusEngine,
    index: usize,
    request_json: *const c_char,
    response_json: *const c_char,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let mw = built_in(e, index)?;
        run_after(mw.as_ref(), request_json, response_json)
    })
}

/// One built-in middleware, built from a config of its own rather than taken
/// from the blueprints' chain: a host that builds a middleware stack per
/// blueprint uses one for each built-in it lists. Create it with
/// [`octopus_middleware_new`] and free it with [`octopus_middleware_free`].
pub struct OctopusMiddleware {
    mw: Arc<dyn Middleware>,
}

/// Builds the built-in middleware `config_json` names (a blueprint's
/// `middlewares:` entry as JSON: `{name, config, excludes, includes,
/// exceptions, ...}`) and stores it in `*out`. Activities it runs (`exceptions:`
/// handlers, a response audit) are the engine's. `OCTOPUS_ERR_NOT_FOUND` when
/// the core has no built-in of that name; the host then runs its own.
///
/// # Safety
/// `engine` is a live engine, `config_json` a NUL-terminated string and `out`
/// writable. The middleware may outlive the engine.
#[no_mangle]
pub unsafe extern "C" fn octopus_middleware_new(
    engine: *const OctopusEngine,
    config_json: *const c_char,
    out: *mut *mut OctopusMiddleware,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let out = out.as_mut().ok_or_else(|| Error::argument("out is null"))?;
        *out = std::ptr::null_mut();
        let value = json_arg(config_json, "config_json")?;
        let cfg = MiddlewareConfig::from_value(&value)
            .ok_or_else(|| Error::argument("a middleware config is a JSON object with a name"))?;
        let (executor, dispatcher) = {
            let engine = e.engine.read().unwrap();
            let executor: Arc<dyn IActivityExecutor> = engine.activity_executor.clone();
            (executor, engine.async_dispatcher.clone())
        };
        let mw = build_middleware(&cfg, Some(executor), Some(dispatcher)).ok_or_else(|| {
            Error::not_found(format!("no built-in middleware named '{}'", cfg.name))
        })?;
        *out = Box::into_raw(Box::new(OctopusMiddleware { mw }));
        Ok(OCTOPUS_OK)
    })
}

/// [`octopus_middleware_new`] for the `index`-th entry of a registered
/// blueprint's `middlewares:`, as the core read it from the blueprint.
/// `OCTOPUS_ERR_NOT_FOUND` for an unknown workflow or index, or a name the
/// core has no built-in for.
///
/// # Safety
/// `engine` is a live engine, `workflow` a NUL-terminated string and `out`
/// writable. The middleware may outlive the engine.
#[no_mangle]
pub unsafe extern "C" fn octopus_blueprint_middleware_new(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    index: usize,
    out: *mut *mut OctopusMiddleware,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let out = out.as_mut().ok_or_else(|| Error::argument("out is null"))?;
        *out = std::ptr::null_mut();
        let workflow = text(workflow, "workflow")?;
        let engine = e.engine.read().unwrap();
        let bp = engine
            .blueprint_repo
            .get_blueprint(workflow)
            .map_err(Error::not_found)?;
        let mut cfg = bp
            .middlewares
            .get(index)
            .ok_or_else(|| {
                Error::not_found(format!(
                    "'{}' has no middleware at index {}",
                    workflow, index
                ))
            })?
            .clone();
        cfg.auth_mode = bp.auth.clone();
        let executor: Arc<dyn IActivityExecutor> = engine.activity_executor.clone();
        let mw = build_middleware(&cfg, Some(executor), Some(engine.async_dispatcher.clone()))
            .ok_or_else(|| {
                Error::not_found(format!("no built-in middleware named '{}'", cfg.name))
            })?;
        *out = Box::into_raw(Box::new(OctopusMiddleware { mw }));
        Ok(OCTOPUS_OK)
    })
}

/// The engine's check that someone authenticated (D30) for a registered
/// blueprint with `auth: any`, stored in `*out`, and in `*after` the index
/// of the `middlewares:` entry it runs after (the last auth middleware). A
/// host that builds a middleware stack per blueprint runs it there, as a
/// built-in. `OCTOPUS_ERR_NOT_FOUND` when the blueprint needs none (or is
/// unknown).
///
/// # Safety
/// `engine` is a live engine, `workflow` a NUL-terminated string, `after`
/// and `out` writable. The middleware may outlive the engine.
#[no_mangle]
pub unsafe extern "C" fn octopus_blueprint_auth_check_new(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    after: *mut usize,
    out: *mut *mut OctopusMiddleware,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let out = out.as_mut().ok_or_else(|| Error::argument("out is null"))?;
        *out = std::ptr::null_mut();
        let after = after
            .as_mut()
            .ok_or_else(|| Error::argument("after is null"))?;
        let workflow = text(workflow, "workflow")?;
        let (index, mw) = e
            .engine
            .read()
            .unwrap()
            .auth_check(workflow)
            .ok_or_else(|| Error::not_found(format!("'{}' needs no auth check", workflow)))?;
        *after = index;
        *out = Box::into_raw(Box::new(OctopusMiddleware { mw }));
        Ok(OCTOPUS_OK)
    })
}

/// Counts the middleware `name`, which the host runs, as auth (D30): under
/// `auth: any` it takes part in the engine's check that someone
/// authenticated. It records its caller by setting `auth` (and `client_id`
/// or `user_id`) in the request context. `credential` (may be null) is
/// what a caller sends it, for the refusal.
///
/// # Safety
/// `engine` is a live engine; `name` is a NUL-terminated string and
/// `credential` one or null.
#[no_mangle]
pub unsafe extern "C" fn octopus_register_auth_middleware(
    engine: *const OctopusEngine,
    name: *const c_char,
    credential: *const c_char,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let name = text(name, "name")?;
        let credential = if credential.is_null() {
            ""
        } else {
            text(credential, "credential")?
        };
        e.engine
            .read()
            .unwrap()
            .register_auth_middleware(name, credential);
        Ok(OCTOPUS_OK)
    })
}

/// Frees a middleware from [`octopus_middleware_new`],
/// [`octopus_blueprint_middleware_new`] or
/// [`octopus_blueprint_auth_check_new`]. Null is ignored.
///
/// # Safety
/// `mw` is null or a middleware not yet freed, and no call is using it.
#[no_mangle]
pub unsafe extern "C" fn octopus_middleware_free(mw: *mut OctopusMiddleware) {
    if !mw.is_null() {
        drop(Box::from_raw(mw));
    }
}

/// [`octopus_middleware_before`] for a middleware from
/// [`octopus_middleware_new`].
///
/// # Safety
/// `mw` is a live middleware, `request_json` a NUL-terminated string and
/// `out` writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_middleware_run_before(
    mw: *const OctopusMiddleware,
    request_json: *const c_char,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let mw = mw
            .as_ref()
            .ok_or_else(|| Error::argument("the middleware is null"))?;
        run_before(mw.mw.as_ref(), request_json, out)
    })
}

/// [`octopus_middleware_after`] for a middleware from
/// [`octopus_middleware_new`].
///
/// # Safety
/// `mw` is a live middleware; both JSON arguments are NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn octopus_middleware_run_after(
    mw: *const OctopusMiddleware,
    request_json: *const c_char,
    response_json: *const c_char,
) -> i32 {
    guard(|| {
        let mw = mw
            .as_ref()
            .ok_or_else(|| Error::argument("the middleware is null"))?;
        run_after(mw.mw.as_ref(), request_json, response_json)
    })
}

/// Writes the client's IP as text: the TCP `peer`, or what `X-Forwarded-For`
/// / `X-Real-IP` say when the peer is one of the engine's `trusted_proxies`
/// (D11). Null arguments count as empty.
///
/// # Safety
/// `engine` is a live engine; the strings are null or NUL-terminated; `out`
/// is writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_client_ip(
    engine: *const OctopusEngine,
    peer: *const c_char,
    forwarded_for: *const c_char,
    real_ip: *const c_char,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let peer = opt_text(peer, "peer")?.unwrap_or("");
        let forwarded_for = opt_text(forwarded_for, "forwarded_for")?.unwrap_or("");
        let real_ip = opt_text(real_ip, "real_ip")?.unwrap_or("");
        let trusted: Vec<IpNet> = e
            .engine
            .read()
            .unwrap()
            .options()
            .trusted_proxies
            .iter()
            .filter_map(|p| IpNet::parse(p).ok())
            .collect();
        let ip = octopus_core::net::client_ip(peer, forwarded_for, real_ip, &trusted);
        write_out(out, ip.into_bytes())?;
        Ok(OCTOPUS_OK)
    })
}

// --- Live events ---

/// Calls `callback` with each live event of a job, one at a time on a thread
/// of its own, until [`octopus_unsubscribe`] or [`octopus_engine_free`].
/// Returns the subscription ID, or 0 on failure.
///
/// # Safety
/// `engine` is a live engine and `job_id` a NUL-terminated string. `callback`
/// and `user_data` stay valid until `octopus_unsubscribe` (or
/// `octopus_engine_free`) returns.
#[no_mangle]
pub unsafe extern "C" fn octopus_subscribe_events(
    engine: *const OctopusEngine,
    job_id: *const c_char,
    callback: OctopusEventFn,
    user_data: *mut c_void,
) -> u64 {
    let mut id = 0;
    guard(|| {
        let e = engine_ref(engine)?;
        let job_id = text(job_id, "job_id")?;
        let callback = callback.ok_or_else(|| Error::argument("the callback is null"))?;
        let (rx, unsubscribe) = e
            .engine
            .read()
            .unwrap()
            .subscribe_events(job_id)
            .map_err(Error::engine)?;
        let user_data = UserData(user_data);
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopped);
        let delivery = std::thread::spawn(move || {
            let user_data = user_data;
            // Events still queued when the subscription ends are dropped: the
            // host may free user_data as soon as octopus_unsubscribe returns.
            loop {
                match rx.recv_timeout(DELIVERY_POLL) {
                    Ok(ev) => {
                        if stop.load(Ordering::SeqCst) {
                            break;
                        }
                        let text = Value::Object(vmap! { "event" => ev.event, "data" => ev.data })
                            .to_json_string();
                        callback(user_data.0, text.as_ptr(), text.len());
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        if stop.load(Ordering::SeqCst) {
                            break;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        id = e.next_subscription.fetch_add(1, Ordering::Relaxed);
        e.subscriptions.lock().unwrap().insert(
            id,
            Subscription {
                stopped,
                unsubscribe,
                delivery,
            },
        );
        Ok(OCTOPUS_OK)
    });
    id
}

/// Ends a subscription. When it returns, the callback isn't running and won't
/// be called again: events still queued are dropped, and the host may free
/// `user_data`. It waits for a callback that is running to return, so don't
/// call it while holding a lock the callback takes. From inside the callback
/// it returns at once, and no further call follows.
///
/// # Safety
/// `engine` is a live engine.
#[no_mangle]
pub unsafe extern "C" fn octopus_unsubscribe(engine: *const OctopusEngine, subscription: u64) {
    guard(|| {
        let e = engine_ref(engine)?;
        // Out of the map first: the callback may call into the engine while
        // this waits for it.
        let sub = e.subscriptions.lock().unwrap().remove(&subscription);
        if let Some(sub) = sub {
            sub.end();
        }
        Ok(OCTOPUS_OK)
    });
}

// --- Visualizer and worker ---

/// Writes the visualizer graph JSON for a workflow, with a job's progress when
/// `job_id` (may be null) names one.
///
/// # Safety
/// `engine` is a live engine, `workflow` a NUL-terminated string and `out`
/// writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_compile_diagram(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    job_id: *const c_char,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let workflow = text(workflow, "workflow")?;
        let job_id = opt_text(job_id, "job_id")?.filter(|j| !j.is_empty());
        let graph = e
            .engine
            .read()
            .unwrap()
            .compile_diagram(workflow, job_id, None, None)
            .map_err(Error::not_found)?;
        write_json(out, &Value::Object(graph))?;
        Ok(OCTOPUS_OK)
    })
}

/// Writes the visualizer page (HTML).
///
/// # Safety
/// Both arguments are NUL-terminated strings; `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_visualizer_html(
    route_prefix: *const c_char,
    default_domain: *const c_char,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let prefix = text(route_prefix, "route_prefix")?;
        let domain = text(default_domain, "default_domain")?;
        write_out(out, render_visualizer_html(domain, prefix).into_bytes())?;
        Ok(OCTOPUS_OK)
    })
}

/// [`octopus_compile_diagram`] for one declared endpoint: `route` and
/// `method` (either may be null) pick the `api:` entry whose steps to draw.
///
/// # Safety
/// `engine` is a live engine, `workflow` a NUL-terminated string, the others
/// null or NUL-terminated, and `out` writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_compile_endpoint_diagram(
    engine: *const OctopusEngine,
    workflow: *const c_char,
    job_id: *const c_char,
    route: *const c_char,
    method: *const c_char,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        let workflow = text(workflow, "workflow")?;
        let job_id = opt_text(job_id, "job_id")?.filter(|j| !j.is_empty());
        let route = opt_text(route, "route")?.filter(|r| !r.is_empty());
        let method = opt_text(method, "method")?.filter(|m| !m.is_empty());
        let graph = e
            .engine
            .read()
            .unwrap()
            .compile_diagram(workflow, job_id, route, method)
            .map_err(Error::not_found)?;
        write_json(out, &Value::Object(graph))?;
        Ok(OCTOPUS_OK)
    })
}

/// Writes the visualizer page (HTML), its step inspector naming the host's
/// `activity_language` (for example `C#`).
///
/// # Safety
/// The three arguments are NUL-terminated strings; `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn octopus_visualizer_page(
    route_prefix: *const c_char,
    default_domain: *const c_char,
    activity_language: *const c_char,
    out: *mut OctopusBuf,
) -> i32 {
    guard(|| {
        let prefix = text(route_prefix, "route_prefix")?;
        let domain = text(default_domain, "default_domain")?;
        let language = text(activity_language, "activity_language")?;
        write_out(
            out,
            render_visualizer_html_for(domain, prefix, language).into_bytes(),
        )?;
        Ok(OCTOPUS_OK)
    })
}

/// Starts the embedded Temporal worker, when a blueprint configured Temporal
/// and the core was built with it. Otherwise does nothing.
///
/// # Safety
/// `engine` is a live engine.
#[no_mangle]
pub unsafe extern "C" fn octopus_start_worker(engine: *const OctopusEngine) -> i32 {
    guard(|| {
        let e = engine_ref(engine)?;
        e.engine
            .read()
            .unwrap()
            .start_embedded_worker()
            .map_err(Error::engine)?;
        Ok(OCTOPUS_OK)
    })
}

/// Stops the embedded Temporal worker.
///
/// # Safety
/// `engine` is a live engine.
#[no_mangle]
pub unsafe extern "C" fn octopus_stop_worker(engine: *const OctopusEngine) -> i32 {
    guard(|| {
        engine_ref(engine)?
            .engine
            .read()
            .unwrap()
            .stop_embedded_worker();
        Ok(OCTOPUS_OK)
    })
}
