"""Running octopus_live on the Rust engine core (`octopus_core`).

The core is the default whenever `octopus_core` is installed
(`pip install 'octopus-live-wire[core]'`); `OctopusLiveEngine(engine=
"python")` or `OCTOPUS_LIVE_ENGINE=python` picks the pure-Python engine.
The core runs the steps, keeps the jobs, publishes live events, makes the
built-in middlewares' checks (D11), draws the visualizer (D12) and talks to
Temporal (D13). The FastAPI router, the Pydantic models and the middleware
classes stay in Python.

- `CorePipelineManager` stands in for `PipelineManager`: same `execute()`,
  same `ExecutionState` back, failures returned rather than raised. In
  `mode: hybrid` async steps go to Temporal through the core (D13).
- `CoreStateStore` is the `IStateStore` over the core's jobs. A Python
  `IStateStore` object given to the engine keeps the core's jobs instead
  (`CorePipelineManager.use_python_store`).
- Activities stay in the engine's `activity_executor`; the core calls back
  into it for every activity, so sync and async functions, the snake_case
  alias and the `{"result": ...}` wrapping behave as before.
"""

import asyncio
import concurrent.futures
import dataclasses
import functools
import inspect
import os
import threading
from typing import Any, AsyncIterator, Dict, List, Optional

from .domain.models.models import (
    ApiEndpointConfig,
    ExecutionState,
    ExecutionStatus,
    StepExecutionTrace,
    WorkflowBlueprint,
)
from .domain.ports.outbound import IActivityExecutor, IStateStore
from .domain.services.answer_code import JOB_ID_REFUSALS

ENGINE_ENV = "OCTOPUS_LIVE_ENGINE"


def engine_choice(engine: Optional[str]) -> str:
    """"core", "python" or "auto": the `engine` argument, else the
    `OCTOPUS_LIVE_ENGINE` environment variable, else "auto" (the core when
    it is installed)."""
    choice = (engine or os.environ.get(ENGINE_ENV) or "auto").strip().lower()
    if choice not in ("auto", "python", "core"):
        raise ValueError(f"engine must be 'auto', 'python' or 'core', not {choice!r}")
    return choice


def core_available() -> bool:
    try:
        import octopus_core  # noqa: F401
    except ImportError:
        return False
    return True


def new_core_engine(trusted_proxies: Optional[List[str]] = None):
    """`trusted_proxies`: the proxies whose `X-Forwarded-For` / `X-Real-IP`
    name the client (D11); nobody else's are believed."""
    import octopus_core

    return octopus_core.Engine("", {"trusted_proxies": list(trusted_proxies or [])})


# --- Blueprints ---------------------------------------------------------------


def _clean(value: Any) -> Any:
    """`asdict` output without empty values, so the core applies its own
    defaults, and with `is_async` spelled `async` as in YAML."""
    if isinstance(value, dict):
        if "code_given" in value:
            # An exceptions entry: the core keeps an unset code as 0 (and
            # answers 400), so a code the blueprint didn't give isn't sent.
            value = dict(value)
            if not value.pop("code_given"):
                value.pop("code", None)
        out = {}
        for k, v in value.items():
            v = _clean(v)
            if v is None or v == [] or v == {}:
                continue
            out["async" if k == "is_async" else k] = v
        return out
    if isinstance(value, list):
        return [_clean(v) for v in value]
    return value


def blueprint_to_raw(bp: WorkflowBlueprint) -> Dict[str, Any]:
    """The blueprint as the YAML-shaped dict the core parses."""
    raw = dataclasses.asdict(bp)

    def strip_steps(steps):
        for st in steps or []:
            cond = st.get("condition") or {}
            # Several rules: the core reads them as the step's `conditions`
            # group; `then_steps`/`else_steps` stay under `condition`.
            rules = cond.pop("rules", None)
            match = cond.pop("match", None)
            cond.pop("rule_type", None)
            if rules:
                st["conditions"] = {"match": match or "all", "conditions": rules}
                for k in ("rule", "field", "operator", "value"):
                    cond.pop(k, None)
            strip_steps(cond.get("then_steps"))
            strip_steps(cond.get("else_steps"))

    strip_steps(raw.get("steps"))
    for ep in raw.get("api") or []:
        strip_steps(ep.get("steps"))
        # A single file's max_count is only the default: the core, as the YAML
        # reader, refuses one given without `multiple: true` (D45).
        for spec in ep.get("files") or []:
            if not spec.get("multiple"):
                spec.pop("max_count", None)
    return _clean(raw)


# --- States -------------------------------------------------------------------

_STATE_FIELDS = {f.name for f in dataclasses.fields(ExecutionState)}
_TRACE_FIELDS = {f.name for f in dataclasses.fields(StepExecutionTrace)}


def _status(value: Any) -> Any:
    try:
        return ExecutionStatus(value)
    except ValueError:
        return value


def state_from_core(d: Optional[Dict[str, Any]]) -> Optional[ExecutionState]:
    if d is None:
        return None
    fields = {k: v for k, v in d.items() if k in _STATE_FIELDS}
    fields["status"] = _status(fields.get("status", "IDLE"))
    for key in ("error_code", "status_code"):
        if fields.get(key) == 0:
            fields[key] = None
    fields["traces"] = [
        StepExecutionTrace(**{k: v for k, v in t.items() if k in _TRACE_FIELDS}) for t in d.get("traces") or []
    ]
    return ExecutionState(**fields)


def state_to_core(state: ExecutionState) -> Dict[str, Any]:
    d = dataclasses.asdict(state)
    d.pop("route_output", None)
    d["status"] = state.status.value if isinstance(state.status, ExecutionStatus) else str(state.status)
    return d


# --- Activities ---------------------------------------------------------------


class ActivityFailure(Exception):
    """An activity's exception in the core's error form,
    `[Type,Base,...:code] message`.

    The core then records the type and message apart, as the Python engine
    does, and an `exceptions` entry naming any base class matches (D14).
    Code 0 means the exception carries no HTTP status (`code` or
    `status_code`); `state_from_core` turns it back into None."""

    def __init__(self, ex: Exception):
        self.original = ex
        code = next(
            (
                c for c in (getattr(ex, "code", None), getattr(ex, "status_code", None))
                if isinstance(c, int) and not isinstance(c, bool) and 100 <= c < 600
            ),
            0,
        )
        message = getattr(ex, "message", None)
        if not isinstance(message, str):
            message = str(ex)
        types = ",".join(c.__name__ for c in type(ex).__mro__ if c is not object)
        super().__init__(f"[{types}:{code}] {message}")


class _ActivityBridge:
    """Runs the core's activity calls through the engine's executor.

    The core calls from its own threads. A plain function runs right there;
    a coroutine runs on the event loop that started the job (the server's),
    or on a private loop when that one is gone."""

    def __init__(self, executor: IActivityExecutor):
        self.executor = executor
        self.loop: Optional[asyncio.AbstractEventLoop] = None

    def _function(self, name: str):
        acts = getattr(self.executor, "_activities", None)
        if acts is None or type(self.executor).execute_activity is not _callable_execute_activity():
            return None
        return acts.get(name) or acts.get(self.executor._to_snake_case(name))

    def call(self, name: str, payload: Dict[str, Any]) -> Dict[str, Any]:
        try:
            fn = self._function(name)
            if fn is not None and not inspect.iscoroutinefunction(fn):
                result = fn(payload)
                return result if isinstance(result, dict) else {"result": result}
            # A coroutine whose step has `timeout_seconds` is cancelled when
            # the time is up (D39), as on Python's own engine; up to 10.0.0
            # it ran to its end after the step had failed. A plain function
            # can't be stopped and runs on.
            left = _time_left()
            # The core's timeout answers (504 ActivityTimeout); the cancel
            # comes just after it, so the core never sees our own timeout.
            return _wait(self.executor.execute_activity(name, payload), self.loop,
                         None if left is None else left + _CANCEL_GRACE)
        except Exception as ex:
            raise ActivityFailure(ex) from ex

    def has(self, name: str) -> bool:
        return self.executor.has_activity(name)

    def _run(self, coro):
        return _wait(coro, self.loop)


#: How long after the core's deadline a timed-out coroutine is cancelled (D39).
_CANCEL_GRACE = 0.5


def _time_left() -> Optional[float]:
    """The seconds the core gives the activity call on this thread (D39), or
    None: no `timeout_seconds`, or an `octopus_core` without the deadline."""
    import octopus_core

    left = getattr(octopus_core, "activity_time_left", None)
    return left() if left is not None else None


#: Runs a coroutine for a caller already on a running loop's thread.
_OFF_LOOP = concurrent.futures.ThreadPoolExecutor(max_workers=2, thread_name_prefix="octopus-off-loop")


async def _awaited(aw):
    return await aw


def _wait(value: Any, loop: Optional[asyncio.AbstractEventLoop], timeout: Optional[float] = None) -> Any:
    """`value`, awaited when it is awaitable: on `loop` (the server's) from
    another thread, else on a private loop. A caller on a running loop's own
    thread cannot block it, so the private loop gets a thread of its own.
    With `timeout`, the coroutine is cancelled when it runs out (D39)."""
    if not inspect.isawaitable(value):
        return value
    if loop is not None and loop.is_running() and not _on_loop_thread(loop):
        fut = asyncio.run_coroutine_threadsafe(_awaited(value), loop)
        try:
            return fut.result(timeout)
        except concurrent.futures.TimeoutError:
            fut.cancel()
            raise TimeoutError(f"cancelled after {timeout:g}s (timeout_seconds)") from None
    aw = _awaited(value) if timeout is None else asyncio.wait_for(_awaited(value), timeout)
    try:
        asyncio.get_running_loop()
    except RuntimeError:
        return asyncio.run(aw)
    return _OFF_LOOP.submit(asyncio.run, aw).result()


class _StoreBridge:
    """A Python `IStateStore` as the core calls it: state dicts in and out,
    the store's coroutines run on the server's loop (`_wait`)."""

    def __init__(self, store: IStateStore, bridge: "_ActivityBridge"):
        self.store = store
        self.bridge = bridge

    def _run(self, value: Any) -> Any:
        return _wait(value, self.bridge.loop)

    def save(self, state: Dict[str, Any]) -> None:
        self._run(self.store.save_state(state_from_core(state)))

    def get(self, job_id: str) -> Optional[Dict[str, Any]]:
        state = self._run(self.store.get_state(job_id))
        return None if state is None else state_to_core(state)

    def list(self, workflow_name: Optional[str], limit: int) -> List[Dict[str, Any]]:
        return [state_to_core(s) for s in self._run(self.store.list_states(workflow_name, limit)) or []]

    def publish(self, job_id: str, event: str, data: Any) -> None:
        self._run(self.store.publish_event(job_id, event, data))


def _callable_execute_activity():
    from .adapters.outbound.callable_executor import CallableActivityExecutor

    return CallableActivityExecutor.execute_activity


def _on_loop_thread(loop: asyncio.AbstractEventLoop) -> bool:
    try:
        return asyncio.get_running_loop() is loop
    except RuntimeError:
        return False


# --- Pipeline -----------------------------------------------------------------


class CorePipelineManager:
    """`PipelineManager` on the core."""

    def __init__(self, activity_executor: IActivityExecutor, core: Any, temporal: Optional[Dict[str, Any]] = None):
        """`temporal`: for `mode: hybrid`, the Temporal server async steps go
        to (D13); None runs them in-process."""
        self.activity_executor = activity_executor
        self.core = core
        self.temporal = temporal
        self._bridge = _ActivityBridge(activity_executor)
        core.set_activity_resolver(self._bridge.call, self._bridge.has)
        self._registered: Dict[str, int] = {}
        self._lock = threading.Lock()
        self._python_store = False

    def use_python_store(self, store: IStateStore) -> None:
        """Keeps the core's jobs in `store`, a Python `IStateStore`; a
        blueprint's `persistence:` store is then not used."""
        self.core.set_python_state_store(_StoreBridge(store, self._bridge))
        self._python_store = True
        self.invalidate()

    def bind_loop(self, loop: asyncio.AbstractEventLoop) -> None:
        """The loop the server runs on: activities and a Python store's
        coroutines called from the core's threads run there."""
        self._bridge.loop = loop

    def sync_blueprint(self, bp: WorkflowBlueprint, force: bool = False) -> None:
        """Registers `bp` with the core unless this same object already is.
        Edits made in place need `force` (`invalidate`)."""
        with self._lock:
            if not force and self._registered.get(bp.workflow_name) == id(bp):
                return
            raw = blueprint_to_raw(bp)
            persistence = dict(raw.get("persistence") or {})
            # Temporal is for `mode: hybrid` only, as with the Python engine;
            # there it takes the engine's settings unless the blueprint has its own.
            temporal = persistence.pop("temporal", None)
            if self._python_store:
                persistence = {}
            if self.temporal is not None:
                persistence["temporal"] = temporal if isinstance(temporal, dict) and temporal.get("host") else self.temporal
            if persistence.get("redis_url") and not persistence.get("url"):
                persistence["url"] = persistence["redis_url"]
            if persistence:
                raw["persistence"] = persistence
            else:
                raw.pop("persistence", None)
            self.core.register_blueprint(raw)
            self._registered[bp.workflow_name] = id(bp)

    def invalidate(self) -> None:
        with self._lock:
            self._registered.clear()

    async def execute(
        self,
        blueprint: WorkflowBlueprint,
        payload: Dict[str, Any],
        endpoint: Optional[ApiEndpointConfig] = None,
        route: Optional[str] = None,
        method: Optional[str] = None,
    ) -> ExecutionState:
        import octopus_core

        self.sync_blueprint(blueprint)
        loop = asyncio.get_running_loop()
        self._bridge.loop = loop
        index = next((i for i, ep in enumerate(blueprint.api) if ep is endpoint), None)
        req_route = route or (endpoint.route if endpoint else "") or ""
        req_method = method or (endpoint.method if endpoint else "") or ""

        def run():
            try:
                return self.core.execute(
                    blueprint.workflow_name, dict(payload), endpoint_index=index, route=req_route, method=req_method
                )
            except octopus_core.OctopusError as err:
                state = err.args[1] if len(err.args) > 1 else None
                if state is None:
                    raise
                return state

        return state_from_core(await loop.run_in_executor(None, run))

    async def initiate_async(
        self,
        blueprint: WorkflowBlueprint,
        payload: Dict[str, Any],
        route: Optional[str] = None,
        method: Optional[str] = None,
    ) -> ExecutionState:
        import octopus_core

        self.sync_blueprint(blueprint)
        loop = asyncio.get_running_loop()
        self._bridge.loop = loop

        def run():
            try:
                return state_from_core(
                    self.core.initiate_async(blueprint.workflow_name, dict(payload), route=route, method=method)
                )
            except octopus_core.OctopusError as err:
                # A repeated job ID refused (decision D32) comes back as the
                # state `execute` gives for one: failed, unsaved, nothing of the job.
                message = str(err.args[0]) if err.args else ""
                error_type, _, detail = message.partition(": ")
                if error_type not in JOB_ID_REFUSALS or not detail:
                    raise
                return ExecutionState(
                    job_id=str(payload.get("job_id") or ""),
                    workflow_name=blueprint.workflow_name,
                    status=ExecutionStatus.FAILED,
                    error=detail,
                    error_type=error_type,
                    error_code=JOB_ID_REFUSALS[error_type],
                )

        # Off the loop: the core saves the job, maybe in a Python store.
        return await loop.run_in_executor(None, run)


    # --- Waiting for a signal (decision D24) ---------------------------------
    # Answers are `(status, headers, body)`, built by the core. A signal
    # resumes the job inside the call, so activities run on the server's loop.

    async def _off_loop(self, fn, *args):
        loop = asyncio.get_running_loop()
        self._bridge.loop = loop
        return await loop.run_in_executor(None, functools.partial(fn, *args))

    async def signal(self, job_id: str, name: str, data: Optional[Dict[str, Any]] = None,
                     by: Optional[Dict[str, Any]] = None) -> ExecutionState:
        import octopus_core

        def run():
            try:
                return self.core.signal(job_id, name, data or {}, by or {})
            except octopus_core.OctopusError as err:
                state = err.args[1] if len(err.args) > 1 else None
                if state is None:
                    raise ValueError(err.args[0] if err.args else str(err)) from None
                return state

        return state_from_core(await self._off_loop(run))

    async def paused_answer(self, blueprint: WorkflowBlueprint, job_id: str, output: Optional[Dict[str, Any]]):
        self.sync_blueprint(blueprint)
        return await self._off_loop(self.core.paused_answer, blueprint.workflow_name, job_id, output)

    async def result_answer(self, blueprint: WorkflowBlueprint, job_id: str, caller: Dict[str, Any]):
        self.sync_blueprint(blueprint)
        return await self._off_loop(self.core.call_result, blueprint.workflow_name, job_id, caller)

    async def signal_answer(self, blueprint: WorkflowBlueprint, job_id: str, name: Optional[str],
                            data: Dict[str, Any], caller: Dict[str, Any]):
        self.sync_blueprint(blueprint)
        return await self._off_loop(self.core.call_signal, blueprint.workflow_name, job_id, name, data, caller)

    async def webhook_answer(self, blueprint: WorkflowBlueprint, name: str, job_id: Optional[str],
                             headers: Dict[str, str], body: bytes):
        self.sync_blueprint(blueprint)
        return await self._off_loop(self.core.call_webhook, blueprint.workflow_name, name, job_id, headers, body)


# --- State store --------------------------------------------------------------


_FINAL_EVENTS = ("workflow_completed", "workflow_failed", "workflow_rolled_back")


class CoreStateStore(IStateStore):
    """The core's jobs as an `IStateStore`."""

    def __init__(self, core: Any):
        self.core = core

    async def save_state(self, state: ExecutionState) -> None:
        self.core.save_state(state_to_core(state))

    def get_state_sync(self, job_id: str) -> Optional[ExecutionState]:
        return state_from_core(self.core.get_state(job_id))

    async def get_state(self, job_id: str) -> Optional[ExecutionState]:
        return self.get_state_sync(job_id)

    async def list_states(self, workflow_name: Optional[str] = None, limit: int = 100) -> List[ExecutionState]:
        return [state_from_core(s) for s in self.core.list_states(workflow_name, limit)]

    async def publish_event(self, job_id: str, event_type: str, data: Dict[str, Any]) -> None:
        """Events come from the core's runs; there is nothing to publish here."""

    async def subscribe(self, job_id: str) -> AsyncIterator[Dict[str, Any]]:
        sub = self.core.subscribe(job_id)
        loop = asyncio.get_running_loop()
        try:
            while True:
                ev = await loop.run_in_executor(None, sub.next, 1.0)
                if ev is None:
                    continue
                yield {"event": ev["event"], "data": ev["data"]}
                if ev["event"] in _FINAL_EVENTS:
                    break
        finally:
            sub.close()
