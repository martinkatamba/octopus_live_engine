import asyncio
import json
import inspect
import re
import logging
import os
import secrets
from contextlib import asynccontextmanager
from typing import Any, AsyncIterator, Callable, Dict, List, Optional, Tuple, Type, Union
from fastapi import FastAPI, HTTPException, Request
from fastapi.responses import JSONResponse
from pydantic import BaseModel

from .adapters.inbound.rest_router import create_live_router
from .adapters.inbound.tooling_access import ToolingAuthorizer, ToolingGuard, parse_tooling
from .adapters.inbound.visualizer_html import VisualizerHtmlRenderer
from .adapters.outbound.callable_executor import CallableActivityExecutor
from .adapters.outbound.in_memory_store import InMemoryStateStore
from .adapters.outbound.store_factory import StoreFactory
from .adapters.outbound.temporal_replicator import TemporalReplicator
from .adapters.outbound.yaml_repository import YamlBlueprintRepository
from .domain.models.models import ApiEndpointConfig, ErrorHandlingConfig, ExecutionState, ExecutionStatus, GlobalExceptionHandlerConfig, WorkflowBlueprint
from .domain.ports.inbound import ILiveWorkflowUseCase, IVisualizerUseCase
from .domain.ports.outbound import IActivityExecutor, IBlueprintRepository, IStateStore
from .domain.services.middleware import (
    ApiKeyAuthMiddleware,
    CoreAuthCheck,
    AuthCheckMiddleware,
    auth_cover,
    BadRequestException,
    BearerAuthAndClaimsMiddleware,
    CorrelationIdMiddleware,
    InputValidationMiddleware,
    InvalidApiKeyException,
    InvalidClaimException,
    IpAccessDenied,
    IpWhitelistMiddleware,
    LiveMiddleware,
    MalformedJsonException,
    MissingRequiredFieldException,
    OctopusMiddlewareException,
    PayloadTooLargeException,
    PayloadValidationMiddleware,
    RateLimitExceeded,
    RateLimitMiddleware,
    RedisCacheMiddleware,
    ResponseAuditMiddleware,
    RoleAuthorizationMiddleware,
    UserNotAuthenticated,
    UserNotAuthorized,
    ValidationException,
    ValidationMiddleware,
)
from .core_backend import CorePipelineManager, CoreStateStore, core_available, engine_choice, new_core_engine
from .domain.services.job_ids import JOB_ORIGIN, new_job_id, request_origin
from .domain.services.pipeline_manager import PipelineManager
from .uploads import _store as _upload_store
from .domain.services.replication_manager import DurableReplicationManager

# FastAPI's docs pages (create_api_app serves /docs and /openapi.json; /redoc is
# FastAPI's default).
_API_DOCS_PATHS = frozenset({"/docs", "/docs/oauth2-redirect", "/openapi.json", "/redoc"})


def _middleware_declaration(cfg: Any, auth: Any) -> str:
    """How a blueprint's middleware entry is set up (D46), to tell an exact
    repeat from a declaration of its own: its type, activity, paths,
    exceptions and settings, and the blueprint's `auth`."""
    def plain(v: Any) -> Any:
        dump = getattr(v, "model_dump", None) or getattr(v, "dict", None)
        return dump() if callable(dump) else v
    return json.dumps({
        "type": getattr(cfg, "type", None),
        "activity": getattr(cfg, "activity", None),
        "is_async": getattr(cfg, "is_async", None),
        "excludes": list(getattr(cfg, "excludes", None) or []),
        "includes": list(getattr(cfg, "includes", None) or []),
        "exceptions": [plain(e) for e in (getattr(cfg, "exceptions", None) or [])],
        "config": getattr(cfg, "config", None) or {},
        "auth": auth,
    }, sort_keys=True, default=str)


def _middleware_key(name: str) -> str:
    """A middleware name as the core compares it: case-insensitive, with `_`
    and `-` ignored, so `rate_limit` and `RateLimit` are the same."""
    return str(name or "").strip().lower().replace("_", "").replace("-", "")


# The built-in middlewares' names and aliases, as the core accepts them
# (`docs/blueprint-reference.md`, "Built-in middlewares"), keyed by
# `_middleware_key`, each with the registry name of its class. Up to 4.2.0
# only the exact registry names worked, and any other name was dropped.
_BUILTIN_MIDDLEWARE_NAMES: Dict[str, str] = {
    **dict.fromkeys(["bearerauthandclaimsmiddleware", "bearerauth", "bearerauthandclaims",
                     "bearerauthmiddleware", "jwtauthmiddleware", "jwtauth"],
                    "BearerAuthAndClaimsMiddleware"),
    **dict.fromkeys(["apikeyauthmiddleware", "apikeyauth", "apikey", "apikeyauthmw"],
                    "ApiKeyAuthMiddleware"),
    **dict.fromkeys(["roleauthorizationmiddleware", "roleauthorization", "rbacmiddleware", "rbac"],
                    "RoleAuthorizationMiddleware"),
    **dict.fromkeys(["ratelimitmiddleware", "ratelimit", "ratelimiter"], "RateLimitMiddleware"),
    **dict.fromkeys(["ipwhitelistmiddleware", "ipwhitelist", "whitelistmiddleware", "ipfilter",
                     "ipfiltermiddleware"],
                    "IpWhitelistMiddleware"),
    **dict.fromkeys(["payloadvalidationmiddleware", "payloadvalidation", "badrequestmiddleware",
                     "badrequest", "validationmiddleware", "validation", "inputvalidationmiddleware",
                     "inputvalidation"],
                    "PayloadValidationMiddleware"),
    **dict.fromkeys(["correlationidmiddleware", "correlationid", "requestidmiddleware", "requestid"],
                    "CorrelationIdMiddleware"),
    **dict.fromkeys(["rediscachemiddleware", "rediscache", "cachemiddleware", "cache"],
                    "RedisCacheMiddleware"),
    **dict.fromkeys(["responseauditmiddleware", "responseaudit", "auditlogmiddleware", "auditmiddleware"],
                    "ResponseAuditMiddleware"),
}

logger = logging.getLogger(__name__)


async def _run_event_handlers(handlers: List[Callable[[], Any]]) -> None:
    """Run startup or shutdown handlers added with `@app.on_event`, sync or async."""
    for handler in list(handlers):
        result = handler()
        if inspect.isawaitable(result):
            await result


def _implied_store(store_cfg: Dict[str, Any]) -> Optional[str]:
    """The store a constructor's `sqlite_path=` / `redis_url=` / `duckdb_path=` implies."""
    for key, store in (("sqlite_path", "sqlite"), ("redis_url", "redis"), ("duckdb_path", "duckdb")):
        if store_cfg.get(key):
            return store
    return None


def _core_store_config(store_cfg: Dict[str, Any]) -> Dict[str, Any]:
    """`persistence:` settings with Python's key names, as the core reads them."""
    cfg = {k: v for k, v in store_cfg.items() if k != "temporal"}
    if cfg.get("redis_url") and not cfg.get("url"):
        cfg["url"] = cfg["redis_url"]
    return cfg


# `store:` spellings, as the core's names in `octopus_core.STORES`.
_STORE_NAMES = {
    "sqlite": "sqlite", "sqlite3": "sqlite",
    "redis": "redis", "redis_cluster": "redis",
    "postgres": "postgres", "postgresql": "postgres", "pgsql": "postgres",
    "mysql": "mysql", "mariadb": "mysql",
    "sqlserver": "sqlserver", "mssql": "sqlserver", "tsql": "sqlserver",
    "duckdb": "duckdb", "duck": "duckdb",
}

_LOGO_BADGE = re.compile(r'<div class="logo-badge"[^>]*>.*?</div>', re.DOTALL)


def _engine_badge(backend: str) -> str:
    label, title, color = (
        ("Rust core", "Jobs run on the OCTOPUS engine core (Rust)", "249, 115, 22")
        if backend == "core"
        else ("Python engine", "Jobs run on the pure-Python engine", "56, 189, 248")
    )
    return (
        f'<span id="engineBackendBadge" data-backend="{backend}" title="{title}" '
        f'style="margin-left:8px;padding:3px 8px;border-radius:6px;font-size:11px;font-weight:600;'
        f'white-space:nowrap;color:rgb({color});background:rgba({color},0.12);'
        f'border:1px solid rgba({color},0.45);">{label}</span>'
    )


class OctopusLiveEngine(ILiveWorkflowUseCase, IVisualizerUseCase):
    """Facade orchestrating Hexagonal Ports & Adapters for pure in-memory live workflow execution,
    with Zero-Import pluggable persistence (SQLite, DuckDB, Redis) and non-blocking Temporal durability.
    """

    def __init__(
        self,
        config_dir: str = "config",
        activity_executor: Optional[IActivityExecutor] = None,
        blueprint_repo: Optional[IBlueprintRepository] = None,
        state_store: Optional[Union[IStateStore, str]] = None,
        mode: str = "sync",
        persistence: Optional[Dict[str, Any]] = None,
        temporal_host: Optional[str] = None,
        temporal_namespace: Optional[str] = None,
        temporal_task_queue: Optional[str] = None,
        sqlite_path: Optional[str] = None,
        duckdb_path: Optional[str] = None,
        redis_url: Optional[str] = None,
        embedded_worker_enabled: bool = True,
        engine: Optional[str] = None,
        trusted_proxies: Optional[List[str]] = None,
        tooling: str = "local",
        tooling_authorizer: Optional[ToolingAuthorizer] = None,
        allow_api_key_in_query: bool = False,
        **kwargs: Any
    ):
        """`engine` is "auto" (the default: the Rust engine core when
        `octopus_core` is installed, else Python), "core" or "python";
        `OCTOPUS_LIVE_ENGINE` sets the default (see `core_backend`).
        `trusted_proxies` (IPs or CIDRs) are the proxies allowed to name the
        client with `X-Forwarded-For`: on the core everywhere, on the Python
        engine for the tooling rule (its middlewares believe that header from
        anyone).

        `tooling` says who may use the tooling routes (the visualizer, job
        history, status, timelines, streams, diagrams and the API docs):
        "local" (the default: this machine only, unless an API key is set,
        then the key is required), "api_key", "open" or "disabled" (404).
        `tooling_authorizer(request) -> bool` (or an awaitable), when given,
        decides instead, unless the routes are disabled.

        The API key (`create_api_app(api_key=...)`) is read from the
        `X-API-Key` header. `allow_api_key_in_query=True` also accepts
        `?api_key=`, as Go's and Rust's `AllowAPIKeyInQuery` do (D28); keys in
        URLs end up in proxy and server logs."""
        self.tooling = parse_tooling(tooling)
        self.tooling_authorizer = tooling_authorizer
        self.allow_api_key_in_query = allow_api_key_in_query
        self.trusted_proxies = list(trusted_proxies or [])
        # Read once the engine is chosen: on the core, blueprints may wait for
        # signals (D24).
        own_repo = blueprint_repo is None
        self.blueprint_repo = blueprint_repo or YamlBlueprintRepository(config_dir, load=False)
        self.activity_executor = activity_executor or CallableActivityExecutor()
        self.embedded_worker_enabled = embedded_worker_enabled

        # Configure durable store and replication
        self.mode = mode
        self.durable_store: Optional[IStateStore] = None
        self.replication_manager: Optional[DurableReplicationManager] = None

        pers_cfg = persistence or {}
        store_cfg = dict(pers_cfg)
        if sqlite_path:
            store_cfg["sqlite_path"] = sqlite_path
        if duckdb_path:
            store_cfg["duckdb_path"] = duckdb_path
        if redis_url:
            store_cfg["redis_url"] = redis_url

        use_core = False
        choice = engine_choice(engine)
        if choice != "python":
            if core_available():
                reason = self._core_unsupported(state_store, store_cfg)
            else:
                reason = "octopus_core is not installed (pip install octopus-core; it has wheels for macOS, Linux x86_64/aarch64 and Windows x64)"
            if reason:
                # Asked for by name, falling back is worth a warning.
                log = logger.warning if choice == "core" else logger.info
                log("OCTOPUS: running on the Python engine, not the core: %s", reason)
            else:
                use_core = True

        if use_core:
            # The core keeps the jobs and runs Temporal itself (D13): no Python
            # replication, no second store.
            self.state_store = None
        elif mode == "hybrid":
            # Fast-path in-memory state store for sub-millisecond API responses
            self.state_store = InMemoryStateStore()
            
            # Secondary durable store for asynchronous persistence
            resolved_store_type = state_store if isinstance(state_store, str) else store_cfg.get("store", "sqlite")
            self.durable_store = StoreFactory.create(
                store_type=resolved_store_type,
                config=store_cfg,
                **kwargs
            )

            temp_cfg = pers_cfg.get("temporal") or {} if isinstance(pers_cfg.get("temporal"), dict) else {}
            host = temporal_host or temp_cfg.get("host") or "127.0.0.1:7233"
            ns = temporal_namespace or temp_cfg.get("namespace") or "default"
            tq = temporal_task_queue or temp_cfg.get("task_queue") or "octopus-hybrid"
            temporal_rep = TemporalReplicator(host=host, namespace=ns, task_queue=tq, activity_executor=self.activity_executor)

            self.replication_manager = DurableReplicationManager(
                durable_store=self.durable_store,
                temporal_replicator=temporal_rep
            )
        else:
            if isinstance(state_store, str) or persistence or sqlite_path or duckdb_path or redis_url:
                # `sqlite_path=` (and the others) imply their store, as on the
                # core; up to 9.0.0 the Python engine kept jobs in memory then.
                self.state_store = StoreFactory.create(
                    store_type=state_store if isinstance(state_store, str) else (store_cfg.get("store") or _implied_store(store_cfg)),
                    config=store_cfg,
                    **kwargs
                )
            elif isinstance(state_store, IStateStore):
                self.state_store = state_store
            else:
                self.state_store = InMemoryStateStore()

        self.core = None
        self.engine_backend = "python"
        core_temporal = None
        if use_core:
            self.core = new_core_engine(trusted_proxies)
            self.engine_backend = "core"
            self.state_store = CoreStateStore(self.core)
            core_store = state_store if isinstance(state_store, str) else store_cfg.get("store") or _implied_store(store_cfg)
            if isinstance(state_store, IStateStore):
                # The router reads it directly; the core keeps its jobs there
                # (`use_python_store`, below).
                self.state_store = state_store
            elif core_store:
                self.core.set_state_store(str(core_store), _core_store_config(store_cfg))
            if mode == "hybrid":
                temp_cfg = pers_cfg.get("temporal") if isinstance(pers_cfg.get("temporal"), dict) else {}
                core_temporal = {
                    "host": temporal_host or temp_cfg.get("host") or "127.0.0.1:7233",
                    "namespace": temporal_namespace or temp_cfg.get("namespace") or "default",
                    "task_queue": temporal_task_queue or temp_cfg.get("task_queue") or "octopus-hybrid",
                }

        if self.core is not None:
            self.pipeline_manager = CorePipelineManager(
                self.activity_executor,
                self.core,
                temporal=core_temporal,
            )
            if isinstance(state_store, IStateStore):
                self.pipeline_manager.use_python_store(state_store)
        else:
            self.pipeline_manager = PipelineManager(
                self.activity_executor,
                self.state_store,
                replication_manager=self.replication_manager
            )
        if isinstance(self.blueprint_repo, YamlBlueprintRepository) and self.core is not None:
            # The core waits for signals (D24) and checks a wait when the
            # blueprint loads: its form, and that it has no condition.
            self.blueprint_repo.signal_waits = True
            self.blueprint_repo.engine_check = lambda bp: self.pipeline_manager.sync_blueprint(bp, force=True)
        if own_repo:
            self.blueprint_repo.load_directory(config_dir)
        self._models: Dict[str, Type[BaseModel]] = {}
        self._middlewares: List[Any] = []
        # Middleware registered as auth (D30): name to what a caller sends it.
        self._auth_middleware: Dict[str, str] = {}
        self._middleware_registry: Dict[str, Any] = {
            "BearerAuthAndClaimsMiddleware": BearerAuthAndClaimsMiddleware,
            "BearerAuthMiddleware": BearerAuthAndClaimsMiddleware,
            "ApiKeyAuthMiddleware": ApiKeyAuthMiddleware,
            "RoleAuthorizationMiddleware": RoleAuthorizationMiddleware,
            "CorrelationIdMiddleware": CorrelationIdMiddleware,
            "RateLimitMiddleware": RateLimitMiddleware,
            "IpWhitelistMiddleware": IpWhitelistMiddleware,
            "WhitelistMiddleware": IpWhitelistMiddleware,
            "IpFilterMiddleware": IpWhitelistMiddleware,
            "ResponseAuditMiddleware": ResponseAuditMiddleware,
            "RedisCacheMiddleware": RedisCacheMiddleware,
            "CacheMiddleware": RedisCacheMiddleware,
            "PayloadValidationMiddleware": PayloadValidationMiddleware,
            "BadRequestMiddleware": PayloadValidationMiddleware,
            "ValidationMiddleware": PayloadValidationMiddleware,
            "InputValidationMiddleware": PayloadValidationMiddleware,
        }

    @staticmethod
    def _core_unsupported(state_store, store_cfg) -> Optional[str]:
        """Why the core can't serve this configuration, or None: only a
        store the installed `octopus_core` was built without."""
        import octopus_core

        store_type = state_store if isinstance(state_store, str) else store_cfg.get("store") or _implied_store(store_cfg)
        kind = _STORE_NAMES.get(str(store_type or "").lower())
        # A core from before `STORES` had every store but DuckDB.
        compiled = getattr(octopus_core, "STORES", ("sqlite", "redis", "postgres", "mysql", "sqlserver"))
        if kind and kind not in compiled:
            return f"this octopus_core was built without the {kind} store"
        return None

    @classmethod
    def from_yaml(
        cls,
        yaml_file: str,
        activity_instance: Optional[Any] = None,
        **kwargs: Any
    ) -> "OctopusLiveEngine":
        """Zero-Import convenience initializer loading a blueprint YAML file with auto-configured persistence."""
        folder = os.path.dirname(yaml_file) or "."
        repo = YamlBlueprintRepository(folder, load=False)
        # Read for its settings; it loads once the engine is chosen, which
        # says whether it may wait for signals (D24).
        bp = repo._parse_file(yaml_file) if os.path.isfile(yaml_file) else None

        # Merge YAML persistence settings with kwargs
        pers_cfg = bp.persistence if bp and bp.persistence else {}
        mode = kwargs.pop("mode", bp.mode if bp else "sync")
        
        engine = cls(
            blueprint_repo=repo,
            mode=mode,
            persistence=pers_cfg,
            **kwargs
        )
        repo.load_directory(folder)
        bp = repo.load_file(yaml_file)

        if activity_instance:
            engine.register_activities(activity_instance)

        if bp and engine.replication_manager and engine.replication_manager.temporal_replicator:
            all_names = set()
            for step in bp.steps:
                all_names.add(step.id)
                if step.activity:
                    all_names.add(step.activity)
            for ep in bp.api:
                for step in ep.steps:
                    all_names.add(step.id)
                    if step.activity:
                        all_names.add(step.activity)
                    if step.condition:
                        for s in step.condition.then_steps:
                            all_names.add(s.id)
                            if s.activity:
                                all_names.add(s.activity)
                        for s in step.condition.else_steps:
                            all_names.add(s.id)
                            if s.activity:
                                all_names.add(s.activity)
            for m in bp.middlewares:
                for exc in m.exceptions:
                    if exc.activity:
                        all_names.add(exc.activity)
            engine.replication_manager.temporal_replicator.register_activity_names(list(all_names))

        return engine

    # Model Registration
    def register_model(self, name: str, model_cls: Type[BaseModel]) -> None:
        """Register a client-side Pydantic model for request/response validation and OpenAPI docs."""
        self._models[name] = model_cls

    def model(self, name: Optional[str] = None):
        """Registers the decorated Pydantic model under `name` (the class's name by
        default), for a route's `input_model` / `output_model`:

            @engine.model()
            class CartItemInput(BaseModel): ...
        """
        if isinstance(name, type):
            # Used bare: @engine.model
            self.register_model(name.__name__, name)
            return name

        def decorator(model_cls: Type[BaseModel]) -> Type[BaseModel]:
            self.register_model(name or model_cls.__name__, model_cls)
            return model_cls
        return decorator

    def get_model(self, name: str) -> Optional[Type[BaseModel]]:
        return self._models.get(name)

    # Activity Registration
    def register_activity(self, name: str, func: Callable[..., Any]) -> None:
        if isinstance(self.activity_executor, CallableActivityExecutor):
            self.activity_executor.register(name, func)
        if self.replication_manager and self.replication_manager.temporal_replicator:
            self.replication_manager.temporal_replicator.register_activity_names([name])

    def activity(self, name: Optional[str] = None):
        """Registers the decorated function as the activity `name` (the function's
        name by default). Its first parameter may be a Pydantic model and it may
        return one: see `typed_activities`."""
        if callable(name):
            # Used bare: @engine.activity
            func = name
            self.register_activity(func.__name__, func)
            return func

        def decorator(func: Callable[..., Any]):
            act_name = name or func.__name__
            self.register_activity(act_name, func)
            return func
        return decorator

    def register_blueprint(self, blueprint: WorkflowBlueprint) -> None:
        if isinstance(self.blueprint_repo, YamlBlueprintRepository):
            self.blueprint_repo.save(blueprint)

    def load_blueprints_from_directory(self, dir_path: str) -> None:
        if isinstance(self.blueprint_repo, YamlBlueprintRepository):
            self.blueprint_repo.load_directory(dir_path)

    def load_blueprint_file(self, file_path: str) -> Optional[WorkflowBlueprint]:
        if isinstance(self.blueprint_repo, YamlBlueprintRepository):
            return self.blueprint_repo.load_file(file_path)
        return None

    def register_activities(self, instance: Any) -> None:
        if isinstance(self.activity_executor, CallableActivityExecutor):
            self.activity_executor.register_instance(instance)
            if self.replication_manager and self.replication_manager.temporal_replicator:
                self.replication_manager.temporal_replicator.register_activity_names(
                    list(self.activity_executor._activities.keys())
                )

    # Inbound Use Case: ILiveWorkflowUseCase
    def set_global_exception_handler(
        self,
        activity: str,
        code: int = 500,
        message: Optional[str] = None,
        is_async: bool = False,
        include_stack_trace: bool = True,
        workflow_name: Optional[str] = None
    ) -> None:
        """Configures a fallback Global Exception Handler activity across all workflows or a specific workflow."""
        cfg = GlobalExceptionHandlerConfig(
            activity=activity,
            code=code,
            message=message,
            is_async=is_async,
            include_stack_trace=include_stack_trace
        )
        eh_cfg = ErrorHandlingConfig(global_handler=cfg)
        bps = self.blueprint_repo.list_all()
        for bp in bps:
            if workflow_name is None or bp.workflow_name == workflow_name:
                bp.error_handling = eh_cfg
                bp.global_exception_handler = cfg
        if isinstance(self.pipeline_manager, CorePipelineManager):
            self.pipeline_manager.invalidate()

    async def execute_sync(
        self,
        workflow_name: str,
        payload: Dict[str, Any],
        endpoint: Optional[ApiEndpointConfig] = None,
        route: Optional[str] = None,
        method: Optional[str] = None
    ) -> ExecutionState:
        bp = self.blueprint_repo.get(workflow_name)
        if not bp:
            raise ValueError(f"Workflow blueprint '{workflow_name}' not found")
        return await self.pipeline_manager.execute(bp, payload, endpoint=endpoint, route=route, method=method)

    async def initiate_async(
        self, workflow_name: str, payload: Dict[str, Any], route: Optional[str] = None, method: Optional[str] = None
    ) -> ExecutionState:
        """Starts the workflow in the background. `route` and `method`: where
        the request came from (`POST /initiate` passes its own), recorded on
        the job as a declared route's job records its own."""
        bp = self.blueprint_repo.get(workflow_name)
        if not bp:
            raise ValueError(f"Workflow blueprint '{workflow_name}' not found")

        if isinstance(self.pipeline_manager, CorePipelineManager):
            return await self.pipeline_manager.initiate_async(bp, payload, route=route, method=method)

        # As in the core: the run uses the job ID returned here, records the
        # same origin, and the job is stored and returned masked (decision D5).
        data = dict(payload)
        data["job_id"] = data.get("job_id") or new_job_id()
        pm = self.pipeline_manager
        # The same check as a run's (decision D32); the run this starts only
        # releases the claim. A refusal comes back as a failed, unsaved state.
        origin = request_origin(data)
        repeat = await pm.claim_job_id(bp, data["job_id"], route, method, origin)
        if repeat is not None:
            return repeat
        data[JOB_ORIGIN] = origin
        initial_state = ExecutionState(
            job_id=data["job_id"],
            workflow_name=workflow_name,
            status=ExecutionStatus.RUNNING,
            route=route,
            method=method,
            client_host=str(data.get("_client_host") or data.get("client_ip") or data.get("client_host") or "127.0.0.1"),
            data=data,
            # /initiate answers 202 Accepted, and the job records it (D29).
            status_code=202,
        )
        await pm._save(initial_state, bp)
        pm._spawn(pm.execute(bp, dict(data), route=route, method=method, answered=202, claimed=True))
        return pm._snapshot(initial_state, bp)

    # --- Waiting for a signal (decision D24): on the core only ---------------

    @property
    def signal_waits(self) -> bool:
        """Whether jobs can wait for a signal (`await_signal`, D24): on the
        core. The Python engine refuses a blueprint that waits."""
        return isinstance(self.pipeline_manager, CorePipelineManager)

    async def signal(
        self, job_id: str, name: str, data: Optional[Dict[str, Any]] = None, by: Optional[Dict[str, Any]] = None
    ) -> ExecutionState:
        """Sends the signal a waiting job needs and runs it on from the wait
        (D24); returns the job once it settles or waits again. The job gets
        `signal: {name, data, by, timed_out: false}`. `name` is the wait's
        own, or "" for whichever it is. Raises ValueError when the job isn't
        waiting, waits for another signal, or its wait's `fields` refuse the
        data ("SignalDataInvalid: ...", D37; the job keeps waiting)."""
        if not self.signal_waits:
            raise ValueError("waiting for signals (decision D24) needs the core: install octopus-core")
        return await self.pipeline_manager.signal(job_id, name, data, by)

    def _waiting_blueprint(self, workflow_name: str) -> WorkflowBlueprint:
        bp = self.blueprint_repo.get(workflow_name)
        if not bp:
            raise ValueError(f"Workflow blueprint '{workflow_name}' not found")
        if not self.signal_waits:
            raise ValueError("waiting for signals (decision D24) needs the core: install octopus-core")
        return bp

    async def paused_answer(self, workflow_name: str, job_id: str, output: Optional[Dict[str, Any]] = None):
        """The answer to a request whose job waits for a signal, as
        `(202, headers, body)` (D24)."""
        return await self.pipeline_manager.paused_answer(self._waiting_blueprint(workflow_name), job_id, output)

    async def result_answer(self, workflow_name: str, job_id: str, caller: Dict[str, Any]):
        """`GET <prefix>/result/<job_id>`'s answer, as `(status, headers, body)`."""
        return await self.pipeline_manager.result_answer(self._waiting_blueprint(workflow_name), job_id, caller)

    async def signal_answer(
        self, workflow_name: str, job_id: str, name: Optional[str], data: Dict[str, Any], caller: Dict[str, Any]
    ):
        """`POST <prefix>/signal/<job_id>`'s answer, as `(status, headers, body)`."""
        return await self.pipeline_manager.signal_answer(
            self._waiting_blueprint(workflow_name), job_id, name, data, caller
        )

    async def webhook_answer(
        self, workflow_name: str, name: str, job_id: Optional[str], headers: Dict[str, str], body: bytes
    ):
        """`POST <prefix>/webhook/<name>[/<job_id>]`'s answer, as `(status, headers, body)`."""
        return await self.pipeline_manager.webhook_answer(
            self._waiting_blueprint(workflow_name), name, job_id, headers, body
        )

    async def fail_answer(self, job_id: str, error_type: str, message: str, status_code: int = 500) -> Optional[ExecutionState]:
        """Records that a job which ran to the end was answered with a failure
        after all (the router found its answer didn't fit the route's
        `output_model`): the job reads FAILED with `status_code`, as the
        client saw it, not COMPLETED, 200 (the tutorial's issue 22)."""
        state = await self.get_execution_state(job_id)
        if state is None:
            return None
        state.status = ExecutionStatus.FAILED
        state.status_code = status_code
        state.error_code = status_code
        state.error_type = error_type
        state.error = message
        for store in (self.durable_store, self.state_store):
            if store is not None:
                await store.save_state(state)
        return state

    async def get_execution_state(self, job_id: str) -> Optional[ExecutionState]:
        if self.durable_store:
            st = await self.durable_store.get_state(job_id)
            if st is not None:
                return st
        return await self.state_store.get_state(job_id)

    async def list_execution_states(self, workflow_name: Optional[str] = None, limit: int = 100) -> List[ExecutionState]:
        if self.durable_store and hasattr(self.durable_store, "list_states"):
            return await self.durable_store.list_states(workflow_name=workflow_name, limit=limit)
        if hasattr(self.state_store, "list_states"):
            return await self.state_store.list_states(workflow_name=workflow_name, limit=limit)
        return []


    async def list_jobs(self, workflow_name: Optional[str] = None, limit: int = 100) -> Optional[List[Dict[str, Any]]]:
        """The job lists' items from the core, with the code each job was
        answered with and the step that settled it (decision D29). None on the
        Python engine, or with an `octopus_core` older than `list_jobs`."""
        if self.core is None or not hasattr(self.core, "list_jobs"):
            return None
        return await asyncio.get_running_loop().run_in_executor(None, self.core.list_jobs, workflow_name, limit)

    async def stream_events(self, job_id: str) -> AsyncIterator[Dict[str, Any]]:
        if hasattr(self.state_store, "subscribe"):
            async for ev in self.state_store.subscribe(job_id):
                yield ev

    def get_workflow_use_case(self) -> ILiveWorkflowUseCase:
        return self

    def get_visualizer_use_case(self) -> IVisualizerUseCase:
        return self

    # Inbound Use Case: IVisualizerUseCase
    def get_blueprint(self, workflow_name: str) -> Optional[WorkflowBlueprint]:
        return self.blueprint_repo.get(workflow_name)

    def workflow_of(self, method: str, path: str) -> Optional[str]:
        """The workflow whose route a request is for (D48): a declared route
        that matches the path and method, else an engine route
        (`/api/v<version>/<workflow>/...`); None when it's neither."""
        blueprints = self.list_blueprints()
        got = path.strip("/").split("/")
        for bp in blueprints:
            for ep in bp.api or []:
                want = (ep.route or "").strip("/").split("/")
                if (ep.method or "POST").upper() != method.upper() or len(want) != len(got):
                    continue
                if all((w.startswith("{") and w.endswith("}") and g) or w == g for w, g in zip(want, got)):
                    return bp.workflow_name
        if len(got) >= 3 and got[0] == "api" and got[1].startswith("v"):
            for bp in blueprints:
                if bp.workflow_name == got[2]:
                    return bp.workflow_name
        return None

    def list_blueprints(self) -> List[WorkflowBlueprint]:
        return self.blueprint_repo.list_all()

    def get_available_activities(self) -> Dict[str, Any]:
        avail: Dict[str, Any] = {}
        if isinstance(self.activity_executor, CallableActivityExecutor):
            import inspect
            for name, fn in self.activity_executor._activities.items():
                doc = inspect.getdoc(fn) or f"Live In-Memory Activity '{name}'"
                mod = getattr(fn, "__module__", "in_memory")
                cls_name = getattr(fn, "__qualname__", fn.__name__ if hasattr(fn, "__name__") else name)
                avail[name] = {
                    "name": name,
                    "class": cls_name,
                    "module": mod,
                    "file": "in_memory",
                    "doc": doc
                }
        return avail

    def visualizer_page(self, domain: str, prefix: str, domains_registry: List[Dict[str, Any]]) -> str:
        """The visualizer's HTML: the core's page on the core (D12), with a
        badge after the logo naming the engine that runs the jobs."""
        if self.core is not None:
            import octopus_core

            html = octopus_core.visualizer_html(prefix, domain, "Python")
        else:
            html = VisualizerHtmlRenderer.render_html(domain, prefix, domains_registry)
        return _LOGO_BADGE.sub(lambda m: m.group(0) + _engine_badge(self.engine_backend), html, count=1)

    def _core_diagram(self, workflow_name: str, job_id: Optional[str], endpoint_index: Optional[int],
                      route: Optional[str], method: Optional[str]) -> Dict[str, Any]:
        """The diagram from the core (D12). A Temporal workflow ID
        (`wf-<workflow>-<job>`) names its job."""
        bp = self.blueprint_repo.get(workflow_name)
        if not bp:
            return {"nodes": [], "edges": [], "workflow_name": workflow_name}
        self.pipeline_manager.sync_blueprint(bp)
        if endpoint_index is not None and 0 <= endpoint_index < len(bp.api) and not route:
            route, method = bp.api[endpoint_index].route, bp.api[endpoint_index].method
        if job_id:
            for cid in self._job_id_candidates(workflow_name, job_id):
                if self.core.get_state(cid) is not None:
                    job_id = cid
                    break
        return self.core.compile_diagram(workflow_name, job_id, route, method)

    @staticmethod
    def _job_id_candidates(workflow_name: str, job_id: str) -> List[str]:
        candidate_ids = [job_id]
        if job_id.startswith(f"wf-{workflow_name}-"):
            candidate_ids.append(job_id[len(f"wf-{workflow_name}-"):])
        elif job_id.startswith("wf-"):
            parts = job_id.split("-", 2)
            if len(parts) == 3:
                candidate_ids.append(parts[2])
        return candidate_ids

    async def compile_x6_diagram_async(
        self,
        workflow_name: str,
        job_id: Optional[str] = None,
        endpoint_index: Optional[int] = None,
        route: Optional[str] = None,
        method: Optional[str] = None
    ) -> Dict[str, Any]:
        if self.core is not None:
            # Off the loop: the core may read the job from a Python store.
            loop = asyncio.get_running_loop()
            self.pipeline_manager.bind_loop(loop)
            return await loop.run_in_executor(
                None, self._core_diagram, workflow_name, job_id, endpoint_index, route, method
            )
        bp = self.blueprint_repo.get(workflow_name)
        if not bp:
            return {"nodes": [], "edges": [], "workflow_name": workflow_name}

        state = None
        if job_id:
            candidate_ids = [job_id]
            if job_id.startswith(f"wf-{workflow_name}-"):
                candidate_ids.append(job_id[len(f"wf-{workflow_name}-"):])
            elif job_id.startswith("wf-"):
                parts = job_id.split("-", 2)
                if len(parts) == 3:
                    candidate_ids.append(parts[2])

            for cid in candidate_ids:
                state = await self.get_execution_state(cid)
                if state:
                    break

        return VisualizerHtmlRenderer.compile_x6_diagram(
            bp,
            state,
            endpoint_index=endpoint_index,
            route=route,
            method=method,
            available_activities=self.get_available_activities()
        )

    def compile_x6_diagram(
        self,
        workflow_name: str,
        job_id: Optional[str] = None,
        endpoint_index: Optional[int] = None,
        route: Optional[str] = None,
        method: Optional[str] = None
    ) -> Dict[str, Any]:
        if self.core is not None:
            return self._core_diagram(workflow_name, job_id, endpoint_index, route, method)
        bp = self.blueprint_repo.get(workflow_name)
        if not bp:
            return {"nodes": [], "edges": [], "workflow_name": workflow_name}

        state = None
        if job_id:
            candidate_ids = [job_id]
            if job_id.startswith(f"wf-{workflow_name}-"):
                candidate_ids.append(job_id[len(f"wf-{workflow_name}-"):])
            elif job_id.startswith("wf-"):
                parts = job_id.split("-", 2)
                if len(parts) == 3:
                    candidate_ids.append(parts[2])

            for cid in candidate_ids:
                if hasattr(self.state_store, "get_state_sync"):
                    state = self.state_store.get_state_sync(cid)
                if not state and self.durable_store and hasattr(self.durable_store, "get_state_sync"):
                    state = self.durable_store.get_state_sync(cid)
                if not state and hasattr(self.state_store, "_states"):
                    state = self.state_store._states.get(cid)
                if not state and hasattr(self.state_store, "_fallback_states"):
                    state = self.state_store._fallback_states.get(cid)
                if not state and self.durable_store and hasattr(self.durable_store, "_fallback_states"):
                    state = self.durable_store._fallback_states.get(cid)
                if state:
                    break

        return VisualizerHtmlRenderer.compile_x6_diagram(
            bp,
            state,
            endpoint_index=endpoint_index,
            route=route,
            method=method,
            available_activities=self.get_available_activities()
        )

    # Middleware Registration & Management
    def register_middleware(self, name_or_instance: Union[str, Any], middleware_or_factory: Optional[Any] = None,
                            auth: bool = False, credential: str = "") -> None:
        """Register a middleware implementation matching a YAML name, or register an instance directly.

        With `auth=True` the middleware authenticates callers (D30): under a
        blueprint's `auth: any` it takes part in the engine's check that
        someone authenticated. It lets a request without its credential on,
        and records the caller it accepts on `request.state.auth` (and
        `request.state.client_id` for an application or `request.state.user_id`
        for a person). `credential` is what a caller sends it, for the
        refusal ("a session cookie").
        """
        if auth and isinstance(name_or_instance, str):
            self._auth_middleware[name_or_instance] = credential
            if self.core is not None:
                self.core.register_auth_middleware(name_or_instance, credential)
        if isinstance(name_or_instance, str) and middleware_or_factory is not None:
            if hasattr(middleware_or_factory, "activity_executor") and not getattr(middleware_or_factory, "activity_executor", None):
                middleware_or_factory.activity_executor = self.activity_executor
            if hasattr(middleware_or_factory, "state_store") and not getattr(middleware_or_factory, "state_store", None):
                middleware_or_factory.state_store = self.state_store
            if hasattr(middleware_or_factory, "state_store"):
                middleware_or_factory.workflow_of = self.workflow_of
            if hasattr(middleware_or_factory, "durable_store") and not getattr(middleware_or_factory, "durable_store", None):
                middleware_or_factory.durable_store = self.durable_store
            self._middleware_registry[name_or_instance] = middleware_or_factory
        else:
            self.add_middleware(name_or_instance)

    def add_middleware(self, middleware: Any) -> None:
        """Add an active middleware instance or callable to the engine."""
        if hasattr(middleware, "activity_executor") and not getattr(middleware, "activity_executor", None):
            middleware.activity_executor = self.activity_executor
        if hasattr(middleware, "state_store") and not getattr(middleware, "state_store", None):
            middleware.state_store = self.state_store
        if hasattr(middleware, "state_store"):
            middleware.workflow_of = self.workflow_of
        if hasattr(middleware, "durable_store") and not getattr(middleware, "durable_store", None):
            middleware.durable_store = self.durable_store
        if middleware not in self._middlewares:
            self._middlewares.append(middleware)

    def use(self, middleware: Any) -> None:
        """Fluent alias for add_middleware."""
        self.add_middleware(middleware)

    def _lookup_middleware(self, name: str) -> Tuple[str, Optional[Any]]:
        """The registry name and implementation a blueprint's middleware name
        means: a name registered in code, exactly or as the core compares names,
        or else a built-in's name or alias. (name, None) when it means none."""
        if name in self._middleware_registry:
            return name, self._middleware_registry[name]
        key = _middleware_key(name)
        for registered, impl in self._middleware_registry.items():
            if _middleware_key(registered) == key:
                return registered, impl
        builtin = _BUILTIN_MIDDLEWARE_NAMES.get(key)
        if builtin is not None:
            return builtin, self._middleware_registry.get(builtin)
        return name, None

    def _resolve_middlewares(self) -> List[Any]:  # noqa: C901
        """Collects explicitly added middlewares and resolves declared middlewares from blueprints."""
        resolved: List[Any] = list(self._middlewares)
        temporal_rep = self.replication_manager.temporal_replicator if self.replication_manager else None
        # The declarations already built, by registry name (D46): an exact repeat
        # is built once, and one set up differently gets an instance of its own.
        declared: Dict[str, List[str]] = {}

        for bp in self.blueprint_repo.list_all():
            for mw_cfg in bp.middlewares:
                mw_name, factory_or_cls = self._lookup_middleware(mw_cfg.name)
                declaration = _middleware_declaration(mw_cfg, getattr(bp, "auth", None))
                # A `post-request` entry with an `activity` and no built-in or
                # registered name runs that function after each response, as
                # on the core.
                ad_hoc = factory_or_cls is None and mw_cfg.type == "post-request" and bool(mw_cfg.activity)
                # Already there: an instance with this entry's name. Matched by
                # name, not class: a hook is built as a ResponseAuditMiddleware
                # under its own name, and a real ResponseAuditMiddleware entry
                # listed after it was taken for it and dropped (the tutorial's
                # 28). The class counts only for an object without a name.
                def same_entry(m: Any) -> bool:
                    own = getattr(m, "name", None)
                    return own == mw_name if own else m.__class__.__name__ == mw_name

                already_present = bool(mw_name) and any(same_entry(m) for m in resolved)
                # Middlewares are the app's (D46): a blueprint's declaration that
                # differs from one already built is a middleware of its own, each
                # guarding its own paths. Merging their paths into one could
                # narrow it (an entry without `includes` covers every path) or
                # drop a blueprint's guard. One added in code, or registered as
                # an instance, still takes the blueprints' settings, as before.
                builds_instances = ad_hoc or isinstance(factory_or_cls, type) or (
                    callable(factory_or_cls)
                    and not isinstance(factory_or_cls, LiveMiddleware)
                    and not hasattr(factory_or_cls, "excludes")
                )
                if (already_present and builds_instances and mw_name in declared
                        and not any(same_entry(m) for m in self._middlewares)):
                    if declaration in declared[mw_name]:
                        continue
                    already_present = False
                if already_present:
                    # Update excludes/includes/exceptions on existing instance if provided in YAML
                    for m in resolved:
                        if same_entry(m):
                            if hasattr(m, "excludes") and mw_cfg.excludes:
                                m.excludes = list(set(m.excludes + mw_cfg.excludes))
                            if hasattr(m, "includes") and mw_cfg.includes:
                                m.includes = list(set(m.includes + mw_cfg.includes))
                            if hasattr(m, "exceptions") and mw_cfg.exceptions:
                                m.exceptions = list(m.exceptions + mw_cfg.exceptions)
                            if hasattr(m, "activity_executor") and not m.activity_executor:
                                m.activity_executor = self.activity_executor
                            if hasattr(m, "temporal_replicator") and not m.temporal_replicator:
                                m.temporal_replicator = temporal_rep
                            if hasattr(m, "state_store") and not m.state_store:
                                m.state_store = self.state_store
                            if hasattr(m, "state_store"):
                                m.workflow_of = self.workflow_of
                            if hasattr(m, "durable_store") and not m.durable_store:
                                m.durable_store = self.durable_store
                    continue

                declared.setdefault(mw_name, []).append(declaration)
                if ad_hoc:
                    factory_or_cls = ResponseAuditMiddleware
                if not factory_or_cls:
                    logger.warning(
                        "Middleware %r in workflow %r is neither a built-in nor registered in code; "
                        "it is ignored. Check the spelling (see the built-in middlewares in the "
                        "blueprint reference), or register it with register_middleware().",
                        mw_cfg.name, bp.workflow_name,
                    )
                    continue
                # `activity` and `async` beside the entry's name are its
                # settings too (they were dropped up to 4.2.0).
                entry_settings: Dict[str, Any] = {}
                if mw_cfg.activity:
                    entry_settings["activity"] = mw_cfg.activity
                if mw_cfg.is_async is not None:
                    entry_settings["is_async"] = mw_cfg.is_async
                if ad_hoc and mw_cfg.name:
                    entry_settings["name"] = mw_cfg.name
                if factory_or_cls:
                    if isinstance(factory_or_cls, type):
                        import inspect
                        try:
                            sig = inspect.signature(factory_or_cls.__init__)
                            has_varkw = any(p.kind == inspect.Parameter.VAR_KEYWORD for p in sig.parameters.values())
                            call_kwargs = dict(mw_cfg.config)
                            call_kwargs.update(entry_settings)
                            call_kwargs.update({
                                "excludes": mw_cfg.excludes,
                                "includes": mw_cfg.includes,
                                "exceptions": mw_cfg.exceptions,
                                "activity_executor": self.activity_executor,
                                "temporal_replicator": temporal_rep,
                                "state_store": self.state_store,
                                "durable_store": self.durable_store,
                            })
                            if not has_varkw:
                                call_kwargs = {k: v for k, v in call_kwargs.items() if k in sig.parameters}
                            inst = factory_or_cls(**call_kwargs)
                            if hasattr(inst, "state_store") and not inst.state_store:
                                inst.state_store = self.state_store
                            if hasattr(inst, "state_store"):
                                inst.workflow_of = self.workflow_of
                            if hasattr(inst, "durable_store") and not inst.durable_store:
                                inst.durable_store = self.durable_store
                            resolved.append(inst)
                        except Exception:
                            # Fallback standard instantiation
                            inst = factory_or_cls(
                                excludes=mw_cfg.excludes,
                                **mw_cfg.config
                            )
                            if hasattr(inst, "state_store") and not inst.state_store:
                                inst.state_store = self.state_store
                            if hasattr(inst, "state_store"):
                                inst.workflow_of = self.workflow_of
                            if hasattr(inst, "durable_store") and not inst.durable_store:
                                inst.durable_store = self.durable_store
                            resolved.append(inst)
                    elif isinstance(factory_or_cls, LiveMiddleware) or hasattr(factory_or_cls, "excludes"):
                        if mw_cfg.excludes:
                            factory_or_cls.excludes = list(set(getattr(factory_or_cls, "excludes", []) + mw_cfg.excludes))
                        if mw_cfg.includes:
                            factory_or_cls.includes = list(set(getattr(factory_or_cls, "includes", []) + mw_cfg.includes))
                        if mw_cfg.exceptions and hasattr(factory_or_cls, "exceptions"):
                            factory_or_cls.exceptions = list(getattr(factory_or_cls, "exceptions", []) + mw_cfg.exceptions)
                        if hasattr(factory_or_cls, "activity_executor") and not factory_or_cls.activity_executor:
                            factory_or_cls.activity_executor = self.activity_executor
                        if hasattr(factory_or_cls, "temporal_replicator") and not factory_or_cls.temporal_replicator:
                            factory_or_cls.temporal_replicator = temporal_rep
                        resolved.append(factory_or_cls)
                    elif callable(factory_or_cls):
                        import inspect
                        try:
                            sig = inspect.signature(factory_or_cls)
                            has_varkw = any(p.kind == inspect.Parameter.VAR_KEYWORD for p in sig.parameters.values())
                            call_kwargs = dict(mw_cfg.config)
                            call_kwargs.update(entry_settings)
                            call_kwargs.update({
                                "excludes": mw_cfg.excludes,
                                "includes": mw_cfg.includes,
                                "exceptions": mw_cfg.exceptions,
                                "activity_executor": self.activity_executor,
                                "temporal_replicator": temporal_rep,
                            })
                            if not has_varkw:
                                call_kwargs = {k: v for k, v in call_kwargs.items() if k in sig.parameters}
                            inst = factory_or_cls(**call_kwargs)
                            resolved.append(inst)
                        except Exception:
                            resolved.append(factory_or_cls)
                    else:
                        resolved.append(factory_or_cls)

        # Each middleware learns its blueprint's `auth` (D30); the first
        # blueprint to declare a name configures it.
        modes: Dict[str, str] = {}
        for bp in self.blueprint_repo.list_all():
            for mw_cfg in bp.middlewares:
                mw_name, _ = self._lookup_middleware(mw_cfg.name)
                modes.setdefault(mw_name, str(bp.auth or ""))
        for m in resolved:
            if isinstance(m, LiveMiddleware):
                mode = modes.get(getattr(m, "name", "")) or modes.get(m.__class__.__name__)
                if mode is not None:
                    m.auth_mode = mode
        return resolved

    def _is_auth_middleware(self, mw: Any) -> bool:
        """A built-in auth middleware, or one registered with `auth=True`."""
        if isinstance(mw, (BearerAuthAndClaimsMiddleware, ApiKeyAuthMiddleware)):
            return True
        name = getattr(mw, "name", None) or mw.__class__.__name__
        return any(name == n or _middleware_key(name) == _middleware_key(n) for n in self._auth_middleware)

    def _with_auth_check(self, resolved: List[Any]) -> List[Any]:
        """`resolved` with the core's check that someone authenticated (D30)
        after the last auth middleware, under a blueprint's `auth: any`.
        Without the core, the engine's own check does the same."""
        if self.core is None:
            return self._with_python_auth_check(resolved)
        for bp in self.blueprint_repo.list_all():
            self.pipeline_manager.sync_blueprint(bp)
        found = self.core.auth_check()
        auth_at = [i for i, m in enumerate(resolved) if self._is_auth_middleware(m)]
        if found is None or not auth_at:
            return resolved
        exceptions = [e for i in auth_at for e in (getattr(resolved[i], "exceptions", None) or [])]
        check = CoreAuthCheck(found[1], exceptions, self.activity_executor)
        check.core_engine = self.core
        self._stores_for(check)
        return resolved[:auth_at[-1] + 1] + [check] + resolved[auth_at[-1] + 1:]

    def _stores_for(self, check: Any) -> None:
        """The engine's stores, so the check's refusals (no credential, or
        two) are stored and listed like any middleware's (the tutorial's
        26); they had a job ID but no job."""
        check.state_store = self.state_store
        check.workflow_of = self.workflow_of
        check.durable_store = self.durable_store

    def _with_python_auth_check(self, resolved: List[Any]) -> List[Any]:
        auth_at = [i for i, m in enumerate(resolved) if self._is_auth_middleware(m)]
        covers, exceptions = [], []
        for i in auth_at:
            mw = resolved[i]
            cover = auth_cover(mw, self._auth_middleware)
            if cover is not None and str(getattr(mw, "auth_mode", "") or "").strip().lower() == "any":
                covers.append(cover)
                exceptions.extend(getattr(mw, "exceptions", None) or [])
        if not covers:
            return resolved
        check = AuthCheckMiddleware(covers, exceptions, self.activity_executor)
        self._stores_for(check)
        return resolved[:auth_at[-1] + 1] + [check] + resolved[auth_at[-1] + 1:]

    # FastAPI Application Factory
    def _check_route_models(self) -> None:
        """Refuses a declared route whose ``input_model`` or ``output_model``
        names no registered model. Such a route used to accept any body, or
        any answer, so a typo in a model name turned validation off (the
        tutorial's 3)."""
        for bp in self.blueprint_repo.list_all():
            for ep in bp.api:
                for key in ("input_model", "output_model"):
                    name = getattr(ep, key, None)
                    if name and name not in self._models:
                        raise ValueError(
                            f"blueprint '{bp.workflow_name}', route {ep.method} {ep.route}: {key} "
                            f"'{name}' is not registered; register it with engine.register_model"
                            f"({name!r}, ...) or @engine.model() before building the app"
                        )

    def create_api_app(self, title: str = "OCTOPUS Live Engine", api_key: Optional[str] = None) -> FastAPI:
        self._check_route_models()
        @asynccontextmanager
        async def _lifespan(app: FastAPI):
            if getattr(self, "embedded_worker_enabled", True):
                await self.start_embedded_worker()
            # FastAPI skips `@app.on_event` hooks once an app has a lifespan,
            # so run the ones callers add to the app this returns.
            await _run_event_handlers(app.router.on_startup)
            try:
                yield
            finally:
                await self.stop_embedded_worker()
                await _run_event_handlers(app.router.on_shutdown)
                # The app can outlive its shutdown (FastAPI caches its
                # routes, which hold the engine), so let go of the store's
                # files now (D41, the tutorial's 38). Off the loop: closing
                # waits for the jobs' background work (D42), whose async
                # activities run on this loop.
                await asyncio.get_running_loop().run_in_executor(None, self.close)

        app = FastAPI(
            title=title,
            description="Declarative model-driven in-memory synchronous & live workflow execution engine with interactive visualizer",
            version="1.0.0",
            docs_url="/docs",
            openapi_url="/openapi.json",
            lifespan=_lifespan,
        )

        # Wire up resolved middlewares in intuitive top-to-bottom declaration order
        resolved_middlewares = self._resolve_middlewares()
        if self.core is not None:
            for mw in resolved_middlewares:
                if isinstance(mw, LiveMiddleware):
                    mw.core_engine = self.core
        resolved_middlewares = self._with_auth_check(resolved_middlewares)
        for mw in reversed(resolved_middlewares):
            if hasattr(mw, "dispatch") and callable(getattr(mw, "dispatch")):
                app.middleware("http")(mw.dispatch)
            elif callable(mw):
                app.middleware("http")(mw)

        guard = ToolingGuard(self.tooling, self.tooling_authorizer, api_key, self.trusted_proxies, core=self.core,
                             allow_api_key_in_query=self.allow_api_key_in_query)

        @app.middleware("http")
        async def _guard_api_docs(request: Request, call_next):
            # The docs are tooling too; the router guards the rest.
            if request.url.path in _API_DOCS_PATHS:
                try:
                    await guard(request)
                except HTTPException as denied:
                    return JSONResponse({"detail": denied.detail}, status_code=denied.status_code)
            return await call_next(request)

        router = create_live_router(self, self, api_key=api_key, model_registry=self._models, tooling_guard=guard,
                                    allow_api_key_in_query=self.allow_api_key_in_query,
                                    upload_owner=self._upload_owner())
        app.include_router(router)

        # Custom OpenAPI schema generator configuring Security Schemes dynamically based on active middlewares
        from fastapi.openapi.utils import get_openapi
        from .domain.services.middleware import RouteMatcher

        def custom_openapi():
            if app.openapi_schema:
                return app.openapi_schema

            openapi_schema = get_openapi(
                title=app.title,
                version=app.version,
                description=app.description,
                routes=app.routes,
            )

            # Every auth mechanism found: a bearer middleware, an API key
            # middleware, the engine's API key. Each route lists the ones that
            # cover it: as alternatives under `auth: any`, all together under
            # `auth: all`. Up to 9.0.0 only one scheme was listed, the bearer
            # one when both were there (the tutorial's 31).
            security_schemes: Dict[str, Any] = {}
            bearer_mws = [m for m in resolved_middlewares if "Bearer" in getattr(m, "name", m.__class__.__name__)]
            api_key_mws = [m for m in resolved_middlewares if "ApiKey" in getattr(m, "name", m.__class__.__name__)]

            if bearer_mws:
                security_schemes["HTTPBearer"] = {
                    "type": "http",
                    "scheme": "bearer",
                    "bearerFormat": "JWT",
                    "description": "Enter your Bearer / JWT token (e.g. obtained via /auth/login)"
                }
            if api_key or api_key_mws:
                security_schemes["ApiKeyAuth"] = {
                    "type": "apiKey",
                    "in": "header",
                    "name": "X-API-Key",
                    "description": "Enter your API Key"
                }

            def covers(mws: List[Any], path: str) -> bool:
                return any(not RouteMatcher.should_skip(path, getattr(m, "excludes", []), getattr(m, "includes", []))
                           for m in mws)

            auth_any = any(str(getattr(m, "auth_mode", "") or "").strip().lower() == "any"
                           for m in bearer_mws + api_key_mws)

            if security_schemes:
                components = openapi_schema.setdefault("components", {})
                components["securitySchemes"] = security_schemes

                paths = openapi_schema.get("paths", {})
                for path, path_item in paths.items():
                    schemes = []
                    if bearer_mws and covers(bearer_mws, path):
                        schemes.append("HTTPBearer")
                    if api_key_mws and covers(api_key_mws, path):
                        schemes.append("ApiKeyAuth")
                    path_sec: List[Dict[str, List[str]]] = []
                    if auth_any:
                        path_sec = [{name: []} for name in schemes]
                    elif schemes:
                        path_sec = [{name: [] for name in schemes}]
                    if api_key and path != "/health":
                        # The engine's key guards every route but /health,
                        # whichever credentials the middlewares take.
                        path_sec = [dict(req, ApiKeyAuth=[]) for req in path_sec] or [{"ApiKeyAuth": []}]

                    for method_name, op in path_item.items():
                        if isinstance(op, dict):
                            op["security"] = path_sec

            app.openapi_schema = openapi_schema
            return app.openapi_schema

        app.openapi = custom_openapi
        return app

    def get_fastapi_app(self, title: str = "OCTOPUS Live Engine", version: str = "1.0.0", api_key: Optional[str] = None) -> FastAPI:
        return self.create_api_app(title=title, api_key=api_key)

    def set_embedded_worker_enabled(self, enabled: bool) -> None:
        """Configure whether the embedded Temporal worker runs alongside the API server."""
        self.embedded_worker_enabled = enabled

    def _collect_all_activity_names(self) -> List[str]:
        all_names = set()
        for bp in self.blueprint_repo.list_all():
            for step in bp.steps:
                if step.id:
                    all_names.add(step.id)
                if step.activity:
                    all_names.add(step.activity)
            for ep in bp.api:
                for step in ep.steps:
                    if step.id:
                        all_names.add(step.id)
                    if step.activity:
                        all_names.add(step.activity)
                    if step.condition:
                        for s in step.condition.then_steps:
                            if s.id:
                                all_names.add(s.id)
                            if s.activity:
                                all_names.add(s.activity)
                        for s in step.condition.else_steps:
                            if s.id:
                                all_names.add(s.id)
                            if s.activity:
                                all_names.add(s.activity)
            for m in bp.middlewares:
                if getattr(m, "activity", None):
                    all_names.add(m.activity)
                for exc in getattr(m, "exceptions", []):
                    if exc.activity:
                        all_names.add(exc.activity)
        if isinstance(self.activity_executor, CallableActivityExecutor):
            for name in self.activity_executor._activities.keys():
                all_names.add(name)
        return list(all_names)

    async def start_embedded_worker(self) -> None:
        """Starts the embedded Temporal SDK worker inside the running application event loop."""
        if self.core is not None:
            # A worker only when a blueprint uses Temporal (D13), so the core
            # needs the blueprints first; an unreachable server leaves async
            # steps running in-process.
            for bp in self.blueprint_repo.list_all():
                self.pipeline_manager.sync_blueprint(bp)
            self.pipeline_manager.bind_loop(asyncio.get_running_loop())
            try:
                await asyncio.get_running_loop().run_in_executor(None, self.core.start_worker)
            except Exception as ex:
                logger.warning("OCTOPUS: Temporal worker not started: %s", ex)
            return
        if self.replication_manager and self.replication_manager.temporal_replicator:
            all_names = self._collect_all_activity_names()
            self.replication_manager.temporal_replicator.set_activity_executor(self.activity_executor)
            self.replication_manager.temporal_replicator.register_activity_names(all_names)
            await self.replication_manager.temporal_replicator.connect()

    def close(self, wait: float = 10.0) -> bool:
        """Lets go of the job store's files (D41). On the core, a SQLite store
        closes its connection: `sqlite3` can open the file again and
        `octopus_core.sqlite_files()` no longer lists it. The engine still
        works, and opens the file again if it's used. An app from
        `create_api_app` calls it when it shuts down. On Python's own engine,
        and for a store object passed in code, it does nothing.

        It first waits up to `wait` seconds for the work still running in
        the background to finish (a 202's job, async steps, post-request
        activities), so the jobs' last writes don't open the file again
        (D42). It returns True if that work had finished; the store closes
        either way. It blocks: from async code, run it in an executor, or
        an async activity it waits for can't run.

        Once that work has finished, it also deletes the files uploaded to
        this engine's routes (D43). On Python's own engine, which doesn't
        wait, it deletes them at once."""
        close_store = getattr(self.core, "close_store", None)  # octopus-core 0.14.0
        idle = True if close_store is None else bool(close_store(wait))
        if idle:
            _upload_store.discard_owner(self._upload_owner())
        return idle

    def _upload_owner(self) -> str:
        """Whose uploaded files a route keeps (D43): this engine's, so that
        `close()` deletes them and no other engine's."""
        owner = getattr(self, "_uploads_owner", None)
        if owner is None:
            owner = self._uploads_owner = secrets.token_hex(8)
        return owner

    async def stop_embedded_worker(self) -> None:
        """Stops the embedded Temporal SDK worker."""
        if self.core is not None:
            self.core.stop_worker()
            return
        if self.replication_manager and self.replication_manager.temporal_replicator:
            await self.replication_manager.temporal_replicator.shutdown()

    async def run_worker(self) -> None:
        """Runs a dedicated standalone Temporal worker process asynchronously until cancelled."""
        if self.core is not None:
            for bp in self.blueprint_repo.list_all():
                self.pipeline_manager.sync_blueprint(bp)
            self.pipeline_manager.bind_loop(asyncio.get_running_loop())
            await asyncio.get_running_loop().run_in_executor(None, self.core.start_worker)
            print("👷 Dedicated Temporal worker started on the engine core")
            try:
                await asyncio.Event().wait()
            finally:
                self.core.stop_worker()
            return
        if not self.replication_manager or not self.replication_manager.temporal_replicator:
            raise RuntimeError("Temporal replicator is not configured on this engine.")
        all_names = self._collect_all_activity_names()
        self.replication_manager.temporal_replicator.set_activity_executor(self.activity_executor)
        self.replication_manager.temporal_replicator.register_activity_names(all_names)
        print("\n==================================================================")
        print("👷 Dedicated Standalone Temporal Worker Node Started (Python)")
        print(f"TaskQueue: {self.replication_manager.temporal_replicator.task_queue} -> Polling Temporal Server ({self.replication_manager.temporal_replicator.host})")
        print("==================================================================\n")
        await self.replication_manager.temporal_replicator.run_worker_forever()

    def start_worker(self) -> None:
        """Entrypoint to run a dedicated standalone Temporal worker node synchronously."""
        try:
            asyncio.run(self.run_worker())
        except (KeyboardInterrupt, SystemExit):
            pass

    def start_server(self, port: int = 8000, host: str = "0.0.0.0", **kwargs: Any) -> None:
        """Starts the FastAPI HTTP server with embedded worker."""
        import uvicorn
        app = self.create_api_app(**kwargs)
        uvicorn.run(app, host=host, port=port)

