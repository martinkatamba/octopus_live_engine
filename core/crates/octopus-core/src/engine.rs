//! The engine, wired: blueprints, activities, state store, async dispatcher,
//! pipeline, visualizer and middleware, behind one value a host holds. The
//! Rust host and the FFI both build on it; neither wires the parts itself.

use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex};

#[cfg(feature = "temporal")]
use crate::adapters::outbound::TemporalAsyncActivityDispatcher;
use crate::adapters::outbound::{
    ActivityResolver, CallableActivityExecutor, InMemoryAsyncActivityDispatcher,
    InMemoryStateStore, StoreFactory, YamlBlueprintRepository,
};
use crate::crypto::constant_time_eq;
use crate::domain::models::{
    APIEndpointConfig, EngineOptions, ErrorHandlingConfig, ExecutionState,
    GlobalExceptionHandlerConfig, MiddlewareConfig, WorkflowBlueprint,
};
use crate::domain::ports::{
    ActivityFunc, IActivityExecutor, IAsyncActivityDispatcher, IBlueprintRepository, IStateStore,
    ISuspensionStore, IVisualizerCompiler, IWorkflowEngine, IntoActivityFunc,
};
use crate::domain::services::{
    build_auth_check, build_middleware, decide_tooling_access, declared_routes, result_answer,
    run_declared_route, run_execute, signal_answer, webhook_answer, Caller, DeclaredRoute,
    Middleware, PipelineManager, RecordsRefusals, RouteAnswer, RouteRequest, ToolingDecision,
    VisualizerService,
};
use crate::json::{Value, ValueMap};

/// How long [`Engine::close_state_store`] waits for the work still running
/// in the background before it closes the store (D42).
pub const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// One entry of the blueprints' middleware chain.
#[derive(Clone)]
pub struct ChainLink {
    pub config: MiddlewareConfig,
    /// The built-in middleware `config` names; `None` when the core does not
    /// know the name, so the host may supply its own.
    pub middleware: Option<Arc<dyn Middleware>>,
    /// The blueprint and the index of its `middlewares:` entry the link was
    /// made from; `None` for the engine's own check (D30).
    pub source: Option<(String, usize)>,
}

pub struct Engine {
    pub blueprint_repo: Arc<YamlBlueprintRepository>,
    pub activity_executor: Arc<CallableActivityExecutor>,
    pub state_store: Arc<dyn IStateStore>,
    in_memory_store: Option<Arc<InMemoryStateStore>>,
    /// The host set the store ([`Engine::set_host_state_store`]): blueprints'
    /// `persistence:` stores don't replace it.
    host_store: bool,
    pub pipeline_manager: Arc<PipelineManager>,
    pub visualizer_service: Arc<VisualizerService>,
    pub api_key: String,
    pub async_dispatcher: Arc<dyn IAsyncActivityDispatcher>,
    #[cfg(feature = "temporal")]
    temporal_dispatcher: Option<Arc<TemporalAsyncActivityDispatcher>>,
    options: EngineOptions,
    /// Built on first use and kept, so rate-limit counters and caches live as
    /// long as the engine; registering a blueprint rebuilds it.
    middleware_chain: Mutex<Option<Arc<Vec<ChainLink>>>>,
    /// Middleware registered in code as auth (D30): name to what a caller
    /// sends it.
    auth_middleware: Mutex<BTreeMap<String, String>>,
    /// Whose uploaded files these are in the process's store (D45): they go
    /// when the engine closes.
    upload_owner: String,
}

impl Drop for Engine {
    fn drop(&mut self) {
        crate::uploads::discard_owner(&self.upload_owner);
    }
}

impl Engine {
    /// An engine with an in-memory state store and dispatcher. An empty
    /// `api_key` leaves the engine's own routes unprotected.
    pub fn new(api_key: &str) -> Self {
        let repo = YamlBlueprintRepository::new();
        let executor = CallableActivityExecutor::new();
        let in_mem_store = InMemoryStateStore::new();
        let store: Arc<dyn IStateStore> = in_mem_store.clone();
        let dispatcher: Arc<dyn IAsyncActivityDispatcher> = InMemoryAsyncActivityDispatcher::new();

        let pipeline = PipelineManager::new_with_dispatcher(
            repo.clone(),
            executor.clone(),
            store.clone(),
            Some(dispatcher.clone()),
        );
        let visualizer = VisualizerService::new(repo.clone(), store.clone());

        Self {
            blueprint_repo: repo,
            activity_executor: executor,
            state_store: store,
            in_memory_store: Some(in_mem_store),
            host_store: false,
            pipeline_manager: pipeline,
            visualizer_service: visualizer,
            api_key: api_key.to_string(),
            async_dispatcher: dispatcher,
            #[cfg(feature = "temporal")]
            temporal_dispatcher: None,
            options: EngineOptions::default(),
            middleware_chain: Mutex::new(None),
            auth_middleware: Mutex::new(BTreeMap::new()),
            upload_owner: crate::crypto::random_bytes(8)
                .iter()
                .map(|b| format!("{:02x}", b))
                .collect(),
        }
    }

    pub fn set_options(&mut self, opts: EngineOptions) {
        self.options = opts.clone();
        self.pipeline_manager.set_options(opts.clone());
        if let Some(ref mem) = self.in_memory_store {
            mem.set_limit(opts.max_stored_executions);
        }
    }

    pub fn options(&self) -> EngineOptions {
        self.options.clone()
    }

    // --- Wiring ---

    /// Keeps the jobs in `store`, set in code: a blueprint's `persistence:`
    /// store then doesn't replace it, as the reference says ("a store the
    /// host sets in code wins"); its Temporal settings still apply. Up to
    /// core 0.10 a blueprint registered later replaced it (the tutorial's 20).
    pub fn set_state_store(&mut self, store: Arc<dyn IStateStore>) {
        self.install_state_store(store);
        self.host_store = true;
    }

    /// Keeps the jobs in a store the host provides, such as an SDK's own; the
    /// same as [`Engine::set_state_store`].
    pub fn set_host_state_store(&mut self, store: Arc<dyn IStateStore>) {
        self.set_state_store(store);
    }

    /// Lets go of the job store's files (D41): call it when the host shuts
    /// down. A SQLite store closes its connection and leaves
    /// [`open_sqlite_files`](crate::adapters::outbound::sql_backend::open_sqlite_files);
    /// the engine still works, and opens the file again if it's used.
    ///
    /// It first waits up to [`CLOSE_WAIT`] for the work still running in the
    /// background to finish, so the jobs' last writes don't open the file
    /// again (D42); [`close_state_store_within`](Self::close_state_store_within)
    /// takes the wait and says whether it finished.
    pub fn close_state_store(&self) {
        self.close_state_store_within(CLOSE_WAIT);
    }

    /// [`close_state_store`](Self::close_state_store), waiting up to `wait`
    /// for the work in the background: a 202's job, a webhook's resume, async
    /// steps, compensations and post-request activities run in this process,
    /// with the writes each makes (D42). The store closes either way. True if
    /// that work had finished; if not, its writes open the file again. A
    /// paused job's timer isn't waited for, and opens the file when it fires.
    pub fn close_state_store_within(&self, wait: std::time::Duration) -> bool {
        let now = std::time::Instant::now();
        // A wait too long to add means waiting as long as it takes.
        let deadline = now
            .checked_add(wait)
            .unwrap_or_else(|| now + std::time::Duration::from_secs(100 * 365 * 86_400));
        let idle = self.pipeline_manager.wait_idle(deadline);
        self.state_store.close();
        // The files the requests uploaded go too, once nothing is left to
        // read them (D45).
        if idle {
            crate::uploads::discard_owner(&self.upload_owner);
        }
        idle
    }

    fn install_state_store(&mut self, store: Arc<dyn IStateStore>) {
        self.in_memory_store = None;
        self.state_store = store.clone();
        self.pipeline_manager.set_state_store(store.clone());
        self.visualizer_service.set_state_store(store);
    }

    /// Back to an in-memory store, after [`Engine::set_host_state_store`]:
    /// blueprints' `persistence:` stores apply again to those registered from
    /// now on.
    pub fn use_in_memory_state_store(&mut self) {
        let mem = InMemoryStateStore::new();
        mem.set_limit(self.options.max_stored_executions);
        self.install_state_store(mem.clone());
        self.in_memory_store = Some(mem);
        self.host_store = false;
    }

    pub fn set_async_dispatcher(&mut self, dispatcher: Arc<dyn IAsyncActivityDispatcher>) {
        self.async_dispatcher = dispatcher.clone();
        self.pipeline_manager.set_async_dispatcher(Some(dispatcher));
    }

    pub fn set_suspension_store(&self, store: Arc<dyn ISuspensionStore>) {
        self.pipeline_manager.set_suspension_store(store);
    }

    pub fn restore_suspensions(&self) -> Result<(), String> {
        self.pipeline_manager.restore_suspensions()
    }

    pub fn register_activity<H>(&self, name: &str, handler: H)
    where
        H: IntoActivityFunc,
    {
        self.activity_executor
            .register_activity(name, handler.into_activity_func());
    }

    pub fn register_activity_func(&self, name: &str, handler: ActivityFunc) {
        self.activity_executor.register_activity(name, handler);
    }

    /// Lets the host run activities it keeps in its own registry.
    pub fn set_activity_resolver(&self, resolver: Option<ActivityResolver>) {
        self.activity_executor.set_resolver(resolver);
    }

    // --- Blueprints ---

    pub fn register_blueprint(&mut self, bp: WorkflowBlueprint) -> Result<(), String> {
        self.configure_persistence_if_present(&bp);
        self.blueprint_repo.save_blueprint(bp)?;
        self.reset_middleware_chain();
        Ok(())
    }

    /// Registers a blueprint written as YAML (or JSON, which is YAML too).
    pub fn register_blueprint_yaml(&mut self, text: &str) -> Result<(), String> {
        let val = crate::yaml::parse_yaml(text)
            .map_err(|e| format!("failed to parse YAML blueprint: {}", e))?;
        self.register_blueprint(WorkflowBlueprint::from_value(&val)?)
    }

    pub fn load_blueprint_file(&mut self, file_path: &str) -> Result<(), String> {
        let content = fs::read_to_string(file_path)
            .map_err(|e| format!("failed to read blueprint file {}: {}", file_path, e))?;
        let val = crate::yaml::parse_yaml(&content)
            .map_err(|e| format!("failed to parse YAML blueprint {}: {}", file_path, e))?;
        let bp = WorkflowBlueprint::from_value(&val)?;
        self.register_blueprint(bp)
    }

    pub fn load_blueprints_from_directory(&mut self, dir_path: &str) -> Result<(), String> {
        self.blueprint_repo.load_from_directory(dir_path)?;
        let bps = self.blueprint_repo.list_blueprints().unwrap_or_default();
        for bp in bps {
            self.configure_persistence_if_present(&bp);
        }
        self.reset_middleware_chain();
        Ok(())
    }

    pub fn list_blueprints(&self) -> Vec<WorkflowBlueprint> {
        self.blueprint_repo.list_blueprints().unwrap_or_default()
    }

    pub fn set_global_exception_handler(
        &self,
        activity: &str,
        code: i32,
        message: &str,
        is_async: bool,
    ) {
        let cfg = GlobalExceptionHandlerConfig {
            activity: activity.to_string(),
            code,
            message: message.to_string(),
            is_async,
            r#async: is_async,
            include_stack_trace: false,
            headers: Default::default(),
        };
        for mut bp in self.list_blueprints() {
            bp.error_handling = Some(ErrorHandlingConfig {
                global_handler: Some(cfg.clone()),
            });
            bp.global_exception_handler = Some(cfg.clone());
            let _ = self.blueprint_repo.save_blueprint(bp);
        }
    }

    fn configure_persistence_if_present(&mut self, bp: &WorkflowBlueprint) {
        let Some(ref persistence) = bp.persistence else {
            return;
        };
        let store_type = persistence
            .get("store")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !self.host_store && !store_type.is_empty() && store_type != "inmemory" {
            let factory = StoreFactory::new();
            let st = factory.create(store_type, Some(persistence));
            self.install_state_store(st);
        }
        self.configure_temporal_if_present(bp);
    }

    fn configure_temporal_if_present(&mut self, bp: &WorkflowBlueprint) {
        let Some(ref persistence) = bp.persistence else {
            return;
        };
        if let Some(Value::Object(temp_map)) = persistence.get("temporal") {
            #[cfg(feature = "temporal")]
            {
                let host = temp_map.get("host").and_then(|v| v.as_str()).unwrap_or("");
                let ns = temp_map
                    .get("namespace")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let tq = temp_map
                    .get("task_queue")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if self.async_dispatcher.get_dispatcher_type() == "IN_MEMORY" {
                    let temp_disp = TemporalAsyncActivityDispatcher::new(host, ns, tq);
                    self.temporal_dispatcher = Some(temp_disp.clone());
                    self.set_async_dispatcher(temp_disp);
                }
            }
            #[cfg(not(feature = "temporal"))]
            {
                let _ = temp_map;
                eprintln!(
                    "⚠️ [ENGINE] blueprint '{}' sets persistence.temporal, but this build has no Temporal support \
                     (enable the `temporal` feature); async steps run in-process",
                    bp.workflow_name
                );
            }
        }
    }

    // --- Temporal worker ---

    /// Starts the Temporal worker when a blueprint configures Temporal (and the
    /// core is built with it). The worker takes the activities it runs from
    /// [`Self::worker_activities`], so start it after registering the blueprints.
    pub fn start_embedded_worker(&self) -> Result<(), String> {
        #[cfg(feature = "temporal")]
        if let Some(ref temp_disp) = self.temporal_dispatcher {
            return temp_disp.start_worker(self.worker_activities());
        }
        Ok(())
    }

    /// The activities a Temporal worker registers: those registered by name, and
    /// those the blueprints use that the host's resolver can run. A host that keeps
    /// its own registry (the .NET SDK) registers no names, and the worker registers
    /// only what `list_activities` gives, so without the blueprints' names it would
    /// take no activity tasks at all.
    #[cfg_attr(not(feature = "temporal"), allow(dead_code))]
    pub(crate) fn worker_activities(&self) -> Arc<dyn IActivityExecutor> {
        let mut names = std::collections::BTreeSet::new();
        for bp in self.blueprint_repo.list_blueprints().unwrap_or_default() {
            collect_activity_names(&bp.steps, &mut names);
            for ep in &bp.api {
                collect_activity_names(&ep.steps, &mut names);
            }
        }
        let executor = self.activity_executor.clone();
        names.retain(|n| executor.has_activity(n));
        names.extend(executor.list_activities());
        let listed = names.into_iter().collect();
        Arc::new(ListedActivities { executor, listed })
    }

    pub fn stop_embedded_worker(&self) {
        #[cfg(feature = "temporal")]
        if let Some(ref temp_disp) = self.temporal_dispatcher {
            temp_disp.stop_worker();
        }
    }

    // --- Running workflows ---

    pub fn execute_sync(
        &self,
        workflow_name: &str,
        payload: ValueMap,
    ) -> Result<ExecutionState, (Option<ExecutionState>, String)> {
        self.pipeline_manager.execute_sync(workflow_name, payload)
    }

    pub fn execute_endpoint_sync(
        &self,
        workflow_name: &str,
        endpoint: Option<&APIEndpointConfig>,
        route: &str,
        method: &str,
        payload: ValueMap,
    ) -> Result<ExecutionState, (Option<ExecutionState>, String)> {
        self.pipeline_manager
            .execute_endpoint_sync(workflow_name, endpoint, route, method, payload)
    }

    pub fn initiate_async(
        &self,
        workflow_name: &str,
        payload: ValueMap,
    ) -> Result<ExecutionState, String> {
        self.pipeline_manager.initiate_async(workflow_name, payload)
    }

    /// As [`initiate_async`](Self::initiate_async), recording the request's
    /// route and method on the job (the client host comes from the payload,
    /// as for a declared route).
    pub fn initiate_async_from(
        &self,
        workflow_name: &str,
        route: &str,
        method: &str,
        payload: ValueMap,
    ) -> Result<ExecutionState, String> {
        self.pipeline_manager
            .initiate_async_from(workflow_name, route, method, payload)
    }

    pub fn signal(
        &self,
        job_id: &str,
        name: &str,
        data: ValueMap,
        by: ValueMap,
    ) -> Result<ExecutionState, (Option<ExecutionState>, String)> {
        self.pipeline_manager.signal(job_id, name, data, by)
    }

    /// Stores a state the host built itself (a request a middleware rejected,
    /// for example), so it is listed and shown like any other job.
    pub fn save_state(&self, state: ExecutionState) -> Result<(), String> {
        self.state_store.save_state(state)
    }

    pub fn get_execution_state(&self, job_id: &str) -> Result<ExecutionState, String> {
        self.pipeline_manager.get_execution_state(job_id)
    }

    pub fn list_execution_states(
        &self,
        workflow_name: &str,
        limit: usize,
    ) -> Result<Vec<ExecutionState>, String> {
        self.pipeline_manager
            .list_execution_states(workflow_name, limit)
    }

    /// Live events for one job; call the returned function to unsubscribe.
    #[allow(clippy::type_complexity)]
    pub fn subscribe_events(
        &self,
        job_id: &str,
    ) -> Result<crate::domain::ports::EventSubscription, String> {
        self.state_store.subscribe_events(job_id)
    }

    /// The visualizer graph for a workflow, with a job's progress when
    /// `job_id` names one.
    pub fn compile_diagram(
        &self,
        workflow_name: &str,
        job_id: Option<&str>,
        route: Option<&str>,
        method: Option<&str>,
    ) -> Result<ValueMap, String> {
        self.visualizer_service
            .compile_x6_diagram(workflow_name, job_id, route, method)
    }

    // --- Requests ---

    /// Whose files this engine's requests uploaded, in the process's store
    /// (D45): a host that runs [`crate::domain::services::run_upload_route`]
    /// itself passes it, so they go when the engine closes.
    pub fn upload_owner(&self) -> &str {
        &self.upload_owner
    }

    /// The declared `api:` routes of every registered blueprint.
    pub fn declared_routes(&self) -> Vec<DeclaredRoute> {
        declared_routes(&self.list_blueprints())
    }

    /// Runs a declared route and returns the answer to send.
    pub fn call_route(&self, route: &DeclaredRoute, req: RouteRequest) -> RouteAnswer {
        let Ok(bp) = self.blueprint_repo.get_blueprint(&route.workflow_name) else {
            return RouteAnswer {
                status: 404,
                headers: Default::default(),
                body: Value::Object(crate::vmap! {
                    "error" => "WorkflowNotFound",
                    "detail" => format!("no blueprint named '{}'", route.workflow_name),
                }),
            };
        };
        run_declared_route(
            self.pipeline_manager.as_ref(),
            &bp,
            route,
            &self.options,
            req,
        )
    }

    /// Runs a declared route that takes files (`files:`, D43, D45) on a
    /// `multipart/form-data` body: `content_type` is the request's header,
    /// `body` all of it (a host refuses a `Content-Length` over
    /// [`crate::uploads::body_cap`] before reading it, and reads no more).
    /// The form's text fields go under `req.payload`'s values (the query's
    /// and the path's), and each file's descriptor over them; a text field
    /// `job_id` is a candidate after the host's (D32). An upload the route
    /// can't take is answered 415, 413 or 400 before a job starts, and keeps
    /// nothing. A route without files runs as [`Engine::call_route`].
    pub fn call_route_upload(
        &self,
        route: &DeclaredRoute,
        req: RouteRequest,
        content_type: &str,
        body: &[u8],
    ) -> RouteAnswer {
        let Ok(bp) = self.blueprint_repo.get_blueprint(&route.workflow_name) else {
            return self.call_route(route, req);
        };
        crate::domain::services::run_upload_route(
            self.pipeline_manager.as_ref(),
            &bp,
            route,
            &self.options,
            req,
            &self.upload_owner,
            content_type,
            body,
        )
    }

    fn workflow_answer(&self, workflow: &str) -> Result<Arc<WorkflowBlueprint>, RouteAnswer> {
        self.blueprint_repo
            .get_blueprint(workflow)
            .map_err(|_| RouteAnswer {
                status: 404,
                headers: Default::default(),
                body: Value::Object(crate::vmap! {
                    "error" => "WorkflowNotFound",
                    "detail" => format!("no blueprint named '{}'", workflow),
                }),
            })
    }

    /// `POST <prefix>/execute`: runs the workflow and returns the answer to
    /// send. The host checks the API key first.
    pub fn call_execute(&self, workflow: &str, req: RouteRequest) -> RouteAnswer {
        match self.workflow_answer(workflow) {
            Ok(bp) => run_execute(self.pipeline_manager.as_ref(), &bp, &self.options, req),
            Err(a) => a,
        }
    }

    /// `GET <prefix>/result/<job_id>` (D24).
    pub fn call_result(&self, workflow: &str, job_id: &str, caller: &Caller) -> RouteAnswer {
        match self.workflow_answer(workflow) {
            Ok(bp) => result_answer(
                self.pipeline_manager.as_ref(),
                &bp,
                &self.options,
                job_id,
                caller,
            ),
            Err(a) => a,
        }
    }

    /// `POST <prefix>/signal/<job_id>` (D24): a person's signal.
    pub fn call_signal(
        &self,
        workflow: &str,
        job_id: &str,
        name: &str,
        data: ValueMap,
        caller: &Caller,
    ) -> RouteAnswer {
        match self.workflow_answer(workflow) {
            Ok(bp) => signal_answer(
                self.pipeline_manager.as_ref(),
                &bp,
                &self.options,
                job_id,
                name,
                data,
                caller,
            ),
            Err(a) => a,
        }
    }

    /// `POST <prefix>/webhook/<name>[/<job_id>]` (D24): a webhook's
    /// signal, with the request's headers and raw body. No API key: the
    /// wait's `verify` checks it.
    pub fn call_webhook(
        &self,
        workflow: &str,
        name: &str,
        job_id: Option<&str>,
        headers: &BTreeMap<String, String>,
        raw_body: &[u8],
    ) -> RouteAnswer {
        match self.workflow_answer(workflow) {
            Ok(bp) => webhook_answer(
                self.pipeline_manager.as_ref(),
                &bp,
                name,
                job_id,
                headers,
                raw_body,
            ),
            Err(a) => a,
        }
    }

    /// Access to the tooling routes, given whether the host has a tooling
    /// authorizer and whether the client address is loopback.
    pub fn tooling_decision(
        &self,
        has_authorizer: bool,
        client_is_loopback: bool,
    ) -> ToolingDecision {
        decide_tooling_access(
            &self.options.tooling,
            has_authorizer,
            !self.api_key.is_empty(),
            client_is_loopback,
        )
    }

    /// Whether a request may use the engine's protected routes: the
    /// `X-API-Key` header, or the `api_key` query parameter when the options
    /// allow it, must match the engine's key. Always true without a key.
    pub fn api_key_allows(&self, header: &str, query: &str) -> bool {
        if self.api_key.is_empty() {
            return true;
        }
        let presented = if header.is_empty() && self.options.allow_api_key_in_query {
            query
        } else {
            header
        };
        constant_time_eq(presented.as_bytes(), self.api_key.as_bytes())
    }

    /// Counts the middleware `name`, which the host runs from code, as auth
    /// (D30): under `auth: any` it takes part in the engine's check that
    /// someone authenticated. It records its caller by setting `auth` (and
    /// `client_id` or `user_id`) in the request context, and lets a request
    /// without its credential on. `credential` is what a caller sends it,
    /// for the refusal ("a session cookie"); empty for "credentials for
    /// <name>".
    pub fn register_auth_middleware(&self, name: &str, credential: &str) {
        self.auth_middleware
            .lock()
            .unwrap()
            .insert(name.trim().to_string(), credential.to_string());
        self.reset_middleware_chain();
    }

    /// The middleware registered in code as auth (D30): name to what a caller
    /// sends it.
    pub fn auth_middleware(&self) -> BTreeMap<String, String> {
        self.auth_middleware.lock().unwrap().clone()
    }

    /// The middleware the registered blueprints declare, in order (D46): every
    /// declaration is a link of its own, so two blueprints that declare the same
    /// middleware with different settings both apply, each to its own paths; a
    /// declaration repeated exactly (name, settings, paths and the blueprint's
    /// `auth`) is one link.
    /// Under `auth: any` (D30), the engine's check that someone authenticated
    /// follows the last auth middleware, as a built-in named
    /// [`AUTH_CHECK_NAME`](crate::domain::services::AUTH_CHECK_NAME).
    pub fn middleware_chain(&self) -> Arc<Vec<ChainLink>> {
        let mut guard = self.middleware_chain.lock().unwrap();
        if let Some(chain) = guard.as_ref() {
            return chain.clone();
        }
        let executor: Arc<dyn IActivityExecutor> = self.activity_executor.clone();
        let mut links: Vec<ChainLink> = Vec::new();
        for bp in self.list_blueprints() {
            for (index, cfg) in bp.middlewares.iter().enumerate() {
                let mut cfg = cfg.clone();
                // A blueprint built in code sets `auth` on itself only.
                cfg.auth_mode = bp.auth.clone();
                if links.iter().any(|l| same_declaration(&l.config, &cfg)) {
                    continue;
                }
                links.push(ChainLink {
                    middleware: build_middleware(
                        &cfg,
                        Some(executor.clone()),
                        Some(self.async_dispatcher.clone()),
                    ),
                    config: cfg,
                    source: Some((bp.workflow_name.clone(), index)),
                });
            }
        }
        let configs: Vec<MiddlewareConfig> = links.iter().map(|l| l.config.clone()).collect();
        let code_auth = self.auth_middleware.lock().unwrap().clone();
        if let Some((after, check)) = build_auth_check(
            &configs,
            &code_auth,
            Some(executor.clone()),
            Some(self.async_dispatcher.clone()),
        ) {
            links.insert(
                after + 1,
                ChainLink {
                    config: MiddlewareConfig {
                        name: crate::domain::services::AUTH_CHECK_NAME.to_string(),
                        r#type: "pre-request".to_string(),
                        ..Default::default()
                    },
                    middleware: Some(check),
                    source: None,
                },
            );
        }
        // A refusal is a job (D48): each of the core's middlewares records
        // the requests it refuses. A host's own middleware is the host's.
        let mut declared_by = String::new();
        for link in links.iter_mut() {
            if let Some((workflow, _)) = &link.source {
                declared_by = workflow.clone();
            }
            if let Some(mw) = link.middleware.take() {
                link.middleware = Some(Arc::new(RecordsRefusals::new(
                    mw,
                    &link.config.name,
                    &declared_by,
                    self.blueprint_repo.clone(),
                    self.pipeline_manager.clone(),
                )));
            }
        }
        let chain = Arc::new(links);
        *guard = Some(chain.clone());
        chain
    }

    /// The engine's check that someone authenticated (D30) for one
    /// blueprint, for a host that builds a middleware stack per blueprint,
    /// and the index of the `middlewares:` entry it goes after. `None` when
    /// the blueprint needs none (no auth middleware, or `auth: all`).
    pub fn auth_check(&self, workflow: &str) -> Option<(usize, Arc<dyn Middleware>)> {
        let bp = self.blueprint_repo.get_blueprint(workflow).ok()?;
        let configs: Vec<MiddlewareConfig> = bp
            .middlewares
            .iter()
            .map(|cfg| {
                let mut cfg = cfg.clone();
                cfg.auth_mode = bp.auth.clone();
                cfg
            })
            .collect();
        let code_auth = self.auth_middleware.lock().unwrap().clone();
        let executor: Arc<dyn IActivityExecutor> = self.activity_executor.clone();
        build_auth_check(
            &configs,
            &code_auth,
            Some(executor),
            Some(self.async_dispatcher.clone()),
        )
    }

    fn reset_middleware_chain(&self) {
        *self.middleware_chain.lock().unwrap() = None;
    }
}

/// Whether two `middlewares:` entries are the same declaration (D46): the same
/// name, settings and paths, under the same `auth`.
fn same_declaration(a: &MiddlewareConfig, b: &MiddlewareConfig) -> bool {
    a.name == b.name && a.auth_mode == b.auth_mode && a.to_value() == b.to_value()
}

/// Every activity `steps` names, branches included: steps' own and their compensations.
#[cfg_attr(not(feature = "temporal"), allow(dead_code))]
fn collect_activity_names(
    steps: &[crate::domain::models::WorkflowStep],
    names: &mut std::collections::BTreeSet<String>,
) {
    for step in steps {
        for name in [&step.activity, &step.compensation] {
            if !name.is_empty() {
                names.insert(name.clone());
            }
        }
        for branch in [&step.then, &step.r#else, &step.then_steps, &step.else_steps] {
            collect_activity_names(branch, names);
        }
    }
}

/// An executor whose `list_activities` is a list given up front.
#[cfg_attr(not(feature = "temporal"), allow(dead_code))]
struct ListedActivities {
    executor: Arc<CallableActivityExecutor>,
    listed: Vec<String>,
}

impl IActivityExecutor for ListedActivities {
    fn execute_activity(&self, name: &str, input: &ValueMap) -> Result<ValueMap, String> {
        self.executor.execute_activity(name, input)
    }

    fn register_activity(&self, name: &str, handler: ActivityFunc) {
        self.executor.register_activity(name, handler)
    }

    fn has_activity(&self, name: &str) -> bool {
        self.executor.has_activity(name)
    }

    fn list_activities(&self) -> Vec<String> {
        self.listed.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::models::{ExecutionStatus, ToolingAccess};
    use crate::domain::services::pipeline_manager::UPLOADS;
    use crate::domain::services::{job_list_item, request_origin, RequestMeta, JOB_ORIGIN};
    use crate::vmap;
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    const BLUEPRINT: &str = r#"
workflow_name: greet
version: "1.0.0"
middlewares:
  - name: ApiKeyAuthMiddleware
    config:
      api_keys: [k1]
  - name: SomethingCustom
  - name: ApiKeyAuthMiddleware
steps:
  - id: hello
    activity: Hello
    is_output: true
"#;

    #[test]
    fn runs_a_workflow_from_yaml_text() {
        let mut engine = Engine::new("");
        engine.register_blueprint_yaml(BLUEPRINT).unwrap();
        engine.register_activity_func(
            "Hello",
            Arc::new(|input: &ValueMap| {
                let name = input.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                let mut out = ValueMap::new();
                out.insert("greeting".into(), Value::String(format!("hi {}", name)));
                Ok(out)
            }),
        );
        let mut input = ValueMap::new();
        input.insert("name".into(), Value::String("Ada".into()));
        let state = engine.execute_sync("greet", input).unwrap();
        assert_eq!(state.status, ExecutionStatus::Completed);
        let stored = engine.get_execution_state(&state.job_id).unwrap();
        assert_eq!(
            stored.data.get("greeting").and_then(|v| v.as_str()),
            Some("hi Ada")
        );
        let graph = engine
            .compile_diagram("greet", Some(&state.job_id), None, None)
            .unwrap();
        assert!(graph.contains_key("nodes"));
    }

    #[test]
    fn raw_route_answers_leave_injections_out_of_the_traces() {
        // D27: `?raw=1` on a declared route answers with the step traces;
        // their inputs mustn't carry what middleware set or the token's
        // claims, as the job data doesn't.
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(
                r#"
workflow_name: whoami
version: "1.0.0"
api:
  - route: /api/whoami
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
"#,
            )
            .unwrap();
        engine.register_activity_func(
            "Who",
            Arc::new(|input: &ValueMap| {
                let mut out = ValueMap::new();
                out.insert(
                    "saw_user".into(),
                    input
                        .get("_injected_user_id")
                        .cloned()
                        .unwrap_or(Value::Null),
                );
                out.insert(
                    "sent_user".into(),
                    input.get("user_id").cloned().unwrap_or(Value::Null),
                );
                out.insert(
                    "saw_claims".into(),
                    Value::Bool(input.contains_key("_auth_claims")),
                );
                Ok(out)
            }),
        );
        let route = engine
            .declared_routes()
            .into_iter()
            .find(|r| r.route == "/api/whoami")
            .unwrap();
        let ask = |raw: bool| {
            let mut payload = ValueMap::new();
            payload.insert("user_id".into(), Value::String("mallory".into()));
            payload.insert("_injected_role".into(), Value::String("admin".into()));
            payload.insert("_auth_claims".into(), Value::String("forged".into()));
            let mut inj = ValueMap::new();
            inj.insert("user_id".into(), Value::String("alice".into()));
            let mut claims = ValueMap::new();
            claims.insert("email".into(), Value::String("alice@example.com".into()));
            engine.call_route(
                &route,
                RouteRequest {
                    payload,
                    job_id_candidates: vec![],
                    client_ip: "127.0.0.1".into(),
                    injections: Some(Value::Object(inj)),
                    auth_claims: Some(Value::Object(claims)),
                    raw,
                    ..Default::default()
                },
            )
        };

        let plain = ask(false);
        assert_eq!(plain.status, 200);
        let out = plain.body.as_object().unwrap();
        assert_eq!(out.get("saw_user").and_then(|v| v.as_str()), Some("alice"));
        // D33: the body's `user_id` stays the body's.
        assert_eq!(
            out.get("sent_user").and_then(|v| v.as_str()),
            Some("mallory")
        );
        assert_eq!(out.get("saw_claims"), Some(&Value::Bool(true)));

        let raw = ask(true);
        assert_eq!(raw.status, 200);
        let body = raw.body.to_json_string();
        let traces = raw
            .body
            .as_object()
            .unwrap()
            .get("traces")
            .and_then(|v| v.as_array())
            .unwrap();
        assert_eq!(traces.len(), 1);
        let input = traces[0]
            .as_object()
            .unwrap()
            .get("input_payload")
            .and_then(|v| v.as_object())
            .unwrap();
        // What the client sent, never an injection (D33).
        assert_eq!(
            input.get("user_id").and_then(|v| v.as_str()),
            Some("mallory")
        );
        for leak in ["_injected_", "_auth_claims", "alice@example.com", "forged"] {
            assert!(
                !body.contains(leak),
                "the raw answer carries {leak}: {body}"
            );
        }
    }

    /// A checkout: hold stock and capture payment (each undone by a
    /// compensation), then ship, which fails. `extra` goes before `ship`.
    fn checkout(extra: &str, mode: &str) -> (Engine, Arc<Mutex<Vec<String>>>) {
        let ran: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(&format!(
                r#"
workflow_name: checkout
version: "1.0.0"
compensation_mode: {mode}
steps:
  - id: hold
    activity: Hold
    compensation: Release
  - id: pay
    activity: Pay
    compensation: Refund
{extra}  - id: ship
    activity: Ship
"#
            ))
            .unwrap();
        let ok = |out: &'static [(&'static str, &'static str)]| {
            move |_: &ValueMap| -> Result<ValueMap, String> {
                Ok(out
                    .iter()
                    .map(|(k, v)| (k.to_string(), Value::String(v.to_string())))
                    .collect())
            }
        };
        engine.register_activity_func("Hold", Arc::new(ok(&[("stock", "HELD")])));
        engine.register_activity_func("Pay", Arc::new(ok(&[("payment", "CAPTURED")])));
        engine.register_activity_func("Pivot", Arc::new(ok(&[])));
        engine.register_activity_func(
            "Ship",
            Arc::new(|_: &ValueMap| -> Result<ValueMap, String> { Err("carrier down".into()) }),
        );
        let log = Arc::clone(&ran);
        engine.register_activity_func(
            "Release",
            Arc::new(move |_: &ValueMap| -> Result<ValueMap, String> {
                log.lock().unwrap().push("Release".into());
                Ok(vmap! { "stock" => "RELEASED" })
            }),
        );
        let log = Arc::clone(&ran);
        engine.register_activity_func(
            "Refund",
            Arc::new(move |_: &ValueMap| -> Result<ValueMap, String> {
                log.lock().unwrap().push("Refund".into());
                Err("bank unavailable".into())
            }),
        );
        (engine, ran)
    }

    fn comp_traces(st: &ExecutionState) -> Vec<(String, String, String)> {
        st.traces
            .iter()
            .filter(|t| t.step_id.ends_with(".compensation"))
            .map(|t| (t.step_id.clone(), t.activity_name.clone(), t.status.clone()))
            .collect()
    }

    #[test]
    fn compensations_leave_a_trace_each() {
        let (engine, ran) = checkout("", "sync");
        let (st, _) = engine
            .execute_sync("checkout", ValueMap::new())
            .unwrap_err();
        let st = st.unwrap();
        assert_eq!(st.status, ExecutionStatus::RolledBack);
        assert_eq!(*ran.lock().unwrap(), ["Refund", "Release"]);
        // Newest first, as they ran: the refund failed, the release worked.
        assert_eq!(
            comp_traces(&st),
            [
                ("pay.compensation".into(), "Refund".into(), "FAILED".into()),
                (
                    "hold.compensation".into(),
                    "Release".into(),
                    "COMPENSATED".into()
                ),
            ]
        );
        let refund = st
            .traces
            .iter()
            .find(|t| t.step_id == "pay.compensation")
            .unwrap();
        assert!(
            refund.error_message.contains("bank unavailable"),
            "{}",
            refund.error_message
        );
        let release = st
            .traces
            .iter()
            .find(|t| t.step_id == "hold.compensation")
            .unwrap();
        assert_eq!(
            release.output_payload.get("stock").and_then(|v| v.as_str()),
            Some("RELEASED")
        );
        assert_eq!(
            st.data.get("stock").and_then(|v| v.as_str()),
            Some("RELEASED")
        );

        // The stored job has them, and the diagram says what became of each.
        let stored = engine.get_execution_state(&st.job_id).unwrap();
        assert_eq!(comp_traces(&stored).len(), 2);
        let graph = engine
            .compile_diagram("checkout", Some(&st.job_id), None, None)
            .unwrap();
        let node = |id: &str| {
            graph
                .get("nodes")
                .and_then(|v| v.as_array())
                .unwrap()
                .iter()
                .find(|n| n.get("id").and_then(|v| v.as_str()) == Some(id))
                .and_then(|n| n.get("data"))
                .and_then(|d| d.as_object())
                .cloned()
                .unwrap()
        };
        let comp = |id: &str| {
            node(id)
                .get("compensation_status")
                .and_then(|v| v.as_str())
                .map(String::from)
        };
        assert_eq!(comp("node__hold").as_deref(), Some("COMPENSATED"));
        assert_eq!(comp("node__pay").as_deref(), Some("FAILED"));
        assert!(node("node__pay")
            .get("compensation_error")
            .and_then(|v| v.as_str())
            .unwrap()
            .contains("bank unavailable"));
    }

    #[test]
    fn a_pivot_leaves_no_compensation_trace() {
        let (engine, ran) = checkout(
            "  - id: pivot\n    activity: Pivot\n    pivot: true\n",
            "sync",
        );
        let (st, _) = engine
            .execute_sync("checkout", ValueMap::new())
            .unwrap_err();
        let st = st.unwrap();
        assert!(ran.lock().unwrap().is_empty());
        assert!(comp_traces(&st).is_empty(), "{:?}", comp_traces(&st));
        let graph = engine
            .compile_diagram("checkout", Some(&st.job_id), None, None)
            .unwrap();
        let nodes = graph.get("nodes").and_then(|v| v.as_array()).unwrap();
        assert!(nodes.iter().all(|n| n
            .get("data")
            .and_then(|d| d.get("compensation_status"))
            .is_none()));
    }

    #[test]
    fn async_compensations_are_traced_as_dispatched() {
        let (engine, _) = checkout("", "async");
        let (st, _) = engine
            .execute_sync("checkout", ValueMap::new())
            .unwrap_err();
        let st = st.unwrap();
        assert_eq!(
            comp_traces(&st),
            [
                (
                    "pay.compensation".into(),
                    "Refund".into(),
                    "DISPATCHED".into()
                ),
                (
                    "hold.compensation".into(),
                    "Release".into(),
                    "DISPATCHED".into()
                ),
            ]
        );
        // The returned state can't have their output: they run afterwards.
        assert_eq!(st.data.get("stock").and_then(|v| v.as_str()), Some("HELD"));
    }

    /// Waits for a job's background compensations to finish, and returns
    /// the stored job.
    fn stored_once_compensated(engine: &Engine, job_id: &str) -> ExecutionState {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let stored = engine.get_execution_state(job_id).unwrap();
            if comp_traces(&stored)
                .iter()
                .all(|(_, _, s)| s != "DISPATCHED")
            {
                return stored;
            }
            assert!(Instant::now() < deadline, "{:?}", comp_traces(&stored));
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn async_compensations_are_recorded_in_the_stored_job_when_they_finish() {
        // With the in-memory dispatcher (the default) and with none, the
        // compensations' outcomes reach the stored job (D4).
        for with_dispatcher in [true, false] {
            let (engine, _) = checkout("", "async");
            if !with_dispatcher {
                engine.pipeline_manager.set_async_dispatcher(None);
            }
            let (st, _) = engine
                .execute_sync("checkout", ValueMap::new())
                .unwrap_err();
            let st = st.unwrap();

            let stored = stored_once_compensated(&engine, &st.job_id);
            assert_eq!(stored.status, ExecutionStatus::RolledBack);
            assert_eq!(
                comp_traces(&stored),
                [
                    ("pay.compensation".into(), "Refund".into(), "FAILED".into()),
                    (
                        "hold.compensation".into(),
                        "Release".into(),
                        "COMPENSATED".into()
                    ),
                ],
                "with_dispatcher: {with_dispatcher}"
            );
            let trace = |id: &str| {
                stored
                    .traces
                    .iter()
                    .find(|t| t.step_id == id)
                    .cloned()
                    .unwrap()
            };
            let refund = trace("pay.compensation");
            assert_eq!(
                refund.error_message,
                "compensation 'Refund' failed for step 'pay': bank unavailable"
            );
            let release = trace("hold.compensation");
            assert_eq!(
                release.output_payload.get("stock").and_then(|v| v.as_str()),
                Some("RELEASED")
            );
            assert_eq!(release.attempts, 1);
            assert!(release.finished_at >= release.started_at);
            assert_eq!(
                stored.data.get("stock").and_then(|v| v.as_str()),
                Some("RELEASED"),
                "with_dispatcher: {with_dispatcher}"
            );

            // The diagram says what became of each.
            let graph = engine
                .compile_diagram("checkout", Some(&st.job_id), None, None)
                .unwrap();
            let data = |id: &str, key: &str| {
                graph
                    .get("nodes")
                    .and_then(|v| v.as_array())
                    .unwrap()
                    .iter()
                    .find(|n| n.get("id").and_then(|v| v.as_str()) == Some(id))
                    .and_then(|n| n.get("data"))
                    .and_then(|d| d.get(key))
                    .cloned()
            };
            let status = |id: &str| data(id, "compensation_status");
            assert_eq!(status("node__hold"), Some(Value::from("COMPENSATED")));
            assert_eq!(status("node__pay"), Some(Value::from("FAILED")));
            // So the inspector says it ran in the background.
            assert_eq!(
                data("node__hold", "compensation_async"),
                Some(Value::Bool(true))
            );
        }
    }

    /// The tutorial's 16 and 17: a field a step masks is masked in every
    /// step's live events and traces, not only its own, and the step's own
    /// `mask_value` stays on its trace (the stored job re-masked it with the
    /// blueprint's).
    #[test]
    fn a_step_s_masked_field_is_masked_everywhere_with_its_own_mask_value_on_its_trace() {
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(
                r#"
workflow_name: cards
version: "1.0.0"
masking:
  fields: [cvv]
  mask_value: "[hidden]"
steps:
  - id: tokenize
    activity: Tokenize
    masking:
      fields: [card_number]
      mask_value: "[tok]"
  - id: save
    activity: Save
"#,
            )
            .unwrap();
        engine.register_activity_func(
            "Tokenize",
            Arc::new(|_: &ValueMap| Ok(vmap! { "token" => "tok_1" })),
        );
        engine.register_activity_func(
            "Save",
            Arc::new(|_: &ValueMap| Ok(vmap! { "saved" => true })),
        );
        let (rx, unsubscribe) = engine.subscribe_events("job-cards").unwrap();
        let input =
            vmap! { "job_id" => "job-cards", "card_number" => "4242424242424242", "cvv" => "123" };
        let st = engine.execute_sync("cards", input).unwrap();
        let events: Vec<String> = rx.try_iter().map(|e| e.data.to_string()).collect();
        unsubscribe();
        assert!(!events.is_empty());
        for e in &events {
            assert!(
                !e.contains("4242424242424242"),
                "a live event shows the card: {}",
                e
            );
            assert!(!e.contains("\"123\""), "a live event shows the cvv: {}", e);
        }
        let stored = engine.get_execution_state(&st.job_id).unwrap();
        let trace = |id: &str| {
            stored
                .traces
                .iter()
                .find(|t| t.step_id == id)
                .unwrap()
                .clone()
        };
        let card = |t: &crate::domain::models::StepExecutionTrace| {
            t.input_payload
                .get("card_number")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        };
        assert_eq!(card(&trace("tokenize")).as_deref(), Some("[tok]"));
        assert_eq!(card(&trace("save")).as_deref(), Some("[hidden]"));
    }

    #[test]
    fn a_background_compensation_s_output_is_masked_in_the_stored_job() {
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(
                r#"
workflow_name: masked
version: "1.0.0"
compensation_mode: async
masking:
  fields: [card_token]
steps:
  - id: pay
    activity: Pay
    compensation: Refund
  - id: ship
    activity: Ship
"#,
            )
            .unwrap();
        engine.register_activity_func("Pay", Arc::new(|_: &ValueMap| Ok(ValueMap::new())));
        engine.register_activity_func(
            "Refund",
            Arc::new(|_: &ValueMap| Ok(vmap! { "card_token" => "tok_123", "refunded" => true })),
        );
        engine.register_activity_func("Ship", Arc::new(|_: &ValueMap| Err("no courier".into())));
        let (st, _) = engine.execute_sync("masked", ValueMap::new()).unwrap_err();
        let stored = stored_once_compensated(&engine, &st.unwrap().job_id);
        assert_eq!(stored.data.get("refunded"), Some(&Value::Bool(true)));
        let token = stored.data.get("card_token").and_then(|v| v.as_str());
        assert_ne!(token, Some("tok_123"));
        let refund = stored
            .traces
            .iter()
            .find(|t| t.step_id == "pay.compensation")
            .unwrap();
        assert_eq!(
            refund
                .output_payload
                .get("card_token")
                .and_then(|v| v.as_str()),
            token
        );
    }

    #[test]
    fn middleware_chain_is_built_once_per_declaration_and_kept() {
        let mut engine = Engine::new("");
        engine.register_blueprint_yaml(BLUEPRINT).unwrap();
        let chain = engine.middleware_chain();
        let names: Vec<_> = chain.iter().map(|l| l.config.name.as_str()).collect();
        // The second ApiKeyAuthMiddleware is declared differently (D46).
        assert_eq!(
            names,
            [
                "ApiKeyAuthMiddleware",
                "SomethingCustom",
                "ApiKeyAuthMiddleware"
            ]
        );
        assert!(chain[0].middleware.is_some());
        assert!(chain[1].middleware.is_none());
        assert!(Arc::ptr_eq(&chain, &engine.middleware_chain()));

        let (headers, query, ctx) = (BTreeMap::new(), BTreeMap::new(), ValueMap::new());
        let req = RequestMeta {
            method: "GET",
            path: "/api/greet",
            headers: &headers,
            query: &query,
            client_ip: "127.0.0.1",
            body: b"",
            context: &ctx,
        };
        let decision = chain[0].middleware.as_ref().unwrap().before(&req);
        assert_eq!(decision.respond.map(|r| r.status), Some(401));
    }

    #[test]
    fn a_refusal_is_a_job_of_its_own() {
        // D48: the request a middleware refuses is recorded as a failed job,
        // listed with the others; its ID is in the answer and the context.
        let shop = "workflow_name: shop\nversion: \"1.0.0\"\nmiddlewares:\n  - name: ApiKeyAuthMiddleware\n    includes: [/api/orders*]\n    config:\n      api_keys: [k1]\napi:\n  - route: /api/orders/{id}\n    method: GET\n    steps:\n      - id: a\n        activity: A\n";
        let reports = "workflow_name: reports\nversion: \"1.0.0\"\napi:\n  - route: /api/reports\n    method: GET\n    steps:\n      - id: a\n        activity: A\n";
        let mut engine = Engine::new("");
        // The reports blueprint loads first: the job is the route's workflow's.
        engine.register_blueprint_yaml(reports).unwrap();
        engine.register_blueprint_yaml(shop).unwrap();
        let chain = engine.middleware_chain();
        let guard = chain[0].middleware.as_ref().unwrap();
        let (query, ctx) = (BTreeMap::new(), ValueMap::new());
        let ask = |key: &str| {
            let mut headers = BTreeMap::new();
            headers.insert("X-API-Key".to_string(), key.to_string());
            guard.before(&RequestMeta {
                method: "GET",
                path: "/api/orders/o-1",
                headers: &headers,
                query: &query,
                client_ip: "203.0.113.5",
                body: b"",
                context: &ctx,
            })
        };

        // Let through: no job.
        assert!(ask("k1").is_next());
        assert!(engine.list_execution_states("", 100).unwrap().is_empty());

        let refused = ask("wrong");
        assert_eq!(refused.respond.as_ref().map(|r| r.status), Some(401));
        let job_id = refused.headers.get("X-Job-ID").cloned().unwrap();
        assert!(job_id.starts_with("job-mw-"), "{job_id}");
        assert_eq!(
            refused.context.get("job_id").and_then(|v| v.as_str()),
            Some(job_id.as_str())
        );
        let job = engine.get_execution_state(&job_id).unwrap();
        assert_eq!(job.status, ExecutionStatus::Failed);
        assert_eq!(job.workflow_name, "shop");
        assert_eq!(
            (job.route.as_str(), job.method.as_str()),
            ("/api/orders/o-1", "GET")
        );
        assert_eq!(job.error_code, Some(401));
        assert_eq!(job.status_code, Some(401));
        assert_eq!(job.error_type.as_deref(), Some("InvalidApiKeyException"));
        assert_eq!(job.client_host, "203.0.113.5");
        assert_eq!(job.traces.len(), 1);
        assert_eq!(job.traces[0].step_id, "ingress_guards");
        assert_eq!(job.traces[0].activity_name, "ApiKeyAuthMiddleware");
        assert_eq!(engine.list_execution_states("shop", 100).unwrap().len(), 1);

        // Each refusal is a job of its own.
        let again = ask("");
        assert_ne!(again.headers.get("X-Job-ID"), Some(&job_id));
        assert_eq!(engine.list_execution_states("shop", 100).unwrap().len(), 2);
    }

    #[test]
    fn each_blueprints_declaration_is_a_link_and_an_exact_repeat_is_one() {
        // D46: two blueprints guarding their own paths with the same middleware
        // both apply; the same entry declared twice runs once.
        let shop = "workflow_name: shop\nmiddlewares:\n  - name: ApiKeyAuthMiddleware\n    includes: [/api/orders*]\n    config:\n      api_keys: [k1]\n  - CorrelationIdMiddleware\nsteps:\n  - id: a\n    activity: A\n";
        let reports = "workflow_name: reports\nmiddlewares:\n  - name: ApiKeyAuthMiddleware\n    includes: [/api/reports*]\n    config:\n      api_keys: [k2]\n  - CorrelationIdMiddleware\nsteps:\n  - id: a\n    activity: A\n";
        let mut engine = Engine::new("");
        engine.register_blueprint_yaml(shop).unwrap();
        engine.register_blueprint_yaml(reports).unwrap();
        let chain = engine.middleware_chain();
        let links: Vec<_> = chain
            .iter()
            .map(|l| (l.config.name.as_str(), l.config.includes.join(",")))
            .collect();
        assert_eq!(links.len(), 3, "{links:?}");
        assert_eq!(
            links
                .iter()
                .filter(|(n, _)| *n == "CorrelationIdMiddleware")
                .count(),
            1
        );
        let keys: Vec<_> = links
            .iter()
            .filter(|(n, _)| *n == "ApiKeyAuthMiddleware")
            .map(|(_, inc)| inc.as_str())
            .collect();
        assert!(keys.contains(&"/api/orders*") && keys.contains(&"/api/reports*"));

        // Each guards its own paths: k1 opens the orders, not the reports.
        let ctx = ValueMap::new();
        let query = BTreeMap::new();
        let ask = |path: &str, key: &str| -> Vec<Option<u16>> {
            let mut headers = BTreeMap::new();
            headers.insert("X-API-Key".to_string(), key.to_string());
            let req = RequestMeta {
                method: "GET",
                path,
                headers: &headers,
                query: &query,
                client_ip: "127.0.0.1",
                body: b"",
                context: &ctx,
            };
            chain
                .iter()
                .filter_map(|l| l.middleware.as_ref())
                .map(|m| m.before(&req).respond.map(|r| r.status))
                .collect()
        };
        assert!(ask("/api/orders", "k1").iter().all(|s| s.is_none()));
        assert!(ask("/api/reports", "k1").contains(&Some(401)));
        assert!(ask("/api/reports", "k2").iter().all(|s| s.is_none()));
    }

    #[test]
    fn api_key_and_tooling_follow_the_options() {
        let mut engine = Engine::new("secret");
        assert!(engine.api_key_allows("secret", ""));
        assert!(!engine.api_key_allows("", "secret"));
        engine.set_options(EngineOptions {
            allow_api_key_in_query: true,
            ..Default::default()
        });
        assert!(engine.api_key_allows("", "secret"));
        assert!(!engine.api_key_allows("wrong", "secret"));
        assert_eq!(
            engine.tooling_decision(false, false),
            ToolingDecision::RequireApiKey
        );
        assert!(Engine::new("").api_key_allows("", ""));
        let mut open = Engine::new("");
        open.set_options(EngineOptions {
            tooling: ToolingAccess::Disabled,
            ..Default::default()
        });
        assert_eq!(open.tooling_decision(true, true), ToolingDecision::NotFound);
    }

    #[cfg(feature = "sqlite")]
    #[test]
    fn a_host_store_stays_when_a_blueprint_names_one() {
        fn same(a: &Arc<dyn IStateStore>, b: &Arc<dyn IStateStore>) -> bool {
            std::ptr::eq(Arc::as_ptr(a) as *const (), Arc::as_ptr(b) as *const ())
        }
        let path = std::env::temp_dir().join(format!(
            "octopus-host-store-{}.sqlite",
            unix_nanos_for_test()
        ));
        let blueprint = format!(
            "workflow_name: kept\nversion: \"1.0.0\"\npersistence:\n  store: sqlite\n  sqlite_path: \"{}\"\nsteps:\n  - id: a\n    activity: A\n",
            path.display()
        );

        let mut engine = Engine::new("");
        let host: Arc<dyn IStateStore> = InMemoryStateStore::new();
        engine.set_host_state_store(host.clone());
        engine.register_blueprint_yaml(&blueprint).unwrap();
        assert!(same(&engine.state_store, &host));

        // Back on the core's own store, a blueprint's persistence: applies again.
        engine.use_in_memory_state_store();
        engine.register_blueprint_yaml(&blueprint).unwrap();
        assert!(!same(&engine.state_store, &host));
        assert!(engine.in_memory_store.is_none());
        let _ = std::fs::remove_file(&path);
    }

    /// The tutorial's 20: a store set in code stays when a blueprint
    /// registered later names one.
    #[cfg(feature = "sqlite")]
    #[test]
    fn a_store_set_in_code_stays_when_a_blueprint_names_one() {
        fn same(a: &Arc<dyn IStateStore>, b: &Arc<dyn IStateStore>) -> bool {
            std::ptr::eq(Arc::as_ptr(a) as *const (), Arc::as_ptr(b) as *const ())
        }
        let path = std::env::temp_dir().join(format!(
            "octopus-code-store-{}.sqlite",
            unix_nanos_for_test()
        ));
        let blueprint = format!(
            "workflow_name: kept\nversion: \"1.0.0\"\npersistence:\n  store: sqlite\n  sqlite_path: \"{}\"\nsteps:\n  - id: a\n    activity: A\n",
            path.display()
        );
        let mut engine = Engine::new("");
        let code: Arc<dyn IStateStore> = InMemoryStateStore::new();
        engine.set_state_store(code.clone());
        engine.register_blueprint_yaml(&blueprint).unwrap();
        assert!(same(&engine.state_store, &code));
        assert!(!path.exists(), "the blueprint's store was opened");
    }

    #[cfg(feature = "sqlite")]
    fn unix_nanos_for_test() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    }

    #[test]
    fn the_worker_lists_the_activities_a_resolver_runs() {
        // A host with its own registry (the .NET SDK) registers no names; a Temporal
        // worker registers only the listed ones, so it would take no activity tasks.
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(
                r#"
workflow_name: hybrid
version: "1.0.0"
steps:
  - id: step_main
    activity: Main
    compensation: UndoMain
  - id: step_branch
    condition: { field: ok, operator: eq, value: true }
    then:
      - id: step_receipt
        activity: SendReceipt
        async: true
api:
  - route: /hybrid
    method: POST
    steps:
      - id: step_audit
        activity: Audit
        async: true
      - id: step_unknown
        activity: Missing
"#,
            )
            .unwrap();
        engine.register_activity_func("Own", Arc::new(|_: &ValueMap| Ok(ValueMap::new())));
        engine.set_activity_resolver(Some(ActivityResolver {
            call: Arc::new(|_, _| Ok(ValueMap::new())),
            has: Arc::new(|name| name != "Missing"),
        }));
        let mut listed = engine.worker_activities().list_activities();
        listed.sort();
        assert_eq!(listed, ["Audit", "Main", "Own", "SendReceipt", "UndoMain"]);
    }

    #[test]
    fn a_loop_records_a_typed_failure_by_its_message() {
        // Hosts send an activity's failure as `[Type,Base:code] message` (D14);
        // the loop's failures and results hold the message, as a step's trace does (D19).
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(
                r#"
workflow_name: each
version: "1.0.0"
steps:
  - id: step_each
    activity: Process
    loop:
      items_field: items
      continue_on_error: true
"#,
            )
            .unwrap();
        engine.register_activity_func(
            "Process",
            Arc::new(
                |input: &ValueMap| match input.get("_index").and_then(|v| v.as_i64()) {
                    Some(1) => Err("[BadItem,ValueError:0] bad item".to_string()),
                    _ => Ok(ValueMap::new()),
                },
            ),
        );
        let mut input = ValueMap::new();
        input.insert(
            "items".into(),
            Value::Array(vec![Value::Int(1), Value::Int(2), Value::Int(3)]),
        );
        let state = engine.execute_sync("each", input).unwrap();
        let out = &state.traces[0].output_payload;
        assert_eq!(
            out.get("failures"),
            Some(&Value::Array(vec![Value::String(
                "item 1: bad item".into()
            )]))
        );
        let results = match out.get("results") {
            Some(Value::Array(r)) => r,
            other => panic!("results: {:?}", other),
        };
        let failed = match &results[1] {
            Value::Object(m) => m,
            other => panic!("results[1]: {:?}", other),
        };
        assert_eq!(
            failed.get("_error"),
            Some(&Value::String("bad item".into()))
        );
    }

    /// Records what is dispatched instead of running it.
    #[derive(Default)]
    struct RecordingDispatcher(Mutex<Vec<(String, String)>>);

    impl IAsyncActivityDispatcher for RecordingDispatcher {
        fn dispatch(
            &self,
            activity_name: &str,
            _payload: ValueMap,
            _job_id: &str,
            step_id: &str,
            _executor: Arc<dyn IActivityExecutor>,
        ) {
            self.0
                .lock()
                .unwrap()
                .push((activity_name.to_string(), step_id.to_string()));
        }
        fn get_dispatcher_type(&self) -> &str {
            "RECORDING"
        }
    }

    #[test]
    fn async_compensations_go_to_the_dispatcher_on_failure_and_on_a_requested_rollback() {
        let ok = || Arc::new(|_: &ValueMap| Ok(ValueMap::new())) as ActivityFunc;
        for (name, last) in [
            ("asked", "  - id: abort\n    rollback: true\n"),
            ("failed", "  - id: ship\n    activity: Ship\n"),
        ] {
            let mut engine = Engine::new("");
            let dispatcher = Arc::new(RecordingDispatcher::default());
            engine.set_async_dispatcher(dispatcher.clone());
            engine
                .register_blueprint_yaml(&format!(
                    "workflow_name: {name}\nversion: \"1.0.0\"\ncompensation_mode: async\nsteps:\n\
                     \x20 - id: reserve\n    activity: Reserve\n    compensation: Release\n\
                     \x20 - id: pay\n    activity: Pay\n    compensation: Refund\n{last}"
                ))
                .unwrap();
            for activity in ["Reserve", "Pay", "Release", "Refund"] {
                engine.register_activity_func(activity, ok());
            }
            engine
                .register_activity_func("Ship", Arc::new(|_: &ValueMap| Err("no courier".into())));

            let (state, _) = engine.execute_sync(name, ValueMap::new()).unwrap_err();
            let state = state.unwrap();
            assert_eq!(state.status, ExecutionStatus::RolledBack, "{name}");
            assert_eq!(
                *dispatcher.0.lock().unwrap(),
                [
                    ("Refund".to_string(), "saga_pay".to_string()),
                    ("Release".to_string(), "saga_reserve".to_string()),
                ],
                "{name}"
            );
        }
    }

    #[test]
    fn a_failed_job_shows_its_error_at_the_end_and_in_the_failed_step() {
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(
                r#"
workflow_name: orders
version: "1.0.0"
steps:
  - id: reserve
    activity: Reserve
    compensation: Release
  - id: charge_card
    activity: Pay
    retry_policy:
      max_attempts: 3
      initial_interval_ms: 1
    exceptions:
      - exception: PaymentDeclined
        code: 402
        message: The card was declined
  - id: ship
    activity: Ship
"#,
            )
            .unwrap();
        for activity in ["Reserve", "Release", "Ship"] {
            engine.register_activity_func(activity, Arc::new(|_: &ValueMap| Ok(ValueMap::new())));
        }
        engine.register_activity_func(
            "Pay",
            Arc::new(|_: &ValueMap| Err("PaymentDeclined: card declined by the bank".into())),
        );
        let (state, _) = engine.execute_sync("orders", ValueMap::new()).unwrap_err();
        let state = state.unwrap();
        assert_eq!(state.error_code, Some(402));

        let graph = engine
            .compile_diagram("orders", Some(&state.job_id), None, None)
            .unwrap();
        let find = |key: &str, id: &str| -> ValueMap {
            graph[key]
                .as_array()
                .unwrap()
                .iter()
                .find(|n| n.get("id").and_then(|v| v.as_str()) == Some(id))
                .and_then(|n| n.as_object())
                .unwrap_or_else(|| panic!("no {} {}", key, id))
                .clone()
        };
        let end = find("nodes", "node__end_job_failed");
        assert_eq!(
            end["label"].as_str(),
            Some("🛑 402 · The card was declined")
        );
        assert_eq!(
            end["data"].get("type").and_then(|v| v.as_str()),
            Some("end_failed")
        );
        let edge = find("edges", "edge_node__charge_card_to_node__end_job_failed");
        assert_eq!(edge["source"].as_str(), Some("node__charge_card"));
        // The success end is still drawn, as the path the job didn't take.
        assert_eq!(
            find("nodes", "node__end")["data"]
                .get("executed")
                .and_then(|v| v.as_bool()),
            Some(false)
        );

        let trace = state
            .traces
            .iter()
            .find(|t| t.step_id == "charge_card")
            .unwrap();
        let step = find("nodes", "node__charge_card");
        let data = step["data"].as_object().unwrap();
        assert_eq!(data["error"].as_str(), Some(trace.error_message.as_str()));
        assert!(!trace.error_message.is_empty());
        assert_eq!(data["attempts"].as_i64(), Some(trace.attempts as i64));
        assert_eq!(data["max_attempts"].as_i64(), Some(3));
    }

    #[test]
    fn a_repeated_job_id_answers_the_first_runs_data_masked() {
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(
                "workflow_name: pay\nversion: \"1.0.0\"\nmasking:\n  fields: [card_number]\n\
                 steps:\n  - id: charge\n    activity: Charge\n",
            )
            .unwrap();
        let calls = Arc::new(Mutex::new(0));
        let counted = Arc::clone(&calls);
        engine.register_activity_func(
            "Charge",
            Arc::new(move |_: &ValueMap| {
                *counted.lock().unwrap() += 1;
                let mut out = ValueMap::new();
                out.insert("receipt".into(), Value::String("R-1".into()));
                Ok(out)
            }),
        );
        let input = || {
            let mut m = ValueMap::new();
            m.insert("job_id".into(), Value::String("pay-1".into()));
            m.insert(
                "card_number".into(),
                Value::String("4111111111111111".into()),
            );
            m
        };
        let first = engine.execute_sync("pay", input()).unwrap();
        let again = engine.execute_sync("pay", input()).unwrap();

        assert_eq!(*calls.lock().unwrap(), 1);
        assert_eq!(again.data, first.data);
        assert_eq!(
            again.data.get("receipt").and_then(|v| v.as_str()),
            Some("R-1")
        );
        assert_ne!(
            again.data.get("card_number").and_then(|v| v.as_str()),
            Some("4111111111111111")
        );
    }

    fn graph_part(graph: &ValueMap, key: &str, id: &str) -> Option<ValueMap> {
        graph[key]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n.get("id").and_then(|v| v.as_str()) == Some(id))
            .and_then(|n| n.as_object())
            .cloned()
    }

    fn graph_flag(graph: &ValueMap, id: &str, key: &str) -> Value {
        graph_part(graph, "nodes", id).unwrap_or_else(|| panic!("no node {}", id))["data"]
            .get(key)
            .cloned()
            .unwrap_or(Value::Null)
    }

    #[test]
    fn a_settle_step_ends_at_its_own_end_with_the_routes_code() {
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(
                r#"
workflow_name: orders
version: "1.0.0"
api:
  - route: /api/v1/orders
    method: POST
    status_code: 201
    steps:
      - id: settle_zero
        condition:
          field: total
          operator: less_than_or_equal
          value: 0
          then_steps:
            - id: mark
              activity: Mark
              is_output: true
            - id: finish
              settle: true
              reason: Nothing to pay
      - id: charge
        activity: Charge
        is_output: true
"#,
            )
            .unwrap();
        for activity in ["Mark", "Charge"] {
            engine.register_activity_func(activity, Arc::new(|_: &ValueMap| Ok(ValueMap::new())));
        }
        let route = engine
            .declared_routes()
            .into_iter()
            .find(|r| r.route == "/api/v1/orders")
            .unwrap();
        let order = |total: i64| {
            let mut payload = ValueMap::new();
            payload.insert("total".into(), Value::Int(total));
            let answer = engine.call_route(
                &route,
                RouteRequest {
                    payload,
                    job_id_candidates: vec![],
                    client_ip: "127.0.0.1".into(),
                    injections: None,
                    auth_claims: None,
                    raw: false,
                    ..Default::default()
                },
            );
            // A settled job answers with the route's code, as one that
            // reaches the end does.
            assert_eq!(answer.status, 201);
            let job = answer.headers["X-Job-ID"].clone();
            engine
                .compile_diagram("orders", Some(&job), Some("/api/v1/orders"), Some("POST"))
                .unwrap()
        };

        let settle = "node__settle_zero_then__finish";
        let settled_end = "node__end_settled__settle_zero_then__finish";

        let graph = order(0);
        assert_eq!(graph_flag(&graph, settle, "type").as_str(), Some("settle"));
        let end = graph_part(&graph, "nodes", settled_end).expect("a settled end");
        assert_eq!(end["label"].as_str(), Some("✅ 201 CREATED · SETTLED"));
        assert_eq!(
            graph_flag(&graph, settled_end, "executed").as_bool(),
            Some(true)
        );
        assert_eq!(
            graph_flag(&graph, settled_end, "settled_by").as_str(),
            Some("finish")
        );
        assert_eq!(
            graph_flag(&graph, settled_end, "settle_reason").as_str(),
            Some("Nothing to pay")
        );
        assert_eq!(
            graph_flag(&graph, settled_end, "status_code").as_i64(),
            Some(201)
        );
        assert!(graph_part(
            &graph,
            "edges",
            &format!("edge_{}_to_{}", settle, settled_end)
        )
        .is_some());
        // The settle step doesn't lead on to the next step, and the job
        // didn't reach the route's own end.
        assert!(graph_part(&graph, "edges", &format!("edge_{}_to_node__charge", settle)).is_none());
        assert_eq!(
            graph_flag(&graph, "node__end", "executed").as_bool(),
            Some(false)
        );

        // An order with something to pay ends at the route's end; the
        // settled end stays, dimmed.
        let graph = order(10);
        assert_eq!(
            graph_flag(&graph, "node__end", "executed").as_bool(),
            Some(true)
        );
        assert_eq!(
            graph_flag(&graph, settled_end, "executed").as_bool(),
            Some(false)
        );
    }

    fn edge_stroke(graph: &ValueMap, id: &str) -> Option<String> {
        graph_part(graph, "edges", id)?
            .get("attrs")?
            .get("line")?
            .get("stroke")?
            .as_str()
            .map(str::to_string)
    }

    #[test]
    fn a_jump_is_drawn_to_its_target_and_lit_when_taken() {
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(
                r#"
workflow_name: shop
version: "1.0.0"
api:
  - route: /api/v1/cart/quote
    method: POST
    steps:
      - id: step_price
        activity: Price
      - id: step_gift_cards_only
        condition:
          field: needs_shipping
          operator: is_false
        then:
          - {id: step_email_delivery, activity: EmailDelivery}
          - id: step_skip_shipping
            jump_to: step_fraud_check
      - id: step_shipping
        activity: Shipping
      - id: step_fraud_check
        activity: FraudCheck
      - id: step_quote
        activity: Quote
        is_output: true
"#,
            )
            .unwrap();
        for activity in ["Price", "EmailDelivery", "Shipping", "FraudCheck", "Quote"] {
            engine.register_activity_func(activity, Arc::new(|_: &ValueMap| Ok(ValueMap::new())));
        }
        let route = engine
            .declared_routes()
            .into_iter()
            .find(|r| r.route == "/api/v1/cart/quote")
            .unwrap();
        let quote = |needs_shipping: bool| {
            let mut payload = ValueMap::new();
            payload.insert("needs_shipping".into(), Value::Bool(needs_shipping));
            let answer = engine.call_route(
                &route,
                RouteRequest {
                    payload,
                    client_ip: "127.0.0.1".into(),
                    ..Default::default()
                },
            );
            assert_eq!(answer.status, 200);
            let job = answer.headers["X-Job-ID"].clone();
            engine
                .compile_diagram("shop", Some(&job), Some("/api/v1/cart/quote"), Some("POST"))
                .unwrap()
        };

        let skip = "node__step_gift_cards_only_then__step_skip_shipping";
        let email = "node__step_gift_cards_only_then__step_email_delivery";
        let jump_edge = format!("edge_{}_to_node__step_fraud_check", skip);
        let green = Some("#10b981".to_string());

        // Gift cards only: the jump ran (it leaves no trace of its own),
        // and the path goes from it to the fraud check, past shipping.
        let graph = quote(false);
        assert_eq!(graph_flag(&graph, skip, "type").as_str(), Some("jump"));
        assert_eq!(
            graph_flag(&graph, skip, "jump_to").as_str(),
            Some("step_fraud_check")
        );
        assert_eq!(graph_flag(&graph, skip, "executed").as_bool(), Some(true));
        assert_eq!(
            edge_stroke(&graph, &format!("edge_{}_to_{}", email, skip)),
            green
        );
        assert_eq!(edge_stroke(&graph, &jump_edge), green);
        assert!(graph_part(
            &graph,
            "edges",
            &format!("edge_{}_to_node__step_shipping", skip)
        )
        .is_none());
        assert_eq!(
            graph_flag(&graph, "node__step_shipping", "executed").as_bool(),
            Some(false)
        );
        assert_eq!(
            graph_flag(&graph, "node__step_fraud_check", "executed").as_bool(),
            Some(true)
        );

        // Something to ship: the branch and its jump didn't run, and the
        // jump's edge stays dim.
        let graph = quote(true);
        assert_eq!(graph_flag(&graph, skip, "executed").as_bool(), Some(false));
        assert!(graph_part(&graph, "edges", &jump_edge).is_some());
        assert_ne!(edge_stroke(&graph, &jump_edge), green);
        assert_eq!(
            graph_flag(&graph, "node__step_shipping", "executed").as_bool(),
            Some(true)
        );

        // The blueprint alone shows the jump in its own colour.
        let graph = engine
            .compile_diagram("shop", None, Some("/api/v1/cart/quote"), Some("POST"))
            .unwrap();
        assert_eq!(edge_stroke(&graph, &jump_edge), Some("#06b6d4".to_string()));
    }

    #[test]
    fn a_jump_back_is_drawn_as_the_engine_runs_it() {
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(
                r#"
workflow_name: loops
version: "1.0.0"
steps:
  - id: a
    activity: A
  - id: b
    activity: B
  - id: again
    jump_to_step_index: 0
  - id: c
    activity: C
"#,
            )
            .unwrap();
        let graph = engine.compile_diagram("loops", None, None, None).unwrap();
        // Back to the first step, and not on to the next one.
        assert!(graph_part(&graph, "edges", "edge_node__again_to_node__a").is_some());
        assert!(graph_part(&graph, "edges", "edge_node__again_to_node__c").is_none());
    }

    #[test]
    fn a_jump_to_nowhere_and_an_unknown_operator_are_refused_at_load() {
        // The tutorial's 7: a misspelled jump_to used to load and be ignored.
        let err = Engine::new("")
            .register_blueprint_yaml(
                r#"
workflow_name: typo
version: "1.0.0"
steps:
  - id: a
    activity: A
    jump_to: step_reciept
  - id: step_receipt
    activity: B
"#,
            )
            .unwrap_err();
        assert!(err.contains("jump_to names 'step_reciept'"), "{err}");
        // A jump into a branch of the same flow is fine.
        Engine::new("")
            .register_blueprint_yaml(
                r#"
workflow_name: into_branch
version: "1.0.0"
steps:
  - id: a
    activity: A
    jump_to: inner
  - id: gate
    condition: {field: x, operator: is_true}
    then_steps:
      - id: inner
        activity: B
"#,
            )
            .unwrap();
        // The tutorial's 6 (D3): an unknown operator, in a condition or a
        // conditions group, used to load and be false.
        for cond in [
            "condition: {field: total, operator: greater_then, value: 5}",
            "conditions: {match: any, conditions: [{field: tier, operator: equals, value: vip}, {field: total, operator: greater_then, value: 5}]}",
        ] {
            let yaml = format!(
                "workflow_name: op\nversion: \"1.0.0\"\nsteps:\n  - id: gate\n    {cond}\n    then_steps: [{{id: x, activity: X}}]\n"
            );
            let err = Engine::new("").register_blueprint_yaml(&yaml).unwrap_err();
            assert!(err.contains("unknown operator \"greater_then\""), "{err}");
        }
    }

    #[test]
    fn a_settled_job_goes_through_the_egress_guards_to_its_end() {
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(
                r#"
workflow_name: quick
version: "1.0.0"
middlewares:
  - type: post-request
    activity: Audit
steps:
  - id: done_early
    settle: true
  - id: never
    activity: Never
"#,
            )
            .unwrap();
        for activity in ["Audit", "Never"] {
            engine.register_activity_func(activity, Arc::new(|_: &ValueMap| Ok(ValueMap::new())));
        }
        let state = engine.execute_sync("quick", ValueMap::new()).unwrap();
        assert_eq!(state.status, ExecutionStatus::Completed);
        let graph = engine
            .compile_diagram("quick", Some(&state.job_id), None, None)
            .unwrap();

        let settled_end = "node__end_settled__done_early";
        let end = graph_part(&graph, "nodes", settled_end).expect("a settled end");
        // No route, so no HTTP code to show.
        assert_eq!(end["label"].as_str(), Some("✅ SETTLED"));
        assert_eq!(
            graph_flag(&graph, settled_end, "executed").as_bool(),
            Some(true)
        );
        assert_eq!(
            graph_flag(&graph, settled_end, "settle_reason").as_str(),
            Some("Workflow settled gracefully")
        );
        assert!(graph_part(
            &graph,
            "edges",
            "edge__node__done_early__to__node__egress_guards"
        )
        .is_some());
        assert!(graph_part(
            &graph,
            "edges",
            &format!("edge_node__egress_guards_to_{}", settled_end)
        )
        .is_some());
        assert_eq!(
            graph_flag(&graph, "node__end", "executed").as_bool(),
            Some(false)
        );
    }

    // --- D29: a status code for `settle`, and the code a job was answered with ---

    const D29_ORDERS: &str = r#"
workflow_name: orders
version: "1.0.0"
api:
  - route: /api/v1/orders
    method: POST
    status_code: 201
    steps:
      - id: settle_zero
        condition:
          field: total
          operator: less_than_or_equal
          value: 0
          then_steps:
            - id: mark
              activity: Mark
              is_output: true
            - id: finish
              settle: true
              status_code: 200
              reason: Nothing to pay
      - id: charge
        activity: Charge
        is_output: true
"#;

    fn d29_engine(yaml: &str) -> Engine {
        let mut engine = Engine::new("");
        engine.register_blueprint_yaml(yaml).unwrap();
        for activity in ["Mark", "Charge", "Work", "Finish"] {
            engine.register_activity_func(activity, Arc::new(|_: &ValueMap| Ok(ValueMap::new())));
        }
        engine.register_activity_func("Explode", Arc::new(|_: &ValueMap| Err("boom".to_string())));
        engine
    }

    fn d29_call(engine: &Engine, route: &str, payload: ValueMap, raw: bool) -> RouteAnswer {
        let declared = engine
            .declared_routes()
            .into_iter()
            .find(|r| r.route == route)
            .unwrap();
        engine.call_route(
            &declared,
            RouteRequest {
                payload,
                job_id_candidates: vec![],
                client_ip: "127.0.0.1".into(),
                injections: None,
                auth_claims: None,
                raw,
                ..Default::default()
            },
        )
    }

    #[test]
    fn a_job_kept_in_sqlite_answers_with_its_entrys_headers() {
        // The tutorial's D26: the answer comes from the stored job, so a SQL
        // store that dropped the entry's headers sent the 404 without them.
        let dir = std::env::temp_dir().join(format!("octopus-d26-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("jobs.sqlite");
        let _ = std::fs::remove_file(&path);
        let backend =
            crate::adapters::outbound::sql_backend::connect("sqlite", &path.to_string_lossy(), 1)
                .unwrap();
        let store = crate::adapters::outbound::RelationalStateStore::with_backend(
            Box::new(crate::adapters::outbound::SqliteDialect),
            backend,
        )
        .unwrap();
        let mut engine = d29_engine(
            r#"
workflow_name: shop
api:
  - route: /api/v1/catalog/item
    method: GET
    steps:
      - id: find
        activity: Explode
        exceptions:
          - {exception: "*", code: 404, headers: {X-Shop-Hint: see-the-catalog}}
"#,
        );
        engine.set_state_store(store);
        let answer = d29_call(&engine, "/api/v1/catalog/item", ValueMap::new(), false);
        assert_eq!(answer.status, 404);
        assert_eq!(
            answer.headers.get("X-Shop-Hint").map(String::as_str),
            Some("see-the-catalog"),
            "{:?}",
            answer.headers
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn total(t: i64) -> ValueMap {
        let mut payload = ValueMap::new();
        payload.insert("total".into(), Value::Int(t));
        payload
    }

    #[test]
    fn a_settle_step_answers_with_its_own_code_and_the_job_records_it() {
        let engine = d29_engine(D29_ORDERS);

        // Settled: the step's 200, raw or not; the body is unchanged.
        let answer = d29_call(&engine, "/api/v1/orders", total(0), false);
        assert_eq!(answer.status, 200);
        assert!(answer.body.as_object().is_some());
        assert_eq!(
            d29_call(&engine, "/api/v1/orders", total(0), true).status,
            200
        );
        let job = answer.headers["X-Job-ID"].clone();
        let stored = engine.get_execution_state(&job).unwrap();
        assert_eq!(stored.status, ExecutionStatus::Completed);
        assert_eq!(stored.status_code, Some(200));
        let settle = stored.settled_by().expect("settled");
        assert_eq!(settle.step_id, "finish");
        assert_eq!(
            settle
                .output_payload
                .get("status_code")
                .and_then(|v| v.as_i64()),
            Some(200)
        );
        let item = job_list_item(&stored);
        assert_eq!(item.get("status_code").and_then(|v| v.as_i64()), Some(200));
        assert_eq!(
            item.get("settled_by").and_then(|v| v.as_str()),
            Some("finish")
        );

        // Placed: the route's 201.
        let answer = d29_call(&engine, "/api/v1/orders", total(10), false);
        assert_eq!(answer.status, 201);
        let stored = engine
            .get_execution_state(&answer.headers["X-Job-ID"])
            .unwrap();
        assert_eq!(stored.status_code, Some(201));
        assert!(stored.settled_by().is_none());
        let item = job_list_item(&stored);
        assert_eq!(item.get("status_code").and_then(|v| v.as_i64()), Some(201));
        assert_eq!(item.get("settled_by"), Some(&Value::Null));

        // The settled end shows the step's code, not the route's.
        let graph = engine
            .compile_diagram("orders", Some(&job), Some("/api/v1/orders"), Some("POST"))
            .unwrap();
        let settled_end = "node__end_settled__settle_zero_then__finish";
        let end = graph_part(&graph, "nodes", settled_end).expect("a settled end");
        assert_eq!(end["label"].as_str(), Some("✅ 200 OK · SETTLED"));
        assert_eq!(
            graph_flag(&graph, settled_end, "status_code").as_i64(),
            Some(200)
        );
        assert_eq!(
            graph_flag(&graph, "node__settle_zero_then__finish", "status_code").as_i64(),
            Some(200)
        );
        // The route's own end keeps the route's code.
        assert_eq!(
            graph_flag(&graph, "node__end", "status_code").as_i64(),
            Some(201)
        );
    }

    #[test]
    fn a_repeated_job_id_answers_with_the_settle_code_again() {
        let mut engine = d29_engine(D29_ORDERS);
        engine.set_options(EngineOptions {
            allow_client_job_ids: true,
            ..Default::default()
        });
        let declared = engine
            .declared_routes()
            .into_iter()
            .find(|r| r.route == "/api/v1/orders")
            .unwrap();
        let call = || {
            engine.call_route(
                &declared,
                RouteRequest {
                    payload: total(0),
                    job_id_candidates: vec!["order-7".into()],
                    client_ip: "127.0.0.1".into(),
                    ..Default::default()
                },
            )
        };
        assert_eq!(call().status, 200);
        // The repeat comes from the replay cache, which keeps no traces.
        assert_eq!(call().status, 200);
    }

    #[test]
    fn a_settle_step_with_204_answers_with_no_body() {
        let engine = d29_engine(
            r#"
workflow_name: tidy
version: "1.0.0"
api:
  - route: /api/v1/tidy
    method: POST
    steps:
      - id: work
        activity: Work
      - id: done
        settle: true
        status_code: 204
"#,
        );
        for raw in [false, true] {
            let answer = d29_call(&engine, "/api/v1/tidy", ValueMap::new(), raw);
            assert_eq!(answer.status, 204);
            assert_eq!(answer.body, Value::Null);
        }
    }

    #[test]
    fn a_failed_job_records_the_code_it_was_answered_with() {
        let engine = d29_engine(
            r#"
workflow_name: broken
version: "1.0.0"
api:
  - route: /api/v1/broken
    method: POST
    status_code: 201
    steps:
      - id: explode
        activity: Explode
"#,
        );
        let answer = d29_call(&engine, "/api/v1/broken", ValueMap::new(), false);
        assert_eq!(answer.status, 500);
        let stored = engine
            .get_execution_state(&answer.headers["X-Job-ID"])
            .unwrap();
        assert_eq!(stored.status, ExecutionStatus::Failed);
        assert_eq!(stored.status_code, Some(500));
    }

    #[test]
    fn a_job_started_from_code_has_no_code_and_initiate_records_202() {
        let engine = d29_engine(D29_ORDERS);
        let st = engine.execute_sync("orders", total(0)).unwrap();
        assert_eq!(st.status_code, None);
        let stored = engine.get_execution_state(&st.job_id).unwrap();
        assert_eq!(stored.status_code, None);
        // Jobs without a recorded code are listed as before.
        let item = job_list_item(&stored);
        assert_eq!(item.get("status_code").and_then(|v| v.as_i64()), Some(200));

        let snap = engine
            .initiate_async_from("orders", "/api/v1/orders/initiate", "POST", total(10))
            .unwrap();
        assert_eq!(snap.status_code, Some(202));
        let deadline = Instant::now() + Duration::from_secs(10);
        let stored = loop {
            let stored = engine.get_execution_state(&snap.job_id).unwrap();
            if stored.status == ExecutionStatus::Completed {
                break stored;
            }
            assert!(Instant::now() < deadline, "{:?}", stored.status);
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(stored.status_code, Some(202));
    }

    #[test]
    fn a_job_that_waited_for_a_signal_keeps_its_code() {
        let engine = d29_engine(
            r#"
workflow_name: approvals
version: "1.0.0"
api:
  - route: /api/v1/approvals
    method: POST
    status_code: 201
    steps:
      - id: work
        activity: Work
      - id: wait
        await_signal: approve
      - id: finish
        settle: true
        status_code: 200
"#,
        );
        let answer = d29_call(&engine, "/api/v1/approvals", ValueMap::new(), false);
        let job = answer.headers["X-Job-ID"].clone();
        let stored = engine.get_execution_state(&job).unwrap();
        assert_eq!(stored.status, ExecutionStatus::AwaitingSignal);
        // What the request was answered with (the route's code until D24's
        // 202 answer is in the core).
        assert_eq!(stored.status_code, Some(answer.status as i32));
        let first = stored.status_code;

        let resumed = engine
            .signal(&job, "approve", ValueMap::new(), ValueMap::new())
            .unwrap();
        assert_eq!(resumed.status, ExecutionStatus::Completed);
        let stored = engine.get_execution_state(&job).unwrap();
        assert_eq!(stored.status, ExecutionStatus::Completed);
        assert_eq!(stored.status_code, first);
        assert_eq!(
            stored.settled_by().map(|t| t.step_id.as_str()),
            Some("finish")
        );
    }

    #[test]
    fn settle_codes_and_settle_conditions_are_checked_at_load() {
        let load = |step: &str| {
            let mut engine = Engine::new("");
            engine.register_blueprint_yaml(&format!(
                "workflow_name: bad\nversion: \"1.0.0\"\nsteps:\n  - id: work\n    activity: Work\n{}",
                step
            ))
        };
        let refused = |step: &str, words: &[&str]| {
            let err = load(step).expect_err(step);
            for w in words {
                assert!(err.contains(w), "{:?} lacks {:?}", err, w);
            }
        };
        refused(
            "  - id: stop\n    settle: true\n    status_code: 404\n",
            &["\"stop\"", "200 to 299"],
        );
        refused(
            "  - id: stop\n    settle: true\n    status_code: 199\n",
            &["\"stop\"", "200 to 299"],
        );
        refused(
            "  - id: stop\n    settle: true\n    status_code: created\n",
            &["\"stop\"", "200 to 299"],
        );
        refused(
            "  - id: charge\n    activity: Work\n    status_code: 201\n",
            &[
                "\"charge\"",
                "only for a settle, terminate or compensate step",
            ],
        );
        refused(
            "  - id: stop\n    terminate: true\n    condition:\n      field: total\n      operator: equals\n      value: 0\n",
            &["\"stop\"", "condition", "then_steps: [{id: stop, settle: true}]"],
        );
        refused(
            "  - id: stop\n    settle: true\n    then_steps:\n      - id: x\n        activity: Work\n",
            &["\"stop\"", "then_steps"],
        );
        // In a branch, too.
        refused(
            "  - id: gate\n    condition:\n      field: total\n      operator: equals\n      value: 0\n      then_steps:\n        - id: stop\n          settle: true\n          status_code: 302\n",
            &["\"stop\"", "200 to 299"],
        );
        // Allowed: a settle step with a 2xx code, alone or in a branch.
        load("  - id: stop\n    settle: true\n    status_code: 202\n").unwrap();
        load("  - id: stop\n    terminate: true\n    status_code: 299\n").unwrap();
    }

    // --- D30: who called, and how ---

    const EITHER: &str = r#"
workflow_name: checkout
version: "1.0.0"
auth: any
middlewares:
  - name: BearerAuthAndClaimsMiddleware
    includes: [/api/v1/checkout/*, /api/v1/account/*]
    excludes: [/api/v1/checkout/quote]
    config: {jwt_secret: change-me}
  - name: ApiKeyAuthMiddleware
    includes: [/api/v1/checkout/*, /api/v1/partner/*]
    config: {api_keys: {partner-acme: k-91be42}}
  - name: ResponseAuditMiddleware
    activity: Audit
steps:
  - id: hello
    activity: Hello
"#;

    fn token(claims: &str) -> String {
        use crate::crypto::{base64url_encode, hmac_sha256};
        let head = base64url_encode(br#"{"alg":"HS256","typ":"JWT"}"#);
        let claims = base64url_encode(claims.as_bytes());
        let sig = base64url_encode(&hmac_sha256(
            b"change-me",
            format!("{}.{}", head, claims).as_bytes(),
        ));
        format!("Bearer {}.{}.{}", head, claims, sig)
    }

    /// Runs the chain's `before`s as a host does, carrying each decision's
    /// context to the next: the refusal's status, or the context.
    fn run_chain(
        engine: &Engine,
        path: &str,
        headers: &[(&str, &str)],
    ) -> Result<ValueMap, (u16, String)> {
        let headers: BTreeMap<String, String> = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let query = BTreeMap::new();
        let mut ctx = ValueMap::new();
        for link in engine.middleware_chain().iter() {
            let Some(mw) = &link.middleware else { continue };
            let req = RequestMeta {
                method: "POST",
                path,
                headers: &headers,
                query: &query,
                client_ip: "127.0.0.1",
                body: b"",
                context: &ctx,
            };
            let d = mw.before(&req);
            if let Some(r) = d.respond {
                let body = crate::json::parse(std::str::from_utf8(&r.body).unwrap()).unwrap();
                let detail = body.as_object().unwrap()["detail"]
                    .as_str()
                    .unwrap_or("")
                    .to_string();
                return Err((r.status, detail));
            }
            ctx.extend(d.context);
        }
        Ok(ctx)
    }

    #[test]
    fn auth_any_takes_either_credential_where_both_cover() {
        let mut engine = Engine::new("");
        engine.register_blueprint_yaml(EITHER).unwrap();
        let names: Vec<_> = engine
            .middleware_chain()
            .iter()
            .map(|l| l.config.name.clone())
            .collect();
        assert_eq!(
            names,
            [
                "BearerAuthAndClaimsMiddleware",
                "ApiKeyAuthMiddleware",
                crate::domain::services::AUTH_CHECK_NAME,
                "ResponseAuditMiddleware"
            ]
        );
        let jwt = token(r#"{"sub":"u-1"}"#);
        let key = ("X-API-Key", "k-91be42");
        let bearer = ("Authorization", jwt.as_str());

        // The path table in decisions.md, D30.
        let none = run_chain(&engine, "/api/v1/checkout/orders", &[]).unwrap_err();
        assert_eq!(
            none,
            (401, "Authentication required: send an Authorization bearer token or an X-API-Key header".into())
        );
        let by_key = run_chain(&engine, "/api/v1/checkout/orders", &[key]).unwrap();
        assert_eq!(by_key["client_id"], Value::String("partner-acme".into()));
        let by_jwt = run_chain(&engine, "/api/v1/checkout/orders", &[bearer]).unwrap();
        assert_eq!(by_jwt["auth"], Value::String("jwt".into()));
        assert_eq!(by_jwt["user_id"], Value::String("u-1".into()));
        assert_eq!(
            run_chain(&engine, "/api/v1/checkout/orders", &[bearer, key])
                .unwrap_err()
                .0,
            400
        );

        assert_eq!(
            run_chain(&engine, "/api/v1/checkout/quote", &[])
                .unwrap_err()
                .1,
            "Authentication required: send an X-API-Key header"
        );
        assert_eq!(
            run_chain(&engine, "/api/v1/checkout/quote", &[bearer])
                .unwrap_err()
                .0,
            401
        );
        assert!(run_chain(&engine, "/api/v1/checkout/quote", &[key]).is_ok());
        assert_eq!(
            run_chain(&engine, "/api/v1/account/me", &[key])
                .unwrap_err()
                .0,
            401
        );
        assert!(run_chain(&engine, "/api/v1/account/me", &[bearer]).is_ok());
        assert!(run_chain(&engine, "/api/v1/partner/orders", &[key]).is_ok());
        let open = run_chain(&engine, "/api/v1/catalog", &[]).unwrap();
        assert!(!open.contains_key("auth"));
        assert!(run_chain(&engine, "/health", &[]).is_ok());

        // Only a missing credential can be made up for by another.
        let wrong = run_chain(
            &engine,
            "/api/v1/checkout/orders",
            &[bearer, ("X-API-Key", "nope")],
        );
        assert_eq!(wrong.unwrap_err().0, 401);
        let expired = token(r#"{"sub":"u-1","exp":1}"#);
        let wrong = run_chain(
            &engine,
            "/api/v1/checkout/orders",
            &[("Authorization", &expired)],
        );
        assert_eq!(wrong.unwrap_err().0, 401);

        // A host with a stack per blueprint runs the same check.
        let (after, _) = engine.auth_check("checkout").unwrap();
        assert_eq!(after, 1);
    }

    #[test]
    fn auth_all_is_todays_rule() {
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(&EITHER.replace("auth: any\n", ""))
            .unwrap();
        assert_eq!(engine.middleware_chain().len(), 3);
        assert!(engine.auth_check("checkout").is_none());
        let jwt = token(r#"{"sub":"u-1"}"#);
        let only_key = run_chain(
            &engine,
            "/api/v1/checkout/orders",
            &[("X-API-Key", "k-91be42")],
        );
        assert_eq!(only_key.unwrap_err().0, 401);
        let both = run_chain(
            &engine,
            "/api/v1/checkout/orders",
            &[("X-API-Key", "k-91be42"), ("Authorization", &jwt)],
        )
        .unwrap();
        assert_eq!(both["user_id"], Value::String("u-1".into()));
    }

    #[test]
    fn allow_anonymous_requires_nothing_where_every_cover_allows_it() {
        let mut engine = Engine::new("");
        let yaml = EITHER.replace(
            "config: {jwt_secret: change-me}",
            "config: {jwt_secret: change-me, allow_anonymous: true}",
        );
        engine.register_blueprint_yaml(&yaml).unwrap();
        let ctx = run_chain(&engine, "/api/v1/account/me", &[]).unwrap();
        assert!(!ctx.contains_key("auth"));
        // The API key middleware covers checkout too, and allows no one.
        assert_eq!(
            run_chain(&engine, "/api/v1/checkout/orders", &[])
                .unwrap_err()
                .0,
            401
        );
        let bad = run_chain(
            &engine,
            "/api/v1/account/me",
            &[("Authorization", "Bearer junk")],
        );
        assert_eq!(bad.unwrap_err().0, 401);
    }

    #[test]
    fn middleware_registered_as_auth_counts_under_any() {
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(
                "workflow_name: s\nversion: \"1\"\nauth: any\nmiddlewares:\n  - name: SessionAuth\nsteps:\n  - id: a\n    activity: A\n",
            )
            .unwrap();
        assert_eq!(engine.middleware_chain().len(), 1);
        engine.register_auth_middleware("SessionAuth", "a session cookie");
        let chain = engine.middleware_chain();
        assert_eq!(chain.len(), 2);
        assert_eq!(
            run_chain(&engine, "/api/s", &[]).unwrap_err(),
            (401, "Authentication required: send a session cookie".into())
        );
    }

    #[test]
    fn d30_settings_are_checked_at_load() {
        let load = |extra: &str, mws: &str| {
            let mut engine = Engine::new("");
            engine.register_blueprint_yaml(&format!(
                "workflow_name: w\nversion: \"1\"\n{}middlewares:\n{}steps:\n  - id: a\n    activity: A\n",
                extra, mws
            ))
        };
        let err = load("auth: either\n", "").unwrap_err();
        assert!(err.contains("auth must be all or any"), "{}", err);
        let err = load("auth: true\n", "").unwrap_err();
        assert!(err.contains("auth must be all or any"), "{}", err);
        load("auth: ANY\n", "").unwrap();
        load("auth: all\n", "").unwrap();
        let err = load(
            "",
            "  - name: ApiKeyAuthMiddleware\n    config: {api_keys: {a: k1, b: k1}}\n",
        )
        .unwrap_err();
        assert!(
            err.contains("middleware \"ApiKeyAuthMiddleware\"") && err.contains("same key"),
            "{}",
            err
        );
        let err = load(
            "",
            "  - name: ResponseAuditMiddleware\n    activity: Audit\n    config: {fields: [job_id, customer_tier]}\n",
        )
        .unwrap_err();
        assert!(
            err.contains("unknown audit field \"customer_tier\""),
            "{}",
            err
        );
        let err = load(
            "",
            "  - name: ApiKeyAuthMiddleware\n    config: {api_keys: [k], header_name: X-Partner-Key}\n  - name: ResponseAuditMiddleware\n    activity: Audit\n    config: {fields: [\"header:x-partner-key\"]}\n",
        )
        .unwrap_err();
        assert!(err.contains("credential"), "{}", err);
        load(
            "",
            "  - name: ResponseAuditMiddleware\n    config:\n      activity: Audit\n      fields: [job_id, \"claim:customer_tier\", \"header:X-Request-ID\"]\n",
        )
        .unwrap();
    }

    #[test]
    fn activities_get_the_caller_as_injected_values_only() {
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(
                r#"
workflow_name: who
version: "1.0.0"
api:
  - route: /api/who
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
"#,
            )
            .unwrap();
        engine.register_activity_func(
            "Who",
            Arc::new(|input: &ValueMap| {
                let mut out = ValueMap::new();
                for k in [
                    "_injected_auth",
                    "_injected_client_id",
                    "_injected_roles",
                    "client_id",
                    "auth",
                    "roles",
                ] {
                    out.insert(k.into(), input.get(k).cloned().unwrap_or(Value::Null));
                }
                Ok(out)
            }),
        );
        let route = engine
            .declared_routes()
            .into_iter()
            .find(|r| r.route == "/api/who")
            .unwrap();
        let mut payload = ValueMap::new();
        payload.insert("client_id".into(), Value::String("from-body".into()));
        payload.insert("_injected_auth".into(), Value::String("forged".into()));
        payload.insert(
            "_injected_roles".into(),
            Value::Array(vec![Value::from("admin")]),
        );
        payload.insert("roles".into(), Value::String("from-body".into()));
        let answer = engine.call_route(
            &route,
            RouteRequest {
                payload: payload.clone(),
                auth: Some(Value::String("api_key".into())),
                client_id: Some(Value::String("partner-acme".into())),
                user_id: None,
                roles: Some(Value::Array(vec![Value::from("partner")])),
                ..Default::default()
            },
        );
        let body = answer.body.as_object().unwrap().clone();
        assert_eq!(body["_injected_auth"], Value::String("api_key".into()));
        assert_eq!(
            body["_injected_client_id"],
            Value::String("partner-acme".into())
        );
        assert_eq!(body["client_id"], Value::String("from-body".into()));
        assert_eq!(body["auth"], Value::Null);
        // D31: the caller's roles, under `_injected_roles` only.
        assert_eq!(
            body["_injected_roles"],
            Value::Array(vec![Value::from("partner")])
        );
        assert_eq!(body["roles"], Value::String("from-body".into()));

        // Without a caller, what the client sent under those keys is dropped.
        let answer = engine.call_route(
            &route,
            RouteRequest {
                payload,
                ..Default::default()
            },
        );
        let body = answer.body.as_object().unwrap().clone();
        assert_eq!(body["_injected_auth"], Value::Null);
        assert_eq!(body["_injected_roles"], Value::Null);
    }

    #[test]
    fn a_tokens_claims_reach_activities_under_injected_names_only() {
        // D33: what a claims mapper returns (by default every claim) is
        // given as `_injected_<name>`, never under the bare name, so a body
        // can't pass for the token; the caller's `user_id` is
        // `_injected_user_id`.
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(
                r#"
workflow_name: claims
version: "1.0.0"
api:
  - route: /api/claims
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
"#,
            )
            .unwrap();
        engine.register_activity_func(
            "Who",
            Arc::new(|input: &ValueMap| {
                let mut out = ValueMap::new();
                for k in [
                    "_injected_sub",
                    "_injected_exp",
                    "_injected_user_id",
                    "sub",
                    "exp",
                    "user_id",
                    "roles",
                ] {
                    out.insert(k.into(), input.get(k).cloned().unwrap_or(Value::Null));
                }
                Ok(out)
            }),
        );
        let route = engine
            .declared_routes()
            .into_iter()
            .find(|r| r.route == "/api/claims")
            .unwrap();
        let claims = vmap! { "sub" => "ada", "exp" => 4102444800i64 };
        let mut payload = ValueMap::new();
        payload.insert("user_id".into(), Value::from("mallory"));
        payload.insert("roles".into(), Value::Array(vec![Value::from("admin")]));
        let answer = engine.call_route(
            &route,
            RouteRequest {
                payload,
                injections: Some(Value::Object(claims.clone())),
                auth_claims: Some(Value::Object(claims)),
                auth: Some(Value::from("jwt")),
                user_id: Some(Value::from("ada")),
                ..Default::default()
            },
        );
        let body = answer.body.as_object().unwrap().clone();
        assert_eq!(body["_injected_sub"], Value::from("ada"));
        assert_eq!(body["_injected_exp"], Value::from(4102444800i64));
        assert_eq!(body["_injected_user_id"], Value::from("ada"));
        assert_eq!(body["sub"], Value::Null);
        assert_eq!(body["exp"], Value::Null);
        // What the client sent stays the client's, and is labelled as such.
        assert_eq!(body["user_id"], Value::from("mallory"));
        assert_eq!(body["roles"], Value::Array(vec![Value::from("admin")]));
    }

    #[test]
    fn signal_waits_refuse_what_they_cannot_honour() {
        // D24: refused at load, wherever the step is, as D2 refuses unknown
        // keys; before the long form was read, the core skipped a map and
        // the job ran past the wait.
        let load = |steps: &str| {
            let mut engine = Engine::new("");
            engine.register_blueprint_yaml(&format!(
                "workflow_name: waits\nversion: \"1.0.0\"\nsteps:\n{steps}"
            ))
        };
        let verify = "verify: {api_key: {header: X-Key, secret_env: WAIT_KEY}}";
        for (steps, says) in [
            (
                "  - id: wait_payment\n    await_signal:\n      name: payment_result\n      source: webhook\n".to_string(),
                "step \"wait_payment\": await_signal: a webhook wait needs verify",
            ),
            (
                "  - id: wait\n    human_step: {name: manager_approval, sorce: human}\n".to_string(),
                "step \"wait\": human_step: unknown key \"sorce\"",
            ),
            (
                "  - id: decide\n    condition: {rule: \"amount > 100\"}\n    then_steps:\n      - id: wait\n        await_signal: {name: ok, events: [a]}\n".to_string(),
                "events is only for a webhook wait",
            ),
            (
                "  - id: wait\n    await_signal: [manager_approval]\n".to_string(),
                "takes a signal name",
            ),
            (
                format!("  - id: w1\n    await_signal: {{name: paid, source: webhook, {verify}}}\n  - id: w2\n    await_signal: {{name: paid, source: webhook, events: [x], {verify}}}\n"),
                "another webhook wait is named \"paid\"",
            ),
            (
                "  - id: wait\n    await_signal: {name: ok}\n    async: true\n".to_string(),
                "can't be async",
            ),
            // A condition or branches on the wait itself would never be
            // checked: the job pauses first and resumes at the next step.
            (
                "  - id: wait\n    await_signal: manager_approval\n    condition: {rule: \"amount > 100\"}\n".to_string(),
                "step \"wait\": an await_signal step can't have condition;",
            ),
            (
                "  - id: wait\n    human_step: {name: ok}\n    conditions: {match: any, conditions: [{field: vip, operator: equals, value: true}]}\n    else_steps:\n      - id: b\n        activity: B\n".to_string(),
                "can't have conditions, else_steps;",
            ),
            (
                "  - id: decide\n    condition: {rule: \"amount > 100\"}\n    then_steps:\n      - id: wait\n        await_signal: ok\n        branching_step: big\n".to_string(),
                "step \"wait\": an await_signal step can't have branching_step;",
            ),
        ] {
            let err = load(&steps).unwrap_err();
            assert!(err.contains(says), "{steps}: {err}");
        }

        // On a declared route's steps too.
        let mut engine = Engine::new("");
        let err = engine
            .register_blueprint_yaml(
                "workflow_name: routed\nversion: \"1.0.0\"\nsteps:\n  - id: a\n    activity: A\napi:\n  - route: /approve\n    method: POST\n    steps:\n      - id: wait\n        await_signal: {name: manager_approval, colour: red}\n",
            )
            .unwrap_err();
        assert!(err.contains("unknown key \"colour\""), "{err}");

        // These load: both forms, the alias, an empty key, and one webhook
        // wait in two branches.
        load("  - id: wait\n    await_signal: manager_approval\n    timeout_seconds: 60\n")
            .unwrap();
        load("  - id: wait\n    human_step: manager_approval\n").unwrap();
        load("  - id: a\n    activity: A\n    await_signal:\n").unwrap();
        load("  - id: wait\n    await_signal: {name: ok, roles: [finance], allow_self: true}\n")
            .unwrap();
        load(&format!("  - id: decide\n    condition: {{rule: \"amount > 100\"}}\n    then_steps:\n      - id: w1\n        await_signal: {{name: paid, source: webhook, {verify}}}\n    else_steps:\n      - id: w2\n        await_signal: {{name: paid, source: webhook, {verify}}}\n")).unwrap();
    }

    /// An engine with one waiting blueprint, whose activities count calls.
    fn waiting_engine(api_key: &str, yaml: &str) -> (Engine, Arc<Mutex<Vec<String>>>) {
        let mut engine = Engine::new(api_key);
        engine.register_blueprint_yaml(yaml).unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        for name in ["Before", "After"] {
            let calls = Arc::clone(&calls);
            engine.register_activity_func(
                name,
                Arc::new(move |input: &ValueMap| {
                    calls.lock().unwrap().push(name.to_string());
                    let mut out = ValueMap::new();
                    out.insert(name.to_lowercase(), Value::Bool(true));
                    if name == "Before" {
                        out.insert(
                            "saw_paths".into(),
                            input.get("_signal_paths").cloned().unwrap_or(Value::Null),
                        );
                    }
                    Ok(out)
                }),
            );
        }
        (engine, calls)
    }

    /// The value at a path of keys in job data.
    fn path(map: &ValueMap, keys: &[&str]) -> Value {
        let mut cur = map.get(keys[0]).cloned().unwrap_or(Value::Null);
        for k in &keys[1..] {
            cur = cur.get(k).cloned().unwrap_or(Value::Null);
        }
        cur
    }

    fn body_of(a: &RouteAnswer, key: &str) -> Value {
        a.body.get(key).cloned().unwrap_or(Value::Null)
    }

    fn key_caller() -> Caller {
        Caller {
            api_key_ok: true,
            ..Default::default()
        }
    }

    fn person(sub: &str, roles: &[&str]) -> Caller {
        Caller::from_context(
            false,
            Some(&Value::Object(vmap! {
                "sub" => sub,
                "roles" => Value::Array(roles.iter().map(|r| Value::from(*r)).collect()),
            })),
            None,
        )
    }

    /// The stored job once it no longer waits (up to 5 s).
    fn settled(engine: &Engine, job_id: &str) -> ExecutionState {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let st = engine.get_execution_state(job_id).unwrap();
            if st.status != ExecutionStatus::AwaitingSignal || Instant::now() > deadline {
                return st;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    const PERSON: &str = r#"
workflow_name: expenses
version: "1.0.0"
steps:
  - id: request
    activity: Before
  - id: wait_approval
    await_signal: manager_approval
    timeout_seconds: 600
  - id: pay
    activity: After
"#;

    /// D37, the tutorial's 33: a signal whose data doesn't fit the wait's
    /// `fields` answers 422 and leaves the job waiting, so the right one can
    /// still be sent; a misspelled field is refused, not read as missing.
    #[test]
    fn a_signal_that_doesnt_fit_the_waits_fields_leaves_the_job_waiting() {
        let yaml = PERSON.replace(
            "    await_signal: manager_approval\n",
            "    await_signal:\n      name: manager_approval\n      fields:\n        approved: boolean\n        note: string?\n        level: {type: string, required: false, enum: [low, high]}\n",
        );
        assert_ne!(yaml, PERSON);
        let (engine, calls) = waiting_engine("k", &yaml);
        let job_id = engine
            .call_execute("expenses", RouteRequest::default())
            .headers["X-Job-ID"]
            .clone();
        let send = |data: ValueMap| {
            engine.call_signal("expenses", &job_id, "manager_approval", data, &key_caller())
        };
        for (data, says) in [
            (vmap! { "aproved" => true }, "approved is missing"),
            (vmap! { "approved" => "yes" }, "approved must be a boolean"),
            (
                vmap! { "approved" => true, "level" => "urgent" },
                "level must be one of",
            ),
        ] {
            let refused = send(data);
            assert_eq!(refused.status, 422, "{}", refused.body.to_json_string());
            assert_eq!(
                body_of(&refused, "error").as_str(),
                Some("SignalDataInvalid")
            );
            assert!(
                body_of(&refused, "detail").as_str().unwrap().contains(says),
                "{}",
                refused.body.to_json_string()
            );
            assert_eq!(
                body_of(&refused, "status").as_str(),
                Some("AWAITING_SIGNAL")
            );
            assert_eq!(body_of(&refused, "job_id").as_str(), Some(job_id.as_str()));
        }
        assert!(send(vmap! { "aproved" => true })
            .body
            .to_json_string()
            .contains("aproved is not a field of this signal"));
        assert_eq!(*calls.lock().unwrap(), vec!["Before"]);
        assert_eq!(
            engine.get_execution_state(&job_id).unwrap().status,
            ExecutionStatus::AwaitingSignal
        );
        let done = send(vmap! { "approved" => true, "level" => "high" });
        assert_eq!(done.status, 200, "{}", done.body.to_json_string());
        assert_eq!(*calls.lock().unwrap(), vec!["Before", "After"]);
    }

    /// An engine on the SQLite file `path`, set up in the order a host
    /// sets one up: the store, then the blueprint, then the activities.
    #[cfg(feature = "sqlite")]
    fn engine_on_file(path: &str, yaml: &str) -> (Engine, Arc<Mutex<Vec<String>>>) {
        let mut cfg = ValueMap::new();
        cfg.insert("path".into(), Value::String(path.to_string()));
        let mut engine = Engine::new("k");
        engine.set_state_store(StoreFactory::new().create("sqlite", Some(&cfg)));
        engine.register_blueprint_yaml(yaml).unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        for name in ["Before", "After"] {
            let calls = Arc::clone(&calls);
            engine.register_activity_func(
                name,
                Arc::new(move |_: &ValueMap| {
                    calls.lock().unwrap().push(name.to_string());
                    Ok(ValueMap::new())
                }),
            );
        }
        (engine, calls)
    }

    #[cfg(feature = "sqlite")]
    fn temp_db(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("octopus-d38-{}-{}", name, std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("jobs.sqlite");
        let _ = std::fs::remove_file(&path);
        path.to_string_lossy().into_owned()
    }

    /// D38, the tutorial's 32: a job paused at a wait is kept in the job
    /// store with its wait, so an engine started later on the same store
    /// takes its signal; the first engine then has nothing to resume.
    #[cfg(feature = "sqlite")]
    #[test]
    fn a_wait_outlives_the_engine_that_paused_the_job() {
        let path = temp_db("signal");
        let (first, first_calls) = engine_on_file(&path, PERSON);
        let job_id = first
            .call_execute("expenses", RouteRequest::default())
            .headers["X-Job-ID"]
            .clone();
        assert_eq!(*first_calls.lock().unwrap(), vec!["Before"]);

        // "After a restart": a new engine on the same file.
        let (second, second_calls) = engine_on_file(&path, PERSON);
        let done = second.call_signal(
            "expenses",
            &job_id,
            "manager_approval",
            vmap! { "approved" => true },
            &key_caller(),
        );
        assert_eq!(done.status, 200, "{}", done.body.to_json_string());
        assert_eq!(*second_calls.lock().unwrap(), vec!["After"]);
        let st = second.get_execution_state(&job_id).unwrap();
        assert_eq!(st.status, ExecutionStatus::Completed);

        // Taken once: the engine that paused it has nothing left to resume.
        let late = first.call_signal(
            "expenses",
            &job_id,
            "manager_approval",
            ValueMap::new(),
            &key_caller(),
        );
        assert_eq!(late.status, 404, "{}", late.body.to_json_string());
        assert_eq!(*first_calls.lock().unwrap(), vec!["Before"]);
    }

    /// D41, the tutorial's 38: closing the store lets go of its file, and the
    /// engine opens it again when it's used.
    #[cfg(feature = "sqlite")]
    #[test]
    fn a_closed_store_lets_go_of_its_file_and_opens_it_again() {
        use crate::adapters::outbound::sql_backend::open_sqlite_files;
        let path = temp_db("close");
        let (engine, calls) = engine_on_file(&path, PERSON);
        let resolved = std::fs::canonicalize(&path).unwrap();
        let listed = || {
            open_sqlite_files()
                .iter()
                .any(|f| std::fs::canonicalize(f).ok().as_ref() == Some(&resolved))
        };
        let job_id = engine
            .call_execute("expenses", RouteRequest::default())
            .headers["X-Job-ID"]
            .clone();
        assert!(listed());

        engine.close_state_store();
        assert!(!listed(), "{:?}", open_sqlite_files());
        engine.close_state_store(); // twice is fine

        // Used again: the file is opened again, and the paused job resumes.
        let done = engine.call_signal(
            "expenses",
            &job_id,
            "manager_approval",
            vmap! { "approved" => true },
            &key_caller(),
        );
        assert_eq!(done.status, 200, "{}", done.body.to_json_string());
        assert_eq!(*calls.lock().unwrap(), vec!["Before", "After"]);
        assert!(listed());
        engine.pipeline_manager.cancel_timers_for_tests();
    }

    /// D42, the rest of the tutorial's 38: closing waits for the work still
    /// running in the background (an async step, a 202's job), so its writes
    /// land first and don't open the file again; it waits no longer than
    /// asked.
    #[cfg(feature = "sqlite")]
    #[test]
    fn closing_waits_for_the_jobs_last_writes() {
        use crate::adapters::outbound::sql_backend::open_sqlite_files;
        const RECEIPT: &str = r#"
workflow_name: orders
version: "1.0.0"
steps:
  - id: place
    activity: Before
  - id: receipt
    activity: Slow
    async: true
"#;
        let path = temp_db("drain");
        let (engine, _) = engine_on_file(&path, RECEIPT);
        engine.register_activity_func(
            "Slow",
            Arc::new(|_: &ValueMap| {
                std::thread::sleep(Duration::from_millis(300));
                Ok(vmap! { "sent" => true })
            }),
        );
        let resolved = std::fs::canonicalize(&path).unwrap();
        let listed = || {
            open_sqlite_files()
                .iter()
                .any(|f| std::fs::canonicalize(f).ok().as_ref() == Some(&resolved))
        };
        let receipt = |engine: &Engine, job_id: &str| {
            let st = engine.get_execution_state(job_id).unwrap();
            st.traces
                .iter()
                .find(|t| t.step_id == "receipt")
                .map(|t| t.status.clone())
                .unwrap_or_default()
        };

        // An async step still running: closing waits for it and its write.
        let placed = engine.call_execute("orders", RouteRequest::default());
        assert_eq!(placed.status, 200, "{}", placed.body.to_json_string());
        let job_id = placed.headers["X-Job-ID"].clone();
        assert!(engine.close_state_store_within(Duration::from_secs(5)));
        assert!(!listed());
        std::thread::sleep(Duration::from_millis(400));
        assert!(!listed(), "a late write opened the file again");
        assert_eq!(receipt(&engine, &job_id), "ASYNC_COMPLETED");

        // A wait too short to see it through: the store closes anyway, says
        // so, and the late write opens the file again.
        let job_id = engine
            .call_execute("orders", RouteRequest::default())
            .headers["X-Job-ID"]
            .clone();
        assert!(!engine.close_state_store_within(Duration::from_millis(10)));
        std::thread::sleep(Duration::from_millis(500));
        assert!(listed());
        assert_eq!(receipt(&engine, &job_id), "ASYNC_COMPLETED");

        // A 202's job runs on a background thread: closing waits for it too.
        let started = engine.initiate_async("orders", ValueMap::new()).unwrap();
        engine.close_state_store();
        assert!(!listed());
        std::thread::sleep(Duration::from_millis(400));
        assert!(!listed(), "a late write opened the file again");
        let st = engine.get_execution_state(&started.job_id).unwrap();
        assert_eq!(st.status, ExecutionStatus::Completed);
        assert_eq!(receipt(&engine, &started.job_id), "ASYNC_COMPLETED");
    }

    /// D38: a wait whose timeout passed while no engine ran times out soon
    /// after an engine on the store starts, once its blueprint is loaded.
    #[cfg(feature = "sqlite")]
    #[test]
    fn a_kept_waits_timeout_fires_after_a_restart() {
        let path = temp_db("timeout");
        let yaml = PERSON.replace("timeout_seconds: 600", "timeout_seconds: 1");
        let job_id = {
            let (first, _) = engine_on_file(&path, &yaml);
            let id = first
                .call_execute("expenses", RouteRequest::default())
                .headers["X-Job-ID"]
                .clone();
            // A store that keeps waits leaves this one's timer to whoever
            // takes the wait: stop it, as a process that ended would.
            first.pipeline_manager.cancel_timers_for_tests();
            id
        };
        std::thread::sleep(Duration::from_millis(1200));

        let (second, second_calls) = engine_on_file(&path, &yaml);
        let mut st = second.get_execution_state(&job_id).unwrap();
        for _ in 0..100 {
            if st.status != ExecutionStatus::AwaitingSignal {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            st = second.get_execution_state(&job_id).unwrap();
        }
        assert_eq!(st.status, ExecutionStatus::Completed);
        let signal = st.data.get("signal").and_then(|v| v.as_object()).unwrap();
        assert_eq!(signal.get("timed_out"), Some(&Value::Bool(true)));
        assert_eq!(*second_calls.lock().unwrap(), vec!["After"]);
    }

    #[test]
    fn a_paused_request_answers_202_with_where_to_look() {
        let (engine, calls) = waiting_engine("k", PERSON);
        let paused = engine.call_execute("expenses", RouteRequest::default());
        assert_eq!(paused.status, 202);
        let job_id = paused.headers["X-Job-ID"].clone();
        let url = format!("/api/v1.0.0/expenses/result/{job_id}");
        assert_eq!(paused.headers["Location"], url);
        assert_eq!(paused.headers["X-Execution-Status"], "AWAITING_SIGNAL");
        assert_eq!(body_of(&paused, "status_url").as_str(), Some(url.as_str()));
        assert_eq!(
            body_of(&paused, "waiting_for").as_str(),
            Some("manager_approval")
        );
        assert!(body_of(&paused, "expires_at")
            .as_str()
            .is_some_and(|t| t.ends_with('Z')));
        assert!(!paused.body.to_json_string().contains("/signal/"));

        // The lookup: the API key, 202 while it waits.
        assert_eq!(
            engine
                .call_result("expenses", &job_id, &Caller::default())
                .status,
            401
        );
        let waiting = engine.call_result("expenses", &job_id, &key_caller());
        assert_eq!(waiting.status, 202);
        assert_eq!(
            body_of(&waiting, "waiting_for").as_str(),
            Some("manager_approval")
        );
        assert_eq!(
            engine
                .call_result("expenses", "no-such-job", &key_caller())
                .status,
            404
        );

        // The signal resumes the job inside the request.
        assert_eq!(
            engine
                .call_signal(
                    "expenses",
                    &job_id,
                    "manager_approval",
                    ValueMap::new(),
                    &Caller::default()
                )
                .status,
            401
        );
        let wrong =
            engine.call_signal("expenses", &job_id, "other", ValueMap::new(), &key_caller());
        assert_eq!(wrong.status, 409);
        let done = engine.call_signal(
            "expenses",
            &job_id,
            "manager_approval",
            vmap! { "approved" => true },
            &key_caller(),
        );
        assert_eq!(done.status, 200, "{}", done.body.to_json_string());
        assert_eq!(body_of(&done, "status").as_str(), Some("COMPLETED"));
        assert_eq!(*calls.lock().unwrap(), vec!["Before", "After"]);
        let after = engine.call_result("expenses", &job_id, &key_caller());
        assert_eq!(after.status, 200);
        assert_eq!(body_of(&after, "after"), Value::Bool(true));
        let again = engine.call_signal(
            "expenses",
            &job_id,
            "manager_approval",
            ValueMap::new(),
            &key_caller(),
        );
        assert_eq!(again.status, 404);

        // A declared route's request pauses the same way.
        let mut engine = Engine::new("");
        engine
            .register_blueprint_yaml(
                "workflow_name: routed\nversion: \"2\"\napi:\n  - route: /refunds\n    method: POST\n    status_code: 201\n    steps:\n      - id: wait\n        await_signal: refund_ok\n",
            )
            .unwrap();
        let route = engine.declared_routes().remove(0);
        let a = engine.call_route(&route, RouteRequest::default());
        assert_eq!(a.status, 202);
        assert!(a.headers["Location"].starts_with("/api/v2/routed/result/"));
        assert_eq!(body_of(&a, "expires_at"), Value::Null);
    }

    #[test]
    fn a_wait_with_roles_takes_its_signal_from_them_only() {
        let yaml = PERSON.replace(
            "await_signal: manager_approval",
            "await_signal: {name: manager_approval, roles: [finance]}",
        );
        let (engine, _) = waiting_engine("k", &yaml);
        let started = engine.call_execute(
            "expenses",
            RouteRequest {
                auth_claims: Some(Value::Object(vmap! { "sub" => "alice" })),
                ..Default::default()
            },
        );
        let job_id = started.headers["X-Job-ID"].clone();
        let send = |c: &Caller| {
            engine
                .call_signal("expenses", &job_id, "manager_approval", ValueMap::new(), c)
                .status
        };
        // The API key alone, or a caller without the role: refused.
        assert_eq!(send(&key_caller()), 403);
        assert_eq!(send(&person("bob", &["sales"])), 403);
        // Whoever started it, even with the role: self-approval.
        assert_eq!(send(&person("alice", &["finance"])), 403);
        // The starter and a role holder may look it up; a stranger may not.
        assert_eq!(
            engine
                .call_result("expenses", &job_id, &person("alice", &[]))
                .status,
            202
        );
        assert_eq!(
            engine
                .call_result("expenses", &job_id, &person("carol", &["finance"]))
                .status,
            202
        );
        assert_eq!(
            engine
                .call_result("expenses", &job_id, &person("dan", &[]))
                .status,
            403
        );
        assert_eq!(send(&person("carol", &["finance"])), 200);
        let st = engine.get_execution_state(&job_id).unwrap();
        assert_eq!(
            path(&st.data, &["signal", "by", "sub"]).as_str(),
            Some("carol"),
            "by is the caller's verified claims"
        );

        // allow_self lets the starter send it.
        let yaml = PERSON.replace(
            "await_signal: manager_approval",
            "await_signal: {name: manager_approval, roles: [finance], allow_self: true}",
        );
        let (engine, _) = waiting_engine("k", &yaml);
        let started = engine.call_execute(
            "expenses",
            RouteRequest {
                auth_claims: Some(Value::Object(vmap! { "sub" => "alice" })),
                ..Default::default()
            },
        );
        let job_id = started.headers["X-Job-ID"].clone();
        let a = engine.call_signal(
            "expenses",
            &job_id,
            "manager_approval",
            ValueMap::new(),
            &person("alice", &["finance"]),
        );
        assert_eq!(a.status, 200);
    }

    fn webhook_yaml(wait: &str) -> String {
        format!(
            "workflow_name: orders\nversion: \"1.0.0\"\nsteps:\n  - id: place\n    activity: Before\n  - id: wait_payment\n    await_signal: {wait}\n    timeout_seconds: 60\n  - id: ship\n    activity: After\n"
        )
    }

    fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn a_webhook_on_the_shared_url_finds_its_job_by_correlation() {
        std::env::set_var("OCTOPUS_TEST_WEBHOOK_KEY_1", "wk");
        let (engine, calls) = waiting_engine(
            "k",
            &webhook_yaml("{name: payment, source: webhook, events: [paid, failed], event_field: type, correlate: {body: data.order, job_field: order_id}, verify: {api_key: {header: X-Webhook-Key, secret_env: OCTOPUS_TEST_WEBHOOK_KEY_1}}}"),
        );
        let st = engine
            .execute_sync("orders", vmap! { "order_id" => "o-1" })
            .unwrap();
        assert_eq!(st.status, ExecutionStatus::AwaitingSignal);
        // The job's own URL was in the data the activity saw.
        assert_eq!(
            path(&st.data, &["saw_paths", "payment"]).as_str(),
            Some(format!("/api/v1.0.0/orders/webhook/payment/{}", st.job_id).as_str())
        );
        let hook = |key: &str, body: &str| {
            engine.call_webhook(
                "orders",
                "payment",
                None,
                &headers(&[("x-webhook-key", key)]),
                body.as_bytes(),
            )
        };
        let paid = r#"{"type": "paid", "data": {"order": "o-1"}}"#;
        assert_eq!(hook("nope", paid).status, 401);
        let ignored = hook("wk", r#"{"type": "refunded", "data": {"order": "o-1"}}"#);
        assert_eq!(
            (ignored.status, body_of(&ignored, "ignored")),
            (200, Value::Bool(true))
        );
        assert_eq!(hook("wk", r#"{"type": "paid"}"#).status, 400);
        let accepted = hook("wk", paid);
        assert_eq!(accepted.status, 202);
        assert_eq!(
            body_of(&accepted, "job_id").as_str(),
            Some(st.job_id.as_str())
        );
        let done = settled(&engine, &st.job_id);
        assert_eq!(done.status, ExecutionStatus::Completed);
        assert_eq!(path(&done.data, &["signal", "name"]).as_str(), Some("paid"));
        assert_eq!(
            path(&done.data, &["signal", "by", "source"]).as_str(),
            Some("webhook")
        );
        assert_eq!(
            path(&done.data, &["signal", "data", "data", "order"]).as_str(),
            Some("o-1")
        );
        assert_eq!(*calls.lock().unwrap(), vec!["Before", "After"]);
        let second = hook("wk", paid);
        assert_eq!(
            (second.status, body_of(&second, "status").as_str()),
            (200, Some("already_received"))
        );
        // The paths stay out of the answer.
        let answer = engine.call_result("orders", &st.job_id, &key_caller());
        assert!(!answer.body.to_json_string().contains("_signal_paths"));
    }

    #[test]
    fn a_signed_webhook_on_the_jobs_own_url_resumes_it_once() {
        std::env::set_var("OCTOPUS_TEST_WEBHOOK_SECRET_2", "s3cret");
        let (engine, calls) = waiting_engine(
            "k",
            &webhook_yaml("{name: carrier, source: webhook, verify: {hmac_sha256: {header: X-Signature, secret_env: OCTOPUS_TEST_WEBHOOK_SECRET_2}}}"),
        );
        let st = engine.execute_sync("orders", ValueMap::new()).unwrap();
        let body = br#"{"status":"delivered"}"#;
        let good: String = crate::crypto::hmac_sha256(b"s3cret", body)
            .iter()
            .map(|b| format!("{:02x}", b))
            .collect();
        let hook = |sig: &str| {
            engine.call_webhook(
                "orders",
                "carrier",
                Some(&st.job_id),
                &headers(&[("X-Signature", sig)]),
                body,
            )
        };
        assert_eq!(hook(&"0".repeat(64)).status, 401);
        assert_eq!(
            engine.get_execution_state(&st.job_id).unwrap().status,
            ExecutionStatus::AwaitingSignal
        );
        assert_eq!(hook(&good).status, 202);
        assert_eq!(
            settled(&engine, &st.job_id).status,
            ExecutionStatus::Completed
        );
        assert_eq!(
            body_of(&hook(&format!("sha256={good}")), "status").as_str(),
            Some("already_received")
        );
        assert_eq!(*calls.lock().unwrap(), vec!["Before", "After"]);
        // Without correlate, the shared URL can't find a job.
        let shared = engine.call_webhook(
            "orders",
            "carrier",
            None,
            &headers(&[("X-Signature", &good)]),
            body,
        );
        assert_eq!(shared.status, 404);
        // An unknown wait name.
        assert_eq!(
            engine
                .call_webhook("orders", "nope", None, &BTreeMap::new(), b"{}")
                .status,
            404
        );
    }

    #[test]
    fn a_webhook_before_the_wait_is_kept_until_the_job_gets_there() {
        std::env::set_var("OCTOPUS_TEST_WEBHOOK_KEY_3", "wk");
        let (engine, calls) = waiting_engine(
            "k",
            &webhook_yaml("{name: check, source: webhook, events: [passed], event_field: event, correlate: {body: ref, job_field: applicant}, verify: {api_key: {header: X-Key, secret_env: OCTOPUS_TEST_WEBHOOK_KEY_3}}}"),
        );
        let early = engine.call_webhook(
            "orders",
            "check",
            None,
            &headers(&[("X-Key", "wk")]),
            br#"{"event": "passed", "ref": "a-7"}"#,
        );
        assert_eq!(early.status, 202);
        // A repeat of the kept one.
        let repeat = engine.call_webhook(
            "orders",
            "check",
            None,
            &headers(&[("X-Key", "wk")]),
            br#"{"event": "passed", "ref": "a-7"}"#,
        );
        assert_eq!(
            body_of(&repeat, "status").as_str(),
            Some("already_received")
        );
        let st = engine
            .execute_sync("orders", vmap! { "applicant" => "a-7" })
            .unwrap();
        assert_eq!(st.status, ExecutionStatus::Completed);
        assert_eq!(path(&st.data, &["signal", "name"]).as_str(), Some("passed"));
        assert_eq!(*calls.lock().unwrap(), vec!["Before", "After"]);
        // Another applicant waits.
        let other = engine
            .execute_sync("orders", vmap! { "applicant" => "a-8" })
            .unwrap();
        assert_eq!(other.status, ExecutionStatus::AwaitingSignal);
    }

    /// The tutorial's 35: a job's own URL for a job that doesn't exist is a
    /// URL built wrong. It answers 404 and keeps nothing, so the provider
    /// knows; it used to answer 202 and keep the signal for an hour.
    #[test]
    fn a_jobs_own_webhook_url_for_no_job_answers_404() {
        std::env::set_var("OCTOPUS_TEST_WEBHOOK_KEY_35", "wk");
        let (engine, _) = waiting_engine(
            "k",
            &webhook_yaml("{name: carrier, source: webhook, verify: {api_key: {header: X-Key, secret_env: OCTOPUS_TEST_WEBHOOK_KEY_35}}}"),
        );
        let hook = |id: &str| {
            engine.call_webhook(
                "orders",
                "carrier",
                Some(id),
                &headers(&[("X-Key", "wk")]),
                br#"{"status":"delivered"}"#,
            )
        };
        let nobody = hook("job_00000000-0000-0000-0000-000000000000");
        assert_eq!(nobody.status, 404);
        assert_eq!(body_of(&nobody, "error").as_str(), Some("NotFound"));
        // A job that exists still gets it.
        let st = engine.execute_sync("orders", ValueMap::new()).unwrap();
        assert_eq!(hook(&st.job_id).status, 202);
        assert_eq!(
            settled(&engine, &st.job_id).status,
            ExecutionStatus::Completed
        );
    }

    // --- D32: job IDs and repeats ---

    const ORDERS: &str = r#"
workflow_name: orders
version: "1.0.0"
api:
  - route: /orders
    method: POST
    steps:
      - id: place
        activity: Place
        is_output: true
"#;

    /// An engine that trusts client job IDs, whose `Place` counts its calls,
    /// answers the email it got, and fails for `fail@example.com`.
    fn orders_engine(store: Option<Arc<dyn IStateStore>>) -> (Engine, Arc<Mutex<usize>>) {
        let mut engine = Engine::new("");
        if let Some(store) = store {
            engine.set_state_store(store);
        }
        engine.set_options(EngineOptions {
            allow_client_job_ids: true,
            ..Default::default()
        });
        engine.register_blueprint_yaml(ORDERS).unwrap();
        let calls = Arc::new(Mutex::new(0usize));
        let counted = Arc::clone(&calls);
        engine.register_activity_func(
            "Place",
            Arc::new(move |input: &ValueMap| {
                *counted.lock().unwrap() += 1;
                let email = input.get("email").cloned().unwrap_or(Value::Null);
                if email.as_str() == Some("fail@example.com") {
                    return Err("the warehouse is closed".to_string());
                }
                Ok(vmap! { "email" => email, "placed" => true })
            }),
        );
        (engine, calls)
    }

    fn place(engine: &Engine, email: &str, job_id: &str, sub: Option<&str>) -> RouteAnswer {
        let route = engine.declared_routes().remove(0);
        engine.call_route(
            &route,
            RouteRequest {
                payload: vmap! { "email" => email },
                job_id_candidates: vec![job_id.to_string()],
                auth_claims: sub.map(|s| Value::Object(vmap! { "sub" => s })),
                client_ip: "10.0.0.1".into(),
                ..Default::default()
            },
        )
    }

    #[test]
    fn a_repeated_job_id_replays_only_for_the_same_caller_and_request() {
        let (engine, calls) = orders_engine(None);
        let first = place(&engine, "ada@example.com", "t-1", Some("ada"));
        assert_eq!(first.status, 200);
        assert_eq!(body_of(&first, "email").as_str(), Some("ada@example.com"));

        // The same caller and request: the first answer, nothing runs (D6).
        let again = place(&engine, "ada@example.com", "t-1", Some("ada"));
        assert_eq!(again.status, 200);
        assert_eq!(again.body, first.body);
        assert_eq!(*calls.lock().unwrap(), 1);

        // The same caller, another request: 422, and nothing of the job.
        let changed = place(&engine, "zed@example.com", "t-1", Some("ada"));
        assert_eq!(changed.status, 422);
        assert_eq!(body_of(&changed, "error").as_str(), Some("JobIdReused"));
        assert_eq!(body_of(&changed, "status"), Value::Null);
        assert!(!changed.headers.contains_key("X-Execution-Status"));
        assert!(!changed.body.to_json_string().contains("ada@example.com"));

        // Another caller, or none: 409, and nothing of the job.
        for sub in [Some("zed"), None] {
            let other = place(&engine, "ada@example.com", "t-1", sub);
            assert_eq!(other.status, 409);
            assert_eq!(body_of(&other, "error").as_str(), Some("JobIdInUse"));
            assert_eq!(body_of(&other, "status"), Value::Null);
            assert!(!other.body.to_json_string().contains("ada@example.com"));
        }
        assert_eq!(*calls.lock().unwrap(), 1);

        // The stored job is still the first one, and answers leave out its
        // origin.
        let st = engine.get_execution_state("t-1").unwrap();
        assert_eq!(st.data["email"].as_str(), Some("ada@example.com"));
        assert!(st.data.contains_key(JOB_ORIGIN));
        assert!(!first.body.to_json_string().contains(JOB_ORIGIN));
    }

    /// `place` as a bearer middleware's request: every claim copied into the
    /// data (the default mapper), with the token's own `iat` and `exp`.
    fn place_with_token(engine: &Engine, body: ValueMap, job_id: &str, iat: i64) -> RouteAnswer {
        let claims = vmap! {
            "sub" => "ada", "roles" => Value::Array(vec![Value::from("customer")]),
            "iat" => iat, "exp" => iat + 3600,
        };
        let route = engine.declared_routes().remove(0);
        engine.call_route(
            &route,
            RouteRequest {
                payload: body,
                job_id_candidates: vec![job_id.to_string()],
                injections: Some(Value::Object(claims.clone())),
                auth_claims: Some(Value::Object(claims)),
                auth: Some(Value::from("jwt")),
                client_ip: "10.0.0.1".into(),
                ..Default::default()
            },
        )
    }

    #[test]
    fn a_retry_with_a_refreshed_token_is_the_same_request() {
        let (engine, calls) = orders_engine(None);
        let first = place_with_token(
            &engine,
            vmap! { "email" => "ada@example.com" },
            "t-3",
            1_000,
        );
        assert_eq!(first.status, 200);

        // A new token (new `iat` and `exp`) for the same caller and body:
        // the first answer, nothing runs.
        let retry = place_with_token(
            &engine,
            vmap! { "email" => "ada@example.com" },
            "t-3",
            2_000,
        );
        assert_eq!(retry.status, 200);
        assert_eq!(retry.body, first.body);
        assert_eq!(*calls.lock().unwrap(), 1);

        // What the client sends still counts: another email, or a field the
        // middleware set to something else.
        let changed = place_with_token(
            &engine,
            vmap! { "email" => "zed@example.com" },
            "t-3",
            2_000,
        );
        assert_eq!(changed.status, 422);
        let mut body = vmap! { "email" => "ada@example.com" };
        body.insert("note".into(), Value::from("leave at the door"));
        assert_eq!(place_with_token(&engine, body, "t-3", 2_000).status, 422);
        assert_eq!(*calls.lock().unwrap(), 1);
    }

    #[test]
    fn the_fingerprint_leaves_out_only_what_middleware_set() {
        let mut payload = vmap! {
            "email" => "ada@example.com", "sub" => "ada", "roles" => "admin", "tier" => "gold",
        };
        payload.insert("_injected_sub".into(), Value::from("ada"));
        payload.insert("_injected_roles".into(), Value::from("partner"));
        payload.insert(
            "_auth_claims".into(),
            Value::Object(vmap! { "sub" => "ada", "tier" => "gold" }),
        );
        let hash = |p: &ValueMap| request_origin(p).get("sha256").cloned();
        // `roles` differs from what middleware recorded: the client sent it.
        let mut client_only = vmap! { "email" => "ada@example.com", "roles" => "admin" };
        assert_eq!(hash(&payload), hash(&client_only));
        client_only.insert("roles".into(), Value::from("partner"));
        assert_ne!(hash(&payload), hash(&client_only));
    }

    #[test]
    fn an_uploaded_file_counts_without_the_id_it_was_given() {
        // D44: each upload gets a new descriptor id; a retry of the same file is
        // the same request. Only the ids listed under `_uploads` are left out.
        let descriptor = |id: &str, sha: &str| {
            Value::Object(vmap! {
                "id" => id, "filename" => "mug.png", "content_type" => "image/png",
                "size" => 3i64, "sha256" => sha,
            })
        };
        let upload = |id: &str, sha: &str, listed: bool| {
            let mut p = vmap! { "note" => "broken" };
            p.insert("photo".into(), descriptor(id, sha));
            p.insert(
                "extras".into(),
                Value::Array(vec![descriptor(&format!("{id}x"), sha)]),
            );
            if listed {
                p.insert(
                    UPLOADS.into(),
                    Value::Array(vec![
                        Value::from(id),
                        Value::from(format!("{id}x").as_str()),
                    ]),
                );
            }
            p
        };
        let hash = |p: &ValueMap| request_origin(p).get("sha256").cloned();
        assert_eq!(
            hash(&upload("a1", "s1", true)),
            hash(&upload("b2", "s1", true))
        );
        // Other bytes are another request.
        assert_ne!(
            hash(&upload("a1", "s1", true)),
            hash(&upload("b2", "s2", true))
        );
        // An object the client sent itself keeps its id.
        assert_ne!(
            hash(&upload("a1", "s1", false)),
            hash(&upload("b2", "s1", false))
        );
    }

    #[test]
    fn a_repeat_after_a_restart_is_found_in_the_store_and_never_overwrites_it() {
        let store: Arc<dyn IStateStore> = InMemoryStateStore::new();
        let (before, _) = orders_engine(Some(Arc::clone(&store)));
        assert_eq!(place(&before, "ada@example.com", "t-1", None).status, 200);

        // A new engine on the same store: no replay cache, no claims.
        let (after, calls) = orders_engine(Some(Arc::clone(&store)));
        let replay = place(&after, "ada@example.com", "t-1", None);
        assert_eq!(replay.status, 200);
        assert_eq!(body_of(&replay, "email").as_str(), Some("ada@example.com"));
        assert_eq!(place(&after, "bob@example.com", "t-1", None).status, 422);
        assert_eq!(*calls.lock().unwrap(), 0);
        let st = after.get_execution_state("t-1").unwrap();
        assert_eq!(st.data["email"].as_str(), Some("ada@example.com"));
    }

    #[test]
    fn a_failed_job_replays_its_failure() {
        let (engine, calls) = orders_engine(None);
        let failed = place(&engine, "fail@example.com", "t-2", None);
        assert_eq!(failed.status, 500);
        let again = place(&engine, "fail@example.com", "t-2", None);
        assert_eq!(again.status, 500);
        assert_eq!(again.body, failed.body);
        assert_eq!(*calls.lock().unwrap(), 1);
    }

    #[test]
    fn a_running_job_id_is_refused_and_a_paused_one_answers_202_again() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let mut engine = Engine::new("");
        engine.set_options(EngineOptions {
            allow_client_job_ids: true,
            ..Default::default()
        });
        engine.register_blueprint_yaml(ORDERS).unwrap();
        let started = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let (s, r) = (Arc::clone(&started), Arc::clone(&release));
        engine.register_activity_func(
            "Place",
            Arc::new(move |_: &ValueMap| {
                s.store(true, Ordering::SeqCst);
                while !r.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(vmap! { "placed" => true })
            }),
        );
        std::thread::scope(|scope| {
            let first = scope.spawn(|| place(&engine, "ada@example.com", "t-3", None));
            while !started.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            let during = place(&engine, "ada@example.com", "t-3", None);
            assert_eq!(during.status, 409);
            assert_eq!(body_of(&during, "error").as_str(), Some("JobInProgress"));
            release.store(true, Ordering::SeqCst);
            assert_eq!(first.join().unwrap().status, 200);
        });
        assert_eq!(place(&engine, "ada@example.com", "t-3", None).status, 200);

        // A job waiting for a signal answers its paused 202 again.
        let (mut engine, calls) = waiting_engine("", PERSON);
        engine.set_options(EngineOptions {
            allow_client_job_ids: true,
            ..Default::default()
        });
        let start = || {
            engine.call_execute(
                "expenses",
                RouteRequest {
                    job_id_candidates: vec!["w-1".into()],
                    ..Default::default()
                },
            )
        };
        assert_eq!(start().status, 202);
        let again = start();
        assert_eq!(again.status, 202);
        assert_eq!(
            body_of(&again, "waiting_for").as_str(),
            Some("manager_approval")
        );
        assert_eq!(*calls.lock().unwrap(), vec!["Before"]);
    }

    #[test]
    fn initiate_checks_a_repeated_job_id_too() {
        let (engine, calls) = orders_engine(None);
        let job = |email: &str| vmap! { "email" => email, "job_id" => "i-1" };
        let first = engine
            .initiate_async_from("orders", "/orders/initiate", "POST", job("ada@example.com"))
            .unwrap();
        assert_eq!(first.job_id, "i-1");
        let deadline = Instant::now() + Duration::from_secs(5);
        while engine.get_execution_state("i-1").unwrap().status != ExecutionStatus::Completed {
            assert!(Instant::now() < deadline, "the job never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
        let again = engine
            .initiate_async_from("orders", "/orders/initiate", "POST", job("ada@example.com"))
            .unwrap();
        assert_eq!(again.status, ExecutionStatus::Completed);
        let err = engine
            .initiate_async_from("orders", "/orders/initiate", "POST", job("bob@example.com"))
            .unwrap_err();
        assert_eq!(
            crate::domain::services::routes::job_id_refusal_of(&err),
            Some(("JobIdReused", 422))
        );
        assert_eq!(*calls.lock().unwrap(), 1);
    }

    #[test]
    fn a_wait_that_keeps_only_its_input_still_knows_who_started_it() {
        // Tutorial issue 34: `input` used to drop `_auth_claims`, so the
        // starter's lookup was refused once the job was done.
        let yaml = PERSON
            .replace(
                "await_signal: manager_approval",
                "await_signal: {name: manager_approval, roles: [finance]}",
            )
            .replace(
                "    timeout_seconds: 600\n",
                "    timeout_seconds: 600\n    input: [before]\n",
            );
        let (engine, _) = waiting_engine("k", &yaml);
        let started = engine.call_execute(
            "expenses",
            RouteRequest {
                auth_claims: Some(Value::Object(vmap! { "sub" => "alice" })),
                ..Default::default()
            },
        );
        let job_id = started.headers["X-Job-ID"].clone();
        let signal = |c: &Caller| {
            engine
                .call_signal("expenses", &job_id, "manager_approval", ValueMap::new(), c)
                .status
        };
        // Still self-approval for the starter.
        assert_eq!(signal(&person("alice", &["finance"])), 403);
        assert_eq!(signal(&person("carol", &["finance"])), 200);
        let done = engine.call_result("expenses", &job_id, &person("alice", &[]));
        assert_eq!(done.status, 200, "{}", done.body.to_json_string());
        let st = engine.get_execution_state(&job_id).unwrap();
        assert!(st.data.contains_key(JOB_ORIGIN));
    }
}
