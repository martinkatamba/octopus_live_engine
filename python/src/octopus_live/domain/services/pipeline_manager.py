import asyncio
import collections
import copy
import dataclasses
import inspect
import logging
import time
import traceback
from datetime import datetime, timezone
from typing import Any, Dict, List, Optional, Tuple
from ..models.models import SETTLE_ACTIVITY, ApiEndpointConfig, ExecutionState, ExecutionStatus, MiddlewareExceptionConfig, StepExecutionTrace, WorkflowBlueprint, WorkflowStep
from ..ports.outbound import IActivityExecutor, IStateStore
from .condition_evaluator import ConditionEvaluator
from .answer_code import JOB_ID_REFUSALS, answer_code
from .idempotency_manager import IdempotencyManager
from .job_ids import JOB_ORIGIN, new_job_id, refusal_message, request_origin, same_caller
from .masking_service import mask_payload
from .middleware import OctopusMiddlewareException
from .saga_manager import SagaManager

logger = logging.getLogger("OctopusLive.PipelineManager")



class Compensated(Exception):
    """A `compensate` step's rollback (D34): its `reason` is the answer's
    detail and `code` (the step's `status_code`, else 500) its status. No
    `exceptions` entry or global handler maps it."""

    def __init__(self, reason: str, code: int = 500):
        super().__init__(reason)
        self.reason = reason
        self.code = code

class PipelineManager:
    """Core domain service for executing declarative workflow pipelines synchronously in-memory."""

    def __init__(
        self,
        activity_executor: IActivityExecutor,
        state_store: IStateStore,
        replication_manager: Optional[Any] = None
    ):
        self.activity_executor = activity_executor
        self.state_store = state_store
        self.replication_manager = replication_manager
        self._replays = IdempotencyManager()
        # The job IDs running here (decision D32): claimed before a run,
        # released when it ends.
        self._claims: set = set()
        # job_id|step_id -> (status, output, error, finished_at) of async steps
        self._async_outcomes: "collections.OrderedDict[str, Tuple[str, Dict[str, Any], Optional[str], str]]" = collections.OrderedDict()
        self._background: set = set()

    def _snapshot(self, state: ExecutionState, blueprint: Optional[WorkflowBlueprint]) -> ExecutionState:
        """A redacted copy of the state for storage, events and callers: it never
        shares memory with the running execution, and every field masked anywhere
        in the blueprint is hidden (decision D5). Async outcomes are applied."""
        fields, mask_val = blueprint.all_mask_fields() if blueprint else ([], "********")
        traces = []
        for t in state.traces:
            # A step's own mask_value stays on its trace (the tutorial's 17).
            step_val = blueprint.mask_value_for_step_id(t.step_id) if blueprint else mask_val
            t = dataclasses.replace(
                t,
                input_payload=mask_payload(t.input_payload, fields, step_val) or {},
                output_payload=mask_payload(t.output_payload, fields, step_val) or {},
            )
            outcome = self._async_outcomes.get(f"{state.job_id}|{t.step_id}") if t.status == "ASYNC_DISPATCHED" else None
            if outcome:
                status, output, error, finished_at = outcome
                t.status, t.error_message, t.finished_at = status, error, finished_at
                if error is None:
                    t.output_payload = mask_payload(output, fields, mask_val) or {}
            traces.append(t)
        return dataclasses.replace(
            state,
            data=mask_payload(state.data, fields, mask_val) or {},
            output_data=mask_payload(state.output_data, fields, mask_val),
            traces=traces,
            route_output=None,
        )

    def _returned(self, state: ExecutionState, blueprint: Optional[WorkflowBlueprint]) -> ExecutionState:
        """What execute hands back: masked like the stored job (decision D5),
        plus the real output for a declared route's response. Activities always
        receive the real values."""
        cp = self._snapshot(state, blueprint)
        cp.route_output = dict(state.output_data) if state.output_data is not None else None
        return cp

    async def _save(self, state: ExecutionState, blueprint: Optional[WorkflowBlueprint]) -> None:
        await self.state_store.save_state(self._snapshot(state, blueprint))

    def _spawn(self, coro) -> None:
        # Keep a reference so the task is not garbage-collected mid-flight.
        task = asyncio.create_task(coro)
        self._background.add(task)
        task.add_done_callback(self._background.discard)

    def _record_async_outcome(self, job_id: str, step_id: str, output: Optional[Dict[str, Any]], error: Optional[Exception]) -> None:
        key = f"{job_id}|{step_id}"
        status = "ASYNC_FAILED" if error is not None else "ASYNC_COMPLETED"
        self._async_outcomes[key] = (status, output or {}, str(error) if error is not None else None, datetime.now(timezone.utc).isoformat())
        self._async_outcomes.move_to_end(key)
        while len(self._async_outcomes) > 2000:
            self._async_outcomes.popitem(last=False)

    async def _run_with_retries(self, step: WorkflowStep, activity_name: str, payload: Dict[str, Any],
                                blueprint: Optional[WorkflowBlueprint] = None) -> Tuple[Optional[Dict[str, Any]], Optional[Exception], int]:
        """Runs an activity under the step's retry_policy (one attempt by
        default). Returns (output, error, attempts). An error isn't retried
        when `_retryable` says so (D35)."""
        policy = step.retry_policy or {}
        max_attempts = max(1, int(policy.get("max_attempts") or 1))
        delay = float(policy.get("initial_interval_ms") or 200) / 1000.0
        coefficient = float(policy.get("backoff_coefficient") or 2)
        coefficient = coefficient if coefficient >= 1 else 2.0
        max_delay = float(policy.get("maximum_interval_ms") or 0) / 1000.0
        attempt = 0
        while True:
            attempt += 1
            try:
                return await self._call_activity(step, activity_name, payload), None, attempt
            except Exception as ex:
                if attempt >= max_attempts or not self._retryable(ex, step, blueprint):
                    return None, ex, attempt
            await asyncio.sleep(delay)
            delay *= coefficient
            if max_delay > 0:
                delay = min(delay, max_delay)

    async def _call_activity(self, step: WorkflowStep, activity_name: str, payload: Dict[str, Any]) -> Any:
        """One attempt, bounded by the step's `timeout_seconds` when it declares
        one (decision D17). A plain function then runs in a worker thread, so
        the wait can end while it runs on; a coroutine is cancelled."""
        timeout = step.timeout_seconds or 0
        if timeout <= 0:
            return await self.activity_executor.execute_activity(activity_name, payload)
        acts = getattr(self.activity_executor, "_activities", None)
        fn = None
        if isinstance(acts, dict):
            fn = acts.get(activity_name) or acts.get(self.activity_executor._to_snake_case(activity_name))
        if fn is not None and not inspect.iscoroutinefunction(fn):
            call = asyncio.to_thread(fn, payload)
        else:
            fn = None
            call = self.activity_executor.execute_activity(activity_name, payload)
        try:
            result = await asyncio.wait_for(call, timeout)
        except asyncio.TimeoutError:
            raise ActivityTimeout(f"Activity '{activity_name}' did not finish within {timeout}s.") from None
        if fn is not None and not isinstance(result, dict):
            return {"result": result}
        return result

    async def _publish_state(self, state: ExecutionState, blueprint: Optional[WorkflowBlueprint], event: str) -> None:
        """A workflow event with the job's masked state (decision D15)."""
        snap = dataclasses.asdict(self._snapshot(state, blueprint))
        snap["status"] = state.status.value
        await self.state_store.publish_event(state.job_id, event, snap)

    @staticmethod
    def _pending_compensations(traces: List[StepExecutionTrace]) -> List[StepExecutionTrace]:
        """Traces whose compensation would run on failure: completed steps
        after the last pivot (decisions D9 and D10). A step that failed is not
        compensated."""
        last_pivot = max((i for i, t in enumerate(traces) if t.activity_name == "pivot" and t.output_payload.get("compensations_cleared")), default=-1)
        return [t for t in traces[last_pivot + 1:] if t.status == "COMPLETED" and t.input_payload.get("_compensation_activity")]

    def _mask_payload(
        self,
        payload: Optional[Dict[str, Any]],
        blueprint: Optional[WorkflowBlueprint],
        step: Optional[WorkflowStep] = None
    ) -> Optional[Dict[str, Any]]:
        if not payload:
            return payload
        if not blueprint:
            return dict(payload)
        fields, mask_val = blueprint.step_mask_config(step)
        return mask_payload(payload, fields, mask_val)

    @staticmethod
    def replay_key(workflow_name: str, route: Optional[str], method: Optional[str], job_id: str) -> str:
        """The replay cache's key: scoped by workflow and route, so a reused ID
        never replays another workflow's response (D6)."""
        return f"{workflow_name}|{(method or '').upper()}|{route or ''}|{job_id}"

    async def claim_job_id(
        self,
        blueprint: WorkflowBlueprint,
        job_id: str,
        route: Optional[str],
        method: Optional[str],
        origin: Dict[str, Any],
    ) -> Optional[ExecutionState]:
        """Checks a job ID before a run (decision D32). A new ID is claimed for
        the run, which releases it when it ends, and None comes back. An ID
        the engine already has (running here, in the replay cache, or in the
        job store) is a repeat: the first answer for the same caller sending
        the same request, else a refusal (a failed state with the refusal's
        `error_type` and `error_code`, never saved). Nothing is run or saved
        for a repeat, so a stored job is never overwritten."""
        # Claimed before the store is read, so a second request for the same
        # ID meanwhile sees it.
        claimed_now = job_id not in self._claims
        self._claims.add(job_id)
        existing = self._replays.get(self.replay_key(blueprint.workflow_name, route, method, job_id))
        if existing is None:
            try:
                existing = await self.state_store.get_state(job_id)
            except Exception:
                existing = None
        if existing is None:
            if claimed_now:
                return None
            return self._refusal(blueprint, job_id, "JobInProgress")
        if claimed_now:
            self._claims.discard(job_id)

        # Another workflow's or route's job, or one stored before D32 (no
        # origin to compare): in use, and nothing about it is shown.
        same_place = (
            existing.workflow_name == blueprint.workflow_name
            and (existing.route or "") == (route or "")
            and (existing.method or "").upper() == (method or "").upper()
        )
        first = (existing.data or {}).get(JOB_ORIGIN)
        if not same_place or not same_caller(first, origin):
            return self._refusal(blueprint, job_id, "JobIdInUse")
        if first.get("sha256") != origin.get("sha256"):
            return self._refusal(blueprint, job_id, "JobIdReused")
        if existing.status in (
            ExecutionStatus.COMPLETED, ExecutionStatus.FAILED, ExecutionStatus.ROLLED_BACK, ExecutionStatus.CANCELLED,
        ):
            # The first answer again; a failure too (D32 answer 3): the client
            # sends a new ID to try again.
            return self._returned(existing, blueprint)
        return self._refusal(blueprint, job_id, "JobInProgress")

    @staticmethod
    def _refusal(blueprint: WorkflowBlueprint, job_id: str, error_type: str) -> ExecutionState:
        return ExecutionState(
            job_id=job_id,
            workflow_name=blueprint.workflow_name,
            status=ExecutionStatus.FAILED,
            error=refusal_message(error_type, job_id),
            error_type=error_type,
            error_code=JOB_ID_REFUSALS[error_type],
        )

    async def execute(
        self,
        blueprint: WorkflowBlueprint,
        payload: Dict[str, Any],
        endpoint: Optional[ApiEndpointConfig] = None,
        route: Optional[str] = None,
        method: Optional[str] = None,
        answered: Optional[int] = None,
        claimed: bool = False,
    ) -> ExecutionState:
        """Runs a job. `answered`: the code its request was already answered
        with (202 for /initiate), else None. A job ID the engine already has
        replays or is refused (decision D32); `claimed`: it was checked and
        claimed already, as /initiate does before its run."""
        job_id = payload.get("job_id") or new_job_id()
        req_route = route or (endpoint.route if endpoint else None)
        req_method = method or (endpoint.method if endpoint else None)
        origin = request_origin(payload)
        if not claimed:
            repeat = await self.claim_job_id(blueprint, job_id, req_route, req_method, origin)
            if repeat is not None:
                return repeat
        try:
            return await self._run_job(
                blueprint, {**payload, "job_id": job_id, JOB_ORIGIN: origin}, endpoint, route, method, answered
            )
        finally:
            self._claims.discard(job_id)

    async def _run_job(
        self,
        blueprint: WorkflowBlueprint,
        payload: Dict[str, Any],
        endpoint: Optional[ApiEndpointConfig],
        route: Optional[str],
        method: Optional[str],
        answered: Optional[int],
    ) -> ExecutionState:
        job_id = payload["job_id"]
        exec_start_time = time.perf_counter()
        
        # Determine step sequence: endpoint-specific steps take precedence if present
        steps_to_run = (endpoint.steps if endpoint and endpoint.steps else blueprint.steps)
        req_route = route or (endpoint.route if endpoint else None)
        req_method = method or (endpoint.method if endpoint else None)
        client_host = str(payload.get("_client_host") or payload.get("client_ip") or payload.get("client_host") or "127.0.0.1")

        # What a repeat of this job answers (decisions D6, D32).
        replay_key = self.replay_key(blueprint.workflow_name, req_route, req_method, job_id)

        state = ExecutionState(
            job_id=job_id,
            workflow_name=blueprint.workflow_name,
            status=ExecutionStatus.RUNNING,
            route=req_route,
            method=req_method,
            total_steps=len(steps_to_run),
            data=dict(payload),
            client_host=client_host,
            started_at=datetime.now(timezone.utc).isoformat(),
            status_code=answered,
        )
        state.data["job_id"] = job_id
        await self._save(state, blueprint)
        await self._publish_state(state, blueprint, "workflow_started")

        try:
            terminated = await self._run_step_sequence(steps_to_run, state, blueprint)
            if state.status == ExecutionStatus.RUNNING:
                state.status = ExecutionStatus.COMPLETED
            state.finished_at = datetime.now(timezone.utc).isoformat()
            state.duration_ms = round((time.perf_counter() - exec_start_time) * 1000.0, 2)
            await self._publish_state(state, blueprint, "workflow_completed")
        except Exception as ex:
            logger.error("💥 Pipeline execution failed for job '%s': %s", job_id, ex, exc_info=True)
            state.status = ExecutionStatus.FAILED
            state.error_type = ex.__class__.__name__
            state.finished_at = datetime.now(timezone.utc).isoformat()
            state.duration_ms = round((time.perf_counter() - exec_start_time) * 1000.0, 2)

            # Check if any middleware or global handler declared an exception policy for this error
            # (a rollback a step asks for is its own answer, D34: nothing maps it).
            exc_cfg = None if isinstance(ex, Compensated) else self._find_blueprint_exception_config(
                blueprint, ex, state.current_step_id, steps_to_run)
            if isinstance(ex, Compensated):
                state.error = ex.reason
                state.error_code = ex.code
            elif exc_cfg:
                state.error = exc_cfg.message or getattr(ex, "message", str(ex))
                state.error_code = exc_cfg.code or getattr(ex, "code", getattr(ex, "status_code", 500 if exc_cfg.exception == "*" else 400))
                state.error_headers = {str(k): str(v) for k, v in (exc_cfg.headers or {}).items()}
                already_executed = any(t.activity_name == exc_cfg.activity for t in state.traces)
                if exc_cfg.activity and self.activity_executor and not already_executed:
                    formatted_tb = traceback.format_exc()
                    act_payload = {
                        "exception": state.error_type,
                        "error": state.error_type,
                        "error_type": state.error_type,
                        "error_message": getattr(ex, "message", str(ex)),
                        "message": state.error,
                        "status_code": state.error_code,
                        "job_id": job_id,
                        "workflow_name": blueprint.workflow_name,
                        "failing_step_id": state.current_step_id or "",
                        "route": state.route or state.data.get("route", ""),
                        "path": state.route or state.data.get("route", ""),
                        "method": state.method or state.data.get("method", "POST"),
                        "client_host": client_host,
                        "stack_trace": formatted_tb,
                        "traceback": formatted_tb,
                        "timestamp": datetime.now(timezone.utc).isoformat(),
                        "data": dict(state.data),
                    }
                    if exc_cfg.is_async:
                        self._spawn(self._run_exception_activity_safe(exc_cfg.activity, act_payload))
                        trace = StepExecutionTrace(
                            step_id=f"exc_{exc_cfg.activity.lower()}",
                            activity_name=exc_cfg.activity,
                            status="DISPATCHED_ASYNC",
                            is_async=True,
                            input_payload=self._mask_payload(act_payload, blueprint),
                            output_payload={"status": "async_dispatched"},
                            duration_ms=0.1
                        )
                        state.traces.append(trace)
                    else:
                        start_act = time.perf_counter()
                        try:
                            act_res = await self.activity_executor.execute_activity(exc_cfg.activity, act_payload)
                            dur_ms = round((time.perf_counter() - start_act) * 1000.0, 3)
                            trace = StepExecutionTrace(
                                step_id=f"exc_{exc_cfg.activity.lower()}",
                                activity_name=exc_cfg.activity,
                                status="COMPLETED",
                                is_async=False,
                                input_payload=self._mask_payload(act_payload, blueprint),
                                output_payload=self._mask_payload(act_res if isinstance(act_res, dict) else {"result": act_res}, blueprint),
                                duration_ms=dur_ms
                            )
                            state.traces.append(trace)
                        except Exception as act_err:
                            logger.warning("Exception activity '%s' execution failed: %s", exc_cfg.activity, act_err)
            else:
                state.error = getattr(ex, "message", str(ex))
                state.error_code = getattr(ex, "code", getattr(ex, "status_code", None))

            pending = self._pending_compensations(state.traces)
            if pending:
                if blueprint.compensation_mode == "async":
                    logger.info("⚡ Dispatching asynchronous Saga rollback in background...")
                    self._spawn(SagaManager.rollback(pending, self.activity_executor, dict(state.data)))
                    state.status = ExecutionStatus.ROLLED_BACK
                    await self._publish_state(state, blueprint, "workflow_rolled_back")
                else:
                    state.data = await SagaManager.rollback(pending, self.activity_executor, state.data, state.traces)
                    state.status = ExecutionStatus.ROLLED_BACK
                    await self._publish_state(state, blueprint, "workflow_rolled_back")
            else:
                await self._publish_state(state, blueprint, "workflow_failed")

        if state.status_code is None and endpoint is not None:
            # The code the route's request answers with (decision D29).
            state.status_code = answer_code(state, endpoint.status_code or 200)
        if state.status == ExecutionStatus.COMPLETED:
            # What a repeat answers with: the data (/execute) and the output
            # (declared routes); not the traces.
            self._replays.put(replay_key, dataclasses.replace(state, data=dict(state.data), output_data=dict(state.output_data) if state.output_data is not None else None, traces=[]))
        await self._save(state, blueprint)

        # Trigger non-blocking asynchronous durable replication (Temporal, DuckDB, Redis, SQLite)
        if self.replication_manager:
            self.replication_manager.dispatch_replication(self._snapshot(state, blueprint))

        return self._returned(state, blueprint)


    @staticmethod
    def _settle_output(step: WorkflowStep) -> Dict[str, Any]:
        out: Dict[str, Any] = {"settled": True, "reason": step.reason or "Workflow settled gracefully"}
        if step.status_code is not None:
            # The code a declared route answers with (decision D29).
            out["status_code"] = step.status_code
        return out

    async def _run_step_sequence(self, steps: List[WorkflowStep], state: ExecutionState, blueprint: WorkflowBlueprint) -> bool:
        idx = 0
        jump_target: Optional[str] = None

        while idx < len(steps):
            step = steps[idx]

            # Handle named jumps
            if jump_target:
                if step.id == jump_target:
                    jump_target = None
                else:
                    idx += 1
                    continue

            state.current_step_id = step.id
            state.current_index = idx + 1
            await self._save(state, blueprint)

            # Pre-execution delay
            if step.delay_seconds > 0:
                await asyncio.sleep(step.delay_seconds)

            # Early termination / settlement
            if step.terminate or step.settle:
                trace = StepExecutionTrace(
                    step_id=step.id,
                    activity_name=SETTLE_ACTIVITY,
                    status="COMPLETED",
                    output_payload=self._settle_output(step),
                )
                state.traces.append(trace)
                state.status = ExecutionStatus.COMPLETED
                return True

            # Declarative compensation trigger
            if step.compensate or step.rollback or step.trigger_compensation:
                logger.warning("Declarative compensation triggered at step '%s'", step.id)
                raise Compensated(step.reason or f"Declarative compensation triggered at step '{step.id}'",
                                  step.status_code or 500)

            # 1. Condition evaluation & Branching
            deferred_branch: Optional[List[WorkflowStep]] = None
            if step.condition:
                eval_start = time.perf_counter()
                cond_details = ConditionEvaluator.evaluate_detailed(step.condition, state.data)
                cond_result = cond_details["matched"]
                eval_duration = round((time.perf_counter() - eval_start) * 1000.0, 3)

                # The verdict is traced when it decides a step with no work
                # of its own, or skips one that has (decision D20).
                runs_work = bool(step.activity or step.loop or step.for_each)
                skipped = runs_work and not cond_result
                if not runs_work or skipped:
                    branch_steps = step.condition.then_steps if cond_result else step.condition.else_steps
                    then_first_step = step.condition.then_steps[0].id if (step.condition.then_steps and hasattr(step.condition.then_steps[0], 'id')) else "then_steps"
                    else_first_step = step.condition.else_steps[0].id if (step.condition.else_steps and hasattr(step.condition.else_steps[0], 'id')) else "else_steps"
                    branch_taken = then_first_step if cond_result else else_first_step
                    verdict = {"result": cond_result, "branch": ("then" if cond_result else "else") if branch_steps else "skip"}
                    if skipped:
                        verdict["skipped"] = True

                    trace = StepExecutionTrace(
                        step_id=step.id,
                        activity_name="condition",
                        status="COMPLETED",
                        input_payload=self._mask_payload(ConditionEvaluator.condition_fields(step.condition, state.data), blueprint, step) or {},
                        output_payload=self._mask_payload({
                            **verdict,
                            "condition_matched": cond_result,
                            "outcome": "TRUE (Match)" if cond_result else "FALSE (Else)",
                            "branch_taken": branch_taken,
                            "evaluated_rules": cond_details.get("rules", []),
                            "evaluation_details": cond_details
                        }, blueprint, step) or {},
                        duration_ms=eval_duration
                    )
                    state.traces.append(trace)

                if cond_result:
                    if step.condition.then_steps and runs_work:
                        # The step's own work runs first, then the branch
                        # (decision D21).
                        deferred_branch = step.condition.then_steps
                    elif step.condition.then_steps:
                        terminated = await self._run_step_sequence(step.condition.then_steps, state, blueprint)
                        if terminated:
                            return True
                else:
                    if step.condition.else_steps:
                        terminated = await self._run_step_sequence(step.condition.else_steps, state, blueprint)
                        if terminated:
                            return True
                    idx += 1
                    continue

            # 2. Loop handling
            if step.loop or step.for_each:
                await self._execute_loop_step(step, state, blueprint)
                if deferred_branch and await self._run_step_sequence(deferred_branch, state, blueprint):
                    return True
                idx += 1
                continue

            # 3. Activity Execution (Sync or Async background)
            if step.activity:
                if step.is_async:
                    await self._dispatch_async_activity(step, state, blueprint)
                else:
                    await self._execute_activity_step(step, state, blueprint, idx)

            # A pivot is the point of no return: once it has run, earlier steps
            # are no longer compensated if a later step fails (decision D9).
            if step.pivot and self._pending_compensations(state.traces):
                state.traces.append(StepExecutionTrace(
                    step_id=f"{step.id}.pivot",
                    activity_name="pivot",
                    output_payload={"compensations_cleared": True}
                ))

            if deferred_branch and await self._run_step_sequence(deferred_branch, state, blueprint):
                return True

            # 4. Jump instructions
            if step.jump_to_step_index is not None and 0 <= step.jump_to_step_index < len(steps):
                idx = step.jump_to_step_index
                continue

            if step.rewind_to_step_index is not None and 0 <= step.rewind_to_step_index < len(steps):
                idx = step.rewind_to_step_index
                continue

            if step.jump_to:
                jump_target = step.jump_to
                target_idx = next((i for i, s in enumerate(steps) if s.id == jump_target), None)
                if target_idx is not None and target_idx <= idx:
                    idx = target_idx
                    jump_target = None
                    continue

            idx += 1

        return False

    async def _execute_activity_step(self, step: WorkflowStep, state: ExecutionState, blueprint: Optional[WorkflowBlueprint] = None, index: int = 0) -> None:
        activity_name = step.activity
        if not activity_name:
            return

        start_time = time.perf_counter()
        trace_input = dict(state.data)
        if step.compensation:
            trace_input["_compensation_activity"] = step.compensation

        trace = StepExecutionTrace(
            step_id=step.id,
            activity_name=activity_name,
            input_payload=self._mask_payload(trace_input, blueprint, step) or {},
            started_at=datetime.now(timezone.utc).isoformat()
        )

        await self.state_store.publish_event(state.job_id, "step_started", {
            "step_id": step.id,
            "activity": activity_name,
            "index": index,
            "total_steps": state.total_steps,
        })
        output, ex, trace.attempts = await self._run_with_retries(step, activity_name, state.data, blueprint)
        trace.duration_ms = round((time.perf_counter() - start_time) * 1000.0, 2)
        trace.finished_at = datetime.now(timezone.utc).isoformat()

        if ex is None:
            raw_out = output if isinstance(output, dict) else {"result": output}
            trace.output_payload = self._mask_payload(raw_out, blueprint, step) or {}
            trace.status = "COMPLETED"

            if isinstance(output, dict):
                state.data.update(output)

            if step.is_output or state.output_data is None:
                state.output_data = raw_out

            state.traces.append(trace)
            await self.state_store.publish_event(state.job_id, "step_completed", dataclasses.asdict(trace))
            return

        trace.status = "FAILED"
        trace.error_message = str(ex)
        state.traces.append(trace)

        # A declared step-level handler runs here, and leaves a trace so the
        # workflow-level handling in execute() does not run it again.
        matching_cfg = next((ec for ec in step.exceptions or [] if exception_matches(ec, ex)), None)
        if matching_cfg and matching_cfg.activity:
            exc_name = ex.__class__.__name__
            exc_payload = {
                "exception": exc_name,
                "error": exc_name,
                "message": matching_cfg.message or str(ex),
                "status_code": matching_cfg.code or 400,
                "step_id": step.id,
                "failed_activity": activity_name,
                "job_id": state.job_id,
                "input_data": dict(state.data)
            }
            exc_trace = StepExecutionTrace(
                step_id=f"exc_{matching_cfg.activity.lower()}",
                activity_name=matching_cfg.activity,
                input_payload=self._mask_payload(exc_payload, blueprint, step) or {},
            )
            if matching_cfg.is_async:
                exc_trace.status, exc_trace.is_async = "DISPATCHED_ASYNC", True
                exc_trace.output_payload = {"status": "async_dispatched"}
                self._spawn(self._run_exception_activity_safe(matching_cfg.activity, exc_payload))
            else:
                exc_start = time.perf_counter()
                try:
                    exc_out = await self.activity_executor.execute_activity(matching_cfg.activity, exc_payload)
                    exc_trace.output_payload = self._mask_payload(exc_out if isinstance(exc_out, dict) else {"result": exc_out}, blueprint, step) or {}
                except Exception as act_err:
                    exc_trace.status, exc_trace.error_message = "FAILED", str(act_err)
                    logger.error("Sync exception handler activity '%s' failed: %s", matching_cfg.activity, act_err)
                exc_trace.duration_ms = round((time.perf_counter() - exc_start) * 1000.0, 2)
                exc_trace.finished_at = datetime.now(timezone.utc).isoformat()
            state.traces.append(exc_trace)
        raise ex

    @staticmethod
    def _async_payload(step: WorkflowStep, data: Dict[str, Any], blueprint: Optional[WorkflowBlueprint]) -> Dict[str, Any]:
        """What a background step gets, as in the core: only the fields in
        its `input` (plus `job_id`), else all the data except the fields
        masked anywhere in the blueprint, also as `_injected_<field>`; such a
        field deeper in the data is masked (D25)."""
        if step.input:
            out = {k: data[k] for k in step.input if k in data}
            if "job_id" in data:
                out["job_id"] = data["job_id"]
            return out
        fields, mask_value = blueprint.all_mask_fields() if blueprint else ([], "********")
        sensitive = {f.lower() for f in fields}
        out = {}
        for k, v in data.items():
            stripped = k[len("_injected_"):] if k.startswith("_injected_") else k
            if k.lower() not in sensitive and stripped.lower() not in sensitive:
                out[k] = v
        return mask_payload(out, fields, mask_value) if fields else out

    async def _dispatch_async_activity(self, step: WorkflowStep, state: ExecutionState, blueprint: Optional[WorkflowBlueprint] = None) -> None:
        activity_name = step.activity
        if not activity_name:
            return

        payload_copy = self._async_payload(step, state.data, blueprint)
        trace = StepExecutionTrace(
            step_id=step.id,
            activity_name=activity_name,
            input_payload=self._mask_payload(dict(payload_copy), blueprint, step) or {},
            status="ASYNC_DISPATCHED",
            is_async=True,
            started_at=datetime.now(timezone.utc).isoformat(),
            finished_at=datetime.now(timezone.utc).isoformat(),
            output_payload=self._mask_payload({"async_dispatched": True}, blueprint, step) or {"async_dispatched": True}
        )
        state.traces.append(trace)

        # Dispatch without awaiting; the stored job records the outcome as
        # ASYNC_COMPLETED or ASYNC_FAILED (decision D7).
        async def _run_bg():
            output, bg_err, _ = await self._run_with_retries(step, activity_name, payload_copy, blueprint)
            if bg_err is not None:
                logger.error("Async background activity '%s' failed: %s", activity_name, bg_err)
            self._record_async_outcome(state.job_id, step.id, output, bg_err)
            await self._save(state, blueprint)

        self._spawn(_run_bg())
        logger.info("🚀 Dispatched async non-blocking activity '%s' for step '%s'", activity_name, step.id)

    async def _execute_loop_step(self, step: WorkflowStep, state: ExecutionState, blueprint: Optional[WorkflowBlueprint] = None) -> None:
        loop_cfg = step.loop or step.for_each or {}
        items_field = loop_cfg.get("items_field") or loop_cfg.get("items") or loop_cfg.get("collection")
        items = []
        if isinstance(items_field, str) and items_field in state.data:
            val = state.data[items_field]
            if isinstance(val, list):
                items = val
        elif isinstance(items_field, list):
            items = items_field
        elif isinstance(loop_cfg.get("count"), int):
            items = list(range(loop_cfg["count"]))

        max_iter = loop_cfg.get("max_iterations", 100)
        continue_on_error = bool(loop_cfg.get("continue_on_error"))
        item_var_name = loop_cfg.get("item_variable") or "item"
        logger.info("🔁 Executing loop step '%s' over %d items", step.id, len(items))
        # `collect` names a data field for the per-item outcomes (D22).
        collect_field = loop_cfg.get("collect")
        collect_field = collect_field.strip() if isinstance(collect_field, str) else ""
        succeeded: List[Dict[str, Any]] = []
        failed: List[Dict[str, Any]] = []

        def write_collected() -> None:
            if collect_field:
                state.data[collect_field] = {
                    "total": len(succeeded) + len(failed),
                    "succeeded": list(succeeded),
                    "failed": list(failed),
                }

        loop_results = []
        failures: List[str] = []

        for i, item in enumerate(items[:max_iter]):
            item_payload = dict(state.data)
            item_payload["_item"] = item
            item_payload["_index"] = i
            item_payload[item_var_name] = item

            if step.activity:
                # Each item under the step's retry_policy and timeout_seconds,
                # as the core, Go and Java run it (up to 9.0.0 Python called
                # the activity once, with no time limit).
                res, item_err, _ = await self._run_with_retries(step, step.activity, item_payload, blueprint)
                try:
                    if item_err is not None:
                        raise item_err
                except Exception as ex:
                    # An item failure fails the step unless the loop sets
                    # continue_on_error (decision D19).
                    failures.append(f"item {i}: {ex}")
                    failed.append({"index": i, "item": item, "error": str(ex)})
                    if not continue_on_error:
                        write_collected()
                        state.traces.append(StepExecutionTrace(
                            step_id=step.id,
                            activity_name=step.activity,
                            status="FAILED",
                            input_payload=self._mask_payload(item_payload, blueprint, step) or {},
                            error_message=str(ex),
                        ))
                        raise
                    loop_results.append({"_error": str(ex), "_index": i})
                    continue
                loop_results.append(res)
                succeeded.append({"index": i, "item": item, "output": copy.deepcopy(res)})
                if isinstance(res, dict):
                    state.data.update(res)

        state.data[f"{step.id}_results"] = loop_results
        write_collected()
        trace = StepExecutionTrace(
            step_id=step.id,
            activity_name=step.activity or "loop",
            status="COMPLETED",
            input_payload=self._mask_payload(dict(state.data), blueprint, step) or {},
            output_payload=self._mask_payload({"iterations": len(loop_results), "results": loop_results, "failures": failures}, blueprint, step) or {}
        )
        if step.compensation:
            # A loop step is compensated like any other (the tutorial's 24).
            trace.input_payload["_compensation_activity"] = step.compensation
        state.traces.append(trace)

    def _find_blueprint_exception_config(self, blueprint: WorkflowBlueprint, exc: Exception, failing_step_id: Optional[str] = None, steps_run: Optional[List[WorkflowStep]] = None, catch_alls: bool = True) -> Optional[MiddlewareExceptionConfig]:
        """The entry that answers an error: the step's named entries, its
        catch-all, the middlewares' named entries, their catch-all, then the
        global handler. With `catch_alls` false, only the named entries
        (D35's retry rule, which a catch-all doesn't change). A catch-all
        (`*`, `exception`, `error`) is never named: `exception` used to match
        every error by its base class, `error` by message, and `*` never."""
        def named(ec: MiddlewareExceptionConfig) -> bool:
            return not _is_catch_all(ec.exception) and exception_matches(ec, exc)

        # 1. The failing step's own exceptions, as the core does: not another
        # step's, nor another route's (up to 4.1.0 every step's counted).
        # Its named entries, then its catch-all (D36; the tutorial's 37).
        failing_step = self._find_step(steps_run or [], failing_step_id)
        if failing_step is not None:
            for ec in failing_step.exceptions or []:
                if named(ec):
                    return ec
            if catch_alls:
                for ec in failing_step.exceptions or []:
                    if _is_catch_all(ec.exception):
                        return ec

        # 2. Declared middlewares
        for mw in blueprint.middlewares:
            for ec in mw.exceptions:
                if named(ec):
                    return ec
        if not catch_alls:
            return None

        # 3. A middleware's catch-all (`error` too, as the core's)
        for mw in blueprint.middlewares:
            for ec in mw.exceptions:
                if _is_catch_all(ec.exception):
                    return ec

        # 3. Global Exception Handler (Declarative Blueprint safety net)
        gh = None
        if blueprint.error_handling and blueprint.error_handling.global_handler:
            gh = blueprint.error_handling.global_handler
        elif blueprint.global_exception_handler:
            gh = blueprint.global_exception_handler

        if gh and gh.activity:
            return MiddlewareExceptionConfig(
                exception="*",
                code=gh.code or 500,
                message=gh.message,
                activity=gh.activity,
                is_async=gh.is_async,
                headers=gh.headers
            )

        return None

    def _retryable(self, exc: Exception, step: WorkflowStep, blueprint: Optional[WorkflowBlueprint]) -> bool:
        """Whether a failed attempt is tried again (D35): not when the error
        carries a 4xx code of its own (a validation or authorization error),
        nor when an `exceptions` entry that names its type (the step's, then
        a middleware's; not a catch-all or the global handler) gives it a 4xx
        `code`. Before D35 that entry's code didn't count, so a declined card
        was charged `max_attempts` times before it answered 402 (the
        tutorial's 8)."""
        if not _retryable(exc):
            return False
        if blueprint is None:
            return True
        ec = self._find_blueprint_exception_config(blueprint, exc, step.id, [step], catch_alls=False)
        if ec is None or not ec.code_given:
            return True
        return not (isinstance(ec.code, int) and 400 <= ec.code < 500)

    @classmethod
    def _find_step(cls, steps: List[WorkflowStep], step_id: Optional[str]) -> Optional[WorkflowStep]:
        """The step with this id among these steps and their branches."""
        if not step_id:
            return None
        for st in steps:
            if st.id == step_id:
                return st
            if st.condition:
                found = cls._find_step(st.condition.then_steps, step_id) or cls._find_step(st.condition.else_steps, step_id)
                if found is not None:
                    return found
        return None

    async def _run_exception_activity_safe(self, activity_name: str, payload: Dict[str, Any]) -> None:
        try:
            await self.activity_executor.execute_activity(activity_name, payload)
        except Exception as act_err:
            logger.warning("Background exception activity '%s' execution failed: %s", activity_name, act_err)



def exception_matches(ec: MiddlewareExceptionConfig, exc: Exception) -> bool:
    """An exceptions entry matches the error's type name (or a base class's)
    or a case-insensitive substring of its message (decision D8)."""
    name = (ec.exception or "").strip()
    if not name:
        return False
    if any(base.__name__.lower() == name.lower() for base in type(exc).__mro__):
        return True
    return name.lower() in str(exc).lower()


class ActivityTimeout(OctopusMiddlewareException):
    """An activity ran past its step's `timeout_seconds` (decision D17)."""
    default_code = 504
    default_message = "Activity timed out"


def _is_catch_all(exception: Optional[str]) -> bool:
    """`*`, `exception` and `error` match every error, as the core's do."""
    name = (exception or "").strip().lower()
    return name in ("*", "exception", "error")


def _retryable(exc: Exception) -> bool:
    """Client errors (a 4xx code of the error's own) are not retried."""
    code = getattr(exc, "code", None) or getattr(exc, "status_code", None)
    return not (isinstance(code, int) and 400 <= code < 500)
