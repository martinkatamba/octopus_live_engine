import asyncio
import hmac
import json
import logging
import time

logger = logging.getLogger(__name__)
from typing import Any, Dict, List, Optional, Type
from fastapi import APIRouter, Depends, Header, HTTPException, Query, Request, Response
from fastapi.encoders import jsonable_encoder
from fastapi.responses import HTMLResponse, JSONResponse, StreamingResponse
from pydantic import BaseModel, ValidationError
from starlette.datastructures import UploadFile as StarletteUploadFile

from ...domain.models.models import ApiEndpointConfig, BaseWorkflowPayload, ExecutionState, ExecutionStatus, WorkflowBlueprint
from ...domain.ports.inbound import ILiveWorkflowUseCase, IVisualizerUseCase
from ...domain.services.answer_code import compensation_failed, error_status_code, failure_code, is_job_id_refusal, settled_by as settle_trace
from ...domain.services.job_ids import UPLOADS, new_job_id
from ...uploads import TooLarge, _store as upload_store, type_allowed
from .tooling_access import ToolingGuard, presented_api_key
from .visualizer_html import VisualizerHtmlRenderer


def create_live_router(
    workflow_use_case: ILiveWorkflowUseCase,
    visualizer_use_case: IVisualizerUseCase,
    api_key: Optional[str] = None,
    model_registry: Optional[Dict[str, Type[BaseModel]]] = None,
    tooling_guard: Optional[ToolingGuard] = None,
    allow_api_key_in_query: bool = False,
    upload_owner: str = "",
) -> APIRouter:
    """`tooling_guard` decides who may use the tooling routes (the visualizer,
    history, status, timelines, streams and diagrams); by default, this machine
    only, or the API key when one is set. `upload_owner` names whose uploaded
    files these routes keep (D43): the engine's, which `close()` deletes."""
    router = APIRouter()
    models = model_registry or {}

    def check_auth(request: Request):
        # With an API key set, a request must carry exactly that key: X-API-Key,
        # or ?api_key= when allowed (D28). There are no built-in keys.
        if api_key:
            req_key = presented_api_key(request, allow_api_key_in_query)
            if not hmac.compare_digest(req_key.encode("utf-8"), api_key.encode("utf-8")):
                raise HTTPException(status_code=401, detail="Unauthorized API Key")

    def extract_or_create_job_id(request: Request, body: Optional[Dict[str, Any]] = None) -> str:
        """The client's job ID (decision D32): `X-Job-ID`, then the body's
        `job_id`, else a new one. Never a tracing header (`X-Request-ID`,
        `X-Correlation-ID`) or `?job_id=`, so `body` is the JSON body alone,
        before query or path parameters are merged in."""
        job_id = request.headers.get("X-Job-ID")
        if not job_id and isinstance(body, dict):
            job_id = body.get("job_id")
        return str(job_id) if job_id else new_job_id()

    def failed_answer(state: ExecutionState, duration_ms: float) -> JSONResponse:
        """A failed or rolled-back job's answer, as the reference documents it
        and the core answers: `{"error", "detail", "status_code", "job_id",
        "status"}` (the tutorial's issue 2; up to 9.0.0 it was `{"detail"}`).
        It carries the headers of the `exceptions` entry or global handler
        that mapped the failure (issue 1), under the job's own."""
        code = state.status_code or failure_code(state)
        headers = dict(state.error_headers or {})
        headers.update({
            "X-Job-ID": state.job_id,
            "X-Execution-Status": state.status.value,
            "X-Execution-Duration-Ms": str(duration_ms),
        })
        body = {
            "error": state.error_type or "WorkflowExecutionError",
            "detail": state.error or "Workflow execution failed",
            "status_code": code,
            "job_id": state.job_id,
            "status": state.status.value,
        }
        if compensation_failed(state):
            # D34: a compensation failed while the job rolled back.
            body["compensation_failed"] = True
        return JSONResponse(body, status_code=code, headers=headers)

    async def checked_output(state, out_payload, out_model_cls, model_name, headers, duration_ms):
        """A declared route's answer, checked against its `output_model`. An
        answer that doesn't fit fails the job that ran (it's recorded FAILED,
        500, not COMPLETED, 200: the tutorial's issue 22), and the client gets
        a plain 500 with that job's ID. Never the data that failed, nor the
        validation errors, which quote it (issue 25)."""
        if not out_model_cls:
            return out_payload
        try:
            if hasattr(out_model_cls, "model_validate"):
                return out_model_cls.model_validate(out_payload)
            if hasattr(out_model_cls, "parse_obj"):
                return out_model_cls.parse_obj(out_payload)
            return out_model_cls(**out_payload)
        except Exception as err:
            # Where and why, never the values.
            errors = err.errors(include_input=False, include_url=False) if hasattr(err, "errors") else None
            where = "; ".join(
                f"{'.'.join(str(p) for p in e.get('loc', ()))}: {e.get('msg')}" for e in (errors or [])
            ) or type(err).__name__
            logger.warning("Job %s: the answer doesn't fit output_model %s (%s)", state.job_id, model_name, where)
            message = f"The answer doesn't fit the route's output_model ({model_name})"
            await workflow_use_case.fail_answer(state.job_id, "OutputModelError", message, 500)
            raise HTTPException(
                status_code=500,
                detail="Internal Server Error",
                headers={
                    "X-Job-ID": state.job_id,
                    "X-Execution-Status": ExecutionStatus.FAILED.value,
                    "X-Execution-Duration-Ms": str(duration_ms),
                },
            )

    def job_id_refused(state: ExecutionState) -> Optional[JSONResponse]:
        """A repeated job ID refused (decision D32): 409 or 422, nothing of
        the job and no execution status."""
        if not is_job_id_refusal(state):
            return None
        return JSONResponse(
            {
                "error": state.error_type,
                "detail": state.error,
                "status_code": state.error_code,
                "job_id": state.job_id,
                "status": None,
            },
            status_code=state.error_code,
            headers={"X-Job-ID": state.job_id},
        )

    guard = tooling_guard or ToolingGuard(api_key=api_key, allow_api_key_in_query=allow_api_key_in_query)
    tooling = [Depends(guard)]

    def extract_client_host(request: Request) -> str:
        # The TCP peer; X-Forwarded-For / X-Real-IP only from a trusted proxy.
        return guard.client_ip(request)

    def public_data(data: Optional[Dict[str, Any]]) -> Dict[str, Any]:
        """Job data as clients may see it: without what middleware injected
        (D27) or a job's webhook URLs (D24), as the core's `public_data`. The
        data is already masked (D5)."""
        return {k: v for k, v in (data or {}).items()
                if not (isinstance(k, str) and (k.startswith("_injected_") or k in ("_auth_claims", "_signal_paths", "_job_origin")))}

    # Waiting for a signal (decision D24), on the core: the core builds these
    # answers, as `(status, headers, body)`.
    signal_waits = bool(getattr(workflow_use_case, "signal_waits", False))

    def core_answer(answer, response: Optional[Response] = None) -> Response:
        status, headers, body = answer
        # The route's own headers (X-Execution-Duration-Ms), unless the core
        # sets the same one; header names are compared without case.
        headers = dict(headers or {})
        taken = {k.lower() for k in headers} | {"content-length", "content-type"}
        merged = {k: v for k, v in (response.headers.items() if response is not None else []) if k.lower() not in taken}
        merged.update(headers)
        if status == 204 or body is None:
            return Response(status_code=status, headers=merged)
        return JSONResponse(body, status_code=status, headers=merged)

    async def paused(w_name: str, state: ExecutionState, output: Optional[Dict[str, Any]], response: Response) -> Optional[Response]:
        """202 and where to look the job up, when it waits for a signal."""
        if not signal_waits or state.status != ExecutionStatus.AWAITING_SIGNAL:
            return None
        return core_answer(await workflow_use_case.paused_answer(w_name, state.job_id, output or None), response)

    async def caller_of(request: Request) -> Dict[str, Any]:
        """Who calls a lookup or signal route, for the core: whether the
        request is let in on the engine's key (it carries the key; or there is
        none and the tooling rule lets the caller in), and what auth
        middleware recorded."""
        if api_key:
            given = presented_api_key(request, allow_api_key_in_query)
            trusted = hmac.compare_digest(given.encode("utf-8"), api_key.encode("utf-8"))
        else:
            try:
                await guard(request)
                trusted = True
            except HTTPException:
                trusted = False
        caller: Dict[str, Any] = {"api_key_ok": trusted}
        for key in ("auth_claims", "roles"):
            value = getattr(request.state, key, None)
            if value is not None:
                caller[key] = value
        return caller

    def malformed_json() -> JSONResponse:
        return JSONResponse(
            {"error": "MalformedJsonException", "detail": "Malformed JSON syntax in request body.", "status_code": 400},
            status_code=400,
        )

    def upload_refused(code: int, error: str, detail: str) -> JSONResponse:
        """An upload the route can't take (D43), answered before a job starts."""
        return JSONResponse({"error": error, "detail": detail, "status_code": code}, status_code=code)

    def upload_openapi(endpoint_cfg: ApiEndpointConfig, in_model_cls: Optional[Type[BaseModel]]) -> Dict[str, Any]:
        """The multipart body, for the API docs: a file picker for each file,
        saying the types and size it takes, and the input model's fields when
        it has plain ones."""
        properties: Dict[str, Any] = {}
        required: List[str] = []
        encoding: Dict[str, Any] = {}
        if in_model_cls is not None:
            schema = in_model_cls.model_json_schema()
            if "$defs" not in schema:
                properties.update(schema.get("properties", {}))
                required.extend(schema.get("required", []))
        for f in endpoint_cfg.files:
            one = {"type": "string", "format": "binary"}
            taken = (", ".join(f.types[:-1]) + " or " + f.types[-1] if len(f.types) > 1
                     else f.types[0] if f.types else "any type")
            size = readable_size(f.max_size)
            if f.multiple:
                properties[f.name] = {
                    "type": "array", "items": one, "maxItems": f.max_count,
                    "description": f"Takes up to {f.max_count} files: {taken}, up to {size} each.",
                }
            else:
                properties[f.name] = dict(one, description=f"Takes {taken}, up to {size}.")
            if f.types:
                encoding[f.name] = {"contentType": ", ".join(f.types)}
            if f.required:
                required.append(f.name)
        schema = {"type": "object", "properties": properties}
        if required:
            schema["required"] = required
        media: Dict[str, Any] = {"schema": schema}
        if encoding:
            media["encoding"] = encoding
        return {"requestBody": {"required": True, "content": {"multipart/form-data": media}}}

    def readable_size(n: int) -> str:
        """`max_size` as the blueprint would say it: 5 MB, 512 KB, 1500 bytes."""
        for unit, factor in (("GB", 1024 ** 3), ("MB", 1024 ** 2), ("KB", 1024)):
            if n >= factor and n % factor == 0:
                return f"{n // factor} {unit}"
        return f"{n} bytes"

    def extract_injections(request: Request, payload: Dict[str, Any]) -> None:
        """What trusted middleware set wins over the request, as in the core's
        `apply_injections`: a client can't send `_injected_*`, `_auth_claims`,
        `_uploads` (D44) or its own address, and can't replace an injected value."""
        for k in [k for k in payload if isinstance(k, str) and (k.startswith("_injected_") or k in ("_auth_claims", UPLOADS))]:
            del payload[k]

        # 1. Values from auth middlewares (BearerAuthAndClaimsMiddleware maps
        # claims to them), as `_injected_<key>` only (D33): a name the body
        # can send stays what the client sent.
        injections = getattr(request.state, "workflow_injections", None)
        if isinstance(injections, dict):
            for k, v in injections.items():
                payload[f"_injected_{k}"] = v

        # 2. The verified claims, whole
        claims = getattr(request.state, "auth_claims", None)
        if isinstance(claims, dict):
            payload["_auth_claims"] = claims

        # 3. The caller auth middleware recorded (D30, D33), and its roles
        # (D31), as `_injected_*` only: a `client_id` the request sends is
        # left alone.
        for key in ("auth", "client_id", "user_id", "roles"):
            value = getattr(request.state, key, None)
            if value is not None:
                payload[f"_injected_{key}"] = value

        # 4. The client's address
        client_host = extract_client_host(request)
        payload["_client_host"] = client_host
        payload["client_ip"] = client_host
        payload["client_host"] = client_host


    # 1. System Health (Internal)
    @router.get("/health", tags=["System"], include_in_schema=False)
    async def health():
        return {
            "status": "UP",
            "engine": "OCTOPUS Live In-Memory Engine",
            # "core" (the Rust engine core) or "python"
            "backend": getattr(workflow_use_case, "engine_backend", "python"),
            "mode": getattr(workflow_use_case, "mode", "sync"),
            "version": "1.0.0"
        }

    # 2. Visualizer UI & Metadata (Internal - excluded from business API docs)
    @router.get("/visualizer", response_class=HTMLResponse, tags=["Visualizer"], include_in_schema=False, dependencies=tooling)
    async def visualizer_ui(domain: Optional[str] = Query(None)):
        blueprints = visualizer_use_case.list_blueprints()
        selected_domain = domain or (blueprints[0].workflow_name if blueprints else "default")
        selected_bp = visualizer_use_case.get_blueprint(selected_domain)
        v = selected_bp.version if selected_bp else "1.0.0"
        prefix = f"/api/v{v}/{selected_domain}"

        domains_registry = [
            {
                "domain": bp.workflow_name,
                "namespace": bp.namespace,
                "prefix": f"/api/v{bp.version}/{bp.workflow_name}",
                "workflow_name": bp.workflow_name,
                "version": f"v{bp.version}",
                "mode": bp.mode,
                "description": bp.description,
                "endpoints": [
                    {
                        "route": ep.route,
                        "method": ep.method,
                        "input_model": ep.input_model,
                        "output_model": ep.output_model,
                        "status_code": ep.status_code,
                        "summary": ep.summary,
                        "tags": ep.tags
                    }
                    for ep in bp.api
                ]
            }
            for bp in blueprints
        ]
        if hasattr(visualizer_use_case, "visualizer_page"):
            return visualizer_use_case.visualizer_page(selected_domain, prefix, domains_registry)
        return VisualizerHtmlRenderer.render_html(selected_domain, prefix, domains_registry)

    @router.get("/api/visualizer/domains", tags=["Visualizer"], include_in_schema=False, dependencies=tooling)
    async def list_domains():
        blueprints = visualizer_use_case.list_blueprints()
        return [
            {
                "domain": bp.workflow_name,
                "namespace": bp.namespace,
                "prefix": f"/api/v{bp.version}/{bp.workflow_name}",
                "workflow_name": bp.workflow_name,
                "version": f"v{bp.version}",
                "mode": bp.mode,
                "description": bp.description,
                "endpoints": [
                    {
                        "route": ep.route,
                        "method": ep.method,
                        "input_model": ep.input_model,
                        "output_model": ep.output_model,
                        "status_code": ep.status_code,
                        "summary": ep.summary,
                        "tags": ep.tags
                    }
                    for ep in bp.api
                ]
            }
            for bp in blueprints
        ]

    @router.get("/api/visualizer/resolve-job", tags=["Visualizer"], include_in_schema=False, dependencies=tooling)
    async def resolve_job(job_id: str = Query(...)):
        state = await workflow_use_case.get_execution_state(job_id)
        if not state:
            return {"exists": False, "job_id": job_id}
        bp = visualizer_use_case.get_blueprint(state.workflow_name)
        if not bp:
            all_bps = visualizer_use_case.list_blueprints()
            if all_bps:
                bp = all_bps[0]
        v = bp.version if bp else "1.0.0"
        wf_name = bp.workflow_name if bp else state.workflow_name
        prefix = f"/api/v{v}/{wf_name}"
        return {
            "exists": True,
            "job_id": job_id,
            "domain": wf_name,
            "status": state.status.value if hasattr(state.status, "value") else str(state.status),
            "route": state.route,
            "method": state.method,
            "prefix": prefix,
            "belongs_to_service": True
        }

    def _format_job_item(s: ExecutionState) -> Dict[str, Any]:
        status_str = s.status.value if hasattr(s.status, "value") else str(s.status)
        is_completed = (status_str == "COMPLETED")
        is_failed = (status_str in ("FAILED", "ROLLED_BACK"))
        if s.status_code:
            # The code the job was answered with (decision D29).
            status_code = s.status_code
        else:
            # A job stored before D29 keeps the old rule.
            status_code = s.error_code if (is_failed and s.error_code) else (200 if is_completed else (error_status_code(s.error) if is_failed else 200))
        settle = settle_trace(s)
        settled_by = settle.step_id if settle else None

        return {
            "job_id": s.job_id,
            "workflow_name": s.workflow_name,
            "workflow": s.workflow_name,
            "status": status_str,
            "status_code": status_code,
            "settled_by": settled_by,
            # D34: a compensation failed while the job rolled back.
            "compensation_failed": compensation_failed(s),
            "route": s.route or "-",
            "method": (s.method or "POST").upper(),
            "source_ip": s.client_host or s.data.get("client_ip") or s.data.get("client_host") or "127.0.0.1",
            "client_host": s.client_host or s.data.get("client_ip") or s.data.get("client_host") or "127.0.0.1",
            "duration_ms": s.duration_ms if s.duration_ms is not None else 0.0,
            "started_at": s.started_at,
            "finished_at": s.finished_at,
            "error": s.error,
            "error_type": s.error_type,
        }

    async def _list_jobs(workflow: Optional[str], limit: int) -> List[Dict[str, Any]]:
        """The job lists' items: the core's when the engine runs on it
        (`list_jobs`, decision D29), else worked out here."""
        list_jobs = getattr(workflow_use_case, "list_jobs", None)
        if list_jobs is not None:
            items = await list_jobs(workflow_name=workflow, limit=limit)
            if items is not None:
                return items
        states = await workflow_use_case.list_execution_states(workflow_name=workflow, limit=limit)
        return [_format_job_item(s) for s in states]

    @router.get("/api/visualizer/jobs", tags=["Visualizer"], include_in_schema=False, dependencies=tooling)
    async def visualizer_jobs(workflow: Optional[str] = Query(None), limit: int = Query(100)):
        return await _list_jobs(workflow, limit)

    @router.get("/api/jobs", tags=["Visualizer"], include_in_schema=False, dependencies=tooling)
    async def api_jobs(workflow: Optional[str] = Query(None), limit: int = Query(100)):
        return await _list_jobs(workflow, limit)


    # 3. Dynamic Workflow & Declared API Routes
    for bp in visualizer_use_case.list_blueprints():
        wf_name = bp.workflow_name
        prefix = f"/api/v{bp.version}/{wf_name}"
        tag = wf_name

        # 3A. Register standard internal engine RPC routes (excluded from Swagger API docs)
        def _build_standard_routes(w_name: str, pfx: str, t_tag: str):
            @router.post(f"{pfx}/execute", tags=[t_tag], summary="Synchronous Request-Reply Execution", include_in_schema=False)
            async def execute_workflow(
                request: Request,
                response: Response,
                payload: Dict[str, Any],
                raw: Optional[bool] = Query(False)
            ):
                check_auth(request)
                job_id = extract_or_create_job_id(request, payload)
                payload["job_id"] = job_id
                extract_injections(request, payload)

                start_time = time.perf_counter()
                state = await workflow_use_case.execute_sync(w_name, payload, route=f"{pfx}/execute", method="POST")
                duration_ms = round((time.perf_counter() - start_time) * 1000.0, 2)
                if (refused := job_id_refused(state)) is not None:
                    return refused

                response.headers["X-Job-ID"] = state.job_id
                response.headers["X-Execution-Status"] = state.status.value
                response.headers["X-Execution-Duration-Ms"] = str(duration_ms)

                # Waiting for a signal (D24): 202, and where to look it up.
                if (answer := await paused(w_name, state, public_data(state.output_data) if state.output_data else None, response)) is not None:
                    return answer

                if raw:
                    return {
                        "job_id": state.job_id,
                        "workflow_name": state.workflow_name,
                        "status": state.status.value,
                        "data": public_data(state.data),
                        "traces": [
                            {
                                "step_id": t.step_id,
                                "activity": t.activity_name,
                                "status": t.status,
                                "duration_ms": t.duration_ms,
                                "output": t.output_payload
                            }
                            for t in state.traces
                        ]
                    }

                return public_data(state.data)

            # Accepted: the job runs on after the answer (decision D29).
            @router.post(f"{pfx}/initiate", tags=[t_tag], summary="Asynchronous In-Memory Initiation", include_in_schema=False, status_code=202)
            async def initiate_workflow(
                request: Request,
                response: Response,
                payload: Dict[str, Any]
            ):
                check_auth(request)
                job_id = extract_or_create_job_id(request, payload)
                payload["job_id"] = job_id
                extract_injections(request, payload)

                # The job records where it came from, as a declared route's does.
                state = await workflow_use_case.initiate_async(
                    w_name, payload, route=request.url.path, method=request.method
                )
                if (refused := job_id_refused(state)) is not None:
                    return refused
                response.headers["X-Job-ID"] = state.job_id
                return {
                    "status": "INITIATED",
                    "job_id": state.job_id,
                    "workflow_name": state.workflow_name
                }

            if signal_waits:
                # D24: a person's signal resumes the job inside the request. A
                # wait with `roles` takes it from a caller holding one;
                # otherwise the engine API key is needed.
                @router.post(f"{pfx}/signal/{{job_id}}", tags=[t_tag], summary="Signal a Waiting Job", include_in_schema=False)
                async def signal_job(job_id: str, request: Request):
                    text = (await request.body()).decode("utf-8", errors="replace")
                    data: Any = {}
                    if text.strip():
                        try:
                            data = json.loads(text)
                        except ValueError:
                            return malformed_json()
                        if data is None:
                            data = {}
                        elif not isinstance(data, dict):
                            return malformed_json()
                    name = request.query_params.get("signal") or None
                    if not name and isinstance(data.get("signal"), str):
                        name = data["signal"]
                    return core_answer(await workflow_use_case.signal_answer(w_name, job_id, name, data, await caller_of(request)))

                # D24: where a job is looked up: 202 while it waits, then its answer.
                @router.get(f"{pfx}/result/{{job_id}}", tags=[t_tag], summary="Job Result", include_in_schema=False)
                async def job_result(job_id: str, request: Request):
                    return core_answer(await workflow_use_case.result_answer(w_name, job_id, await caller_of(request)))

                # D24: a webhook's signal, on the shared URL (found by
                # `correlate`) or the job's own. No API key: the wait's
                # `verify` checks the raw body.
                async def webhook(request: Request, name: str, job_id: Optional[str]):
                    body = await request.body()
                    headers = {k: v for k, v in request.headers.items()}
                    return core_answer(await workflow_use_case.webhook_answer(w_name, name, job_id, headers, body))

                @router.post(f"{pfx}/webhook/{{name}}", tags=[t_tag], summary="Webhook Signal", include_in_schema=False)
                async def webhook_shared(name: str, request: Request):
                    return await webhook(request, name, None)

                @router.post(f"{pfx}/webhook/{{name}}/{{job_id}}", tags=[t_tag], summary="Webhook Signal", include_in_schema=False)
                async def webhook_job(name: str, job_id: str, request: Request):
                    return await webhook(request, name, job_id)

            @router.get(f"{pfx}/status/{{job_id}}", tags=[t_tag], summary="Workflow Status", include_in_schema=False, dependencies=tooling)
            async def get_status(
                job_id: str,
                request: Request
            ):
                state = await workflow_use_case.get_execution_state(job_id)
                if not state:
                    raise HTTPException(status_code=404, detail=f"Job '{job_id}' not found")
                return {
                    "job_id": state.job_id,
                    "workflow_name": state.workflow_name,
                    "lifecycle_state": state.status.value,
                    "status": state.status.value,
                    "route": state.route,
                    "method": state.method,
                    "current_step_id": state.current_step_id,
                    "current_index": state.current_index,
                    "total_steps": state.total_steps,
                    "started_at": state.started_at,
                    "finished_at": state.finished_at
                }

            @router.get(f"{pfx}/timeline/{{job_id}}", tags=[t_tag], summary="Workflow Timeline & State", include_in_schema=False, dependencies=tooling)
            async def get_timeline(
                job_id: str,
                request: Request
            ):
                state = await workflow_use_case.get_execution_state(job_id)
                if not state:
                    raise HTTPException(status_code=404, detail=f"Job '{job_id}' not found")
                return {
                    "job_id": state.job_id,
                    "workflow_name": state.workflow_name,
                    "status": state.status.value,
                    "route": state.route,
                    "method": state.method,
                    "data": state.data,
                    "steps": [
                        {
                            "step_id": t.step_id,
                            "activity": t.activity_name,
                            "status": t.status,
                            "duration_ms": t.duration_ms,
                            # How many times the activity ran, as the trace
                            # records it (the tutorial's 10).
                            "attempts": t.attempts,
                            "input": t.input_payload,
                            "output": t.output_payload,
                            "error": t.error_message,
                            "started_at": t.started_at,
                            "finished_at": t.finished_at
                        }
                        for t in state.traces
                    ]
                }

            @router.get(f"{pfx}/stream/{{job_id}}", tags=[t_tag], summary="SSE Real-Time Execution Stream", include_in_schema=False, dependencies=tooling)
            async def stream_live_events(
                job_id: str,
                request: Request
            ):

                async def event_generator():
                    yield f"event: connected\ndata: {json.dumps({'job_id': job_id, 'status': 'LISTENING'})}\n\n"
                    async for event in workflow_use_case.stream_events(job_id):
                        if await request.is_disconnected():
                            break
                        ev_name = event.get("event", "message")
                        ev_data = event.get("data", "")
                        if isinstance(ev_data, dict):
                            ev_data = json.dumps(ev_data)
                        yield f"event: {ev_name}\ndata: {ev_data}\n\n"

                return StreamingResponse(
                    event_generator(),
                    media_type="text/event-stream",
                    headers={
                        "Cache-Control": "no-cache",
                        "Connection": "keep-alive",
                        "Content-Type": "text/event-stream"
                    }
                )

            @router.get(f"{pfx}/diagram/x6", tags=[t_tag], summary="AntV X6 Visualizer Diagram Metadata", include_in_schema=False, dependencies=tooling)
            async def get_diagram(
                request: Request,
                job_id: Optional[str] = Query(None),
                endpoint_index: Optional[int] = Query(None),
                route: Optional[str] = Query(None),
                method: Optional[str] = Query(None),
            ):
                if hasattr(visualizer_use_case, "compile_x6_diagram_async"):
                    return await visualizer_use_case.compile_x6_diagram_async(w_name, job_id, endpoint_index=endpoint_index, route=route, method=method)
                if hasattr(visualizer_use_case, "compile_x6_diagram"):
                    import inspect
                    sig = inspect.signature(visualizer_use_case.compile_x6_diagram)
                    if len(sig.parameters) >= 3:
                        res = visualizer_use_case.compile_x6_diagram(w_name, job_id, endpoint_index=endpoint_index, route=route, method=method)
                    else:
                        res = visualizer_use_case.compile_x6_diagram(w_name, job_id)
                    if inspect.iscoroutine(res):
                        return await res
                    return res
                return {"nodes": [], "edges": []}

            @router.get(f"{pfx}/jobs", tags=[t_tag], summary="List Recent Execution Jobs for Workflow", include_in_schema=False, dependencies=tooling)
            async def get_workflow_jobs(
                request: Request,
                limit: int = Query(100)
            ):
                return await _list_jobs(w_name, limit)

        _build_standard_routes(wf_name, prefix, tag)


        # 3B. Register Declared Custom Business API Endpoints (from YAML `api:` section)
        for ep in bp.api:
            def _build_declared_endpoint(endpoint_cfg: ApiEndpointConfig, w_name: str = wf_name, bp_obj=bp):
                ep_route = endpoint_cfg.route
                if not ep_route.startswith("/"):
                    ep_route = "/" + ep_route
                
                ep_method = endpoint_cfg.method.upper()
                ep_tags = endpoint_cfg.tags or [w_name]
                ep_summary = endpoint_cfg.summary or f"{ep_method} {ep_route}"
                ep_description = endpoint_cfg.description
                ep_status = endpoint_cfg.status_code or 200

                in_model_cls = models.get(endpoint_cfg.input_model) if (endpoint_cfg.input_model and models) else None
                out_model_cls = models.get(endpoint_cfg.output_model) if (endpoint_cfg.output_model and models) else None

                async def _run_declared(request: Request, response: Response, payload: Dict[str, Any], job_id: str,
                                        uploads: Optional[List[Dict[str, Any]]] = None):
                    """Runs the route's job on the request's data and answers it.
                    `uploads`: the descriptors of the files the request sent (D43)."""
                    payload["job_id"] = job_id
                    extract_injections(request, payload)
                    upload_ids = [d["id"] for d in uploads or []]
                    if upload_ids:
                        # The fingerprint counts these files without their ids (D44).
                        payload[UPLOADS] = upload_ids

                    start_time = time.perf_counter()
                    state = await workflow_use_case.execute_sync(
                        w_name,
                        payload,
                        endpoint=endpoint_cfg,
                        route=ep_route,
                        method=ep_method
                    )
                    duration_ms = round((time.perf_counter() - start_time) * 1000.0, 2)
                    if upload_ids and (state.data or {}).get(UPLOADS) != upload_ids:
                        # A repeat (D32): answered, or refused, without a run,
                        # so no activity reads this request's files (D44).
                        for d in uploads or []:
                            upload_store.discard(d)
                    if (refused := job_id_refused(state)) is not None:
                        return refused

                    # The code the job was answered with: a settle step's
                    # own (decision D29), else the route's.
                    answer_code = state.status_code or ep_status
                    response.status_code = answer_code
                    response.headers["X-Job-ID"] = state.job_id
                    response.headers["X-Execution-Status"] = state.status.value
                    response.headers["X-Execution-Duration-Ms"] = str(duration_ms)

                    # Waiting for a signal (D24): 202, and where to look it
                    # up, with the real output so far (D5).
                    if (answer := await paused(w_name, state, state.route_output, response)) is not None:
                        return answer

                    if state.status in (ExecutionStatus.FAILED, ExecutionStatus.ROLLED_BACK):
                        return failed_answer(state, duration_ms)

                    if answer_code == 204:
                        # No body, raw or not.
                        return Response(status_code=204, headers=dict(response.headers))

                    # `?raw=1` only for a caller the tooling rule lets in
                    # (D47); anyone else gets the normal answer.
                    if request.query_params.get("raw") in ("true", "1") and await guard.lets_in(request):
                        return {
                            "job_id": state.job_id,
                            "workflow_name": state.workflow_name,
                            "route": ep_route,
                            "method": ep_method,
                            "status": state.status.value,
                            "data": public_data(state.data),
                            "traces": [
                                {
                                    "step_id": t.step_id,
                                    "activity": t.activity_name,
                                    "status": t.status,
                                    "duration_ms": t.duration_ms,
                                    "output": t.output_payload
                                }
                                for t in state.traces
                            ]
                        }

                    # A declared route responds with the real output; the state itself is
                    # masked (decision D5).
                    out_payload = state.route_output if state.route_output is not None else public_data(state.data)
                    return await checked_output(
                        state, out_payload, out_model_cls, endpoint_cfg.output_model, response.headers, duration_ms
                    )

                if endpoint_cfg.files:
                    # D43: the route takes multipart/form-data. Its text fields
                    # join the data as a JSON body's would; each file is kept
                    # aside, and the data gets its descriptor.
                    specs = {f.name: f for f in endpoint_cfg.files}
                    # What the body may hold: each file at its largest, plus
                    # room for the text fields and the parts' headers.
                    body_cap = sum(f.max_size * (f.max_count if f.multiple else 1) for f in endpoint_cfg.files) + 1024 * 1024

                    async def _upload_endpoint_handler(request: Request, response: Response):
                        check_auth(request)
                        content_type = (request.headers.get("content-type") or "").lower()
                        if not content_type.startswith("multipart/form-data"):
                            return upload_refused(415, "UnsupportedMediaTypeException",
                                                  "This route takes multipart/form-data.")
                        try:
                            if int(request.headers.get("content-length") or 0) > body_cap:
                                return upload_refused(413, "PayloadTooLargeException",
                                                      f"The body is larger than this route's files allow ({body_cap} bytes).")
                        except ValueError:
                            return upload_refused(400, "BadRequestException", "Invalid Content-Length header value.")

                        # Counts the body as it arrives, for one sent without
                        # a Content-Length: the form parser writes the files
                        # to disk as it reads them.
                        received = 0
                        receive = request.receive

                        async def capped_receive():
                            nonlocal received
                            message = await receive()
                            if message.get("type") == "http.request":
                                received += len(message.get("body", b""))
                                if received > body_cap:
                                    raise TooLarge()
                            return message
                        request._receive = capped_receive

                        try:
                            form = await request.form()
                        except TooLarge:
                            return upload_refused(413, "PayloadTooLargeException",
                                                  f"The body is larger than this route's files allow ({body_cap} bytes).")
                        except Exception:
                            return upload_refused(400, "BadRequestException", "Malformed multipart/form-data body.")

                        saved: List[Dict[str, Any]] = []
                        try:
                            fields: Dict[str, Any] = {}
                            parts: Dict[str, List[Any]] = {}
                            for key, value in form.multi_items():
                                if isinstance(value, StarletteUploadFile):
                                    if key not in specs:
                                        return upload_refused(400, "BadRequestException",
                                                              f"This route takes no file named '{key}'.")
                                    parts.setdefault(key, []).append(value)
                                elif key in specs:
                                    return upload_refused(400, "BadRequestException",
                                                          f"'{key}' must be a file.")
                                else:
                                    fields[key] = value

                            descriptors: Dict[str, Any] = {}
                            for spec in endpoint_cfg.files:
                                got = parts.get(spec.name, [])
                                if not got:
                                    if spec.required:
                                        return upload_refused(400, "MissingFileException",
                                                              f"Missing required file '{spec.name}'.")
                                    descriptors[spec.name] = [] if spec.multiple else None
                                    continue
                                limit = spec.max_count if spec.multiple else 1
                                if len(got) > limit:
                                    return upload_refused(400, "BadRequestException",
                                                          f"Too many files named '{spec.name}': at most {limit}.")
                                for part in got:
                                    part_type = part.content_type or "application/octet-stream"
                                    if not type_allowed(part_type, spec.types):
                                        return upload_refused(415, "UnsupportedMediaTypeException",
                                                              f"File '{spec.name}' is {part_type}; this route takes "
                                                              f"{', '.join(spec.types)}.")
                                    try:
                                        d = await asyncio.get_running_loop().run_in_executor(
                                            None, upload_store.save, upload_owner, part.file,
                                            part.filename or "", part_type, spec.max_size, spec.keep)
                                    except TooLarge:
                                        return upload_refused(413, "PayloadTooLargeException",
                                                              f"File '{spec.name}' is larger than {spec.max_size} bytes.")
                                    saved.append(d)
                                descriptors[spec.name] = saved[-len(got):] if spec.multiple else saved[-1]

                            if in_model_cls is not None:
                                try:
                                    model = in_model_cls.model_validate(fields)
                                except ValidationError as e:
                                    return JSONResponse({"detail": jsonable_encoder(e.errors(include_url=False, include_context=False))},
                                                        status_code=422)
                                fields = model.model_dump()

                            payload: Dict[str, Any] = dict(fields)
                            # The body's own job_id, before the query can set one (D32).
                            job_id = extract_or_create_job_id(request, payload)
                            for k, v in request.query_params.items():
                                payload[k] = v
                            for k, v in request.path_params.items():
                                payload[k] = v
                            # Last, so neither the query nor the path replaces a file.
                            payload.update(descriptors)
                            uploaded, saved = saved, []
                        finally:
                            for d in saved:
                                upload_store.discard(d)
                            await form.close()
                        return await _run_declared(request, response, payload, job_id, uploaded)

                    router.add_api_route(
                        path=ep_route,
                        endpoint=_upload_endpoint_handler,
                        methods=[ep_method],
                        tags=ep_tags,
                        summary=ep_summary,
                        description=ep_description,
                        status_code=ep_status,
                        response_model=out_model_cls,
                        include_in_schema=True,
                        openapi_extra=upload_openapi(endpoint_cfg, in_model_cls),
                    )
                    return

                if in_model_cls:
                    async def _typed_endpoint_handler(
                        request: Request,
                        response: Response,
                        body: in_model_cls # type: ignore
                    ):
                        check_auth(request)
                        
                        payload: Dict[str, Any] = {}
                        if hasattr(body, "model_dump"):
                            payload.update(body.model_dump())
                        elif hasattr(body, "dict"):
                            payload.update(body.dict())
                        elif isinstance(body, dict):
                            payload.update(body)
                        # The body's own job_id, before the query can set one (D32).
                        job_id = extract_or_create_job_id(request, payload)

                        for k, v in request.query_params.items():
                            payload[k] = v
                        for k, v in request.path_params.items():
                            payload[k] = v

                        return await _run_declared(request, response, payload, job_id)

                    router.add_api_route(
                        path=ep_route,
                        endpoint=_typed_endpoint_handler,
                        methods=[ep_method],
                        tags=ep_tags,
                        summary=ep_summary,
                        description=ep_description,
                        status_code=ep_status,
                        response_model=out_model_cls,
                        include_in_schema=True
                    )
                else:
                    async def _generic_endpoint_handler(
                        request: Request,
                        response: Response
                    ):
                        check_auth(request)
                        
                        # Parse input payload
                        payload: Dict[str, Any] = {}
                        if ep_method in ("POST", "PUT", "PATCH"):
                            # A body that isn't a JSON object is a 400 before any job,
                            # as on Go, Rust and .NET; one another content type
                            # declares is left to the middlewares.
                            text = (await request.body()).decode("utf-8", errors="replace")
                            if text.strip():
                                try:
                                    body_json = json.loads(text)
                                except ValueError:
                                    body_json = ...
                                if isinstance(body_json, dict):
                                    payload.update(body_json)
                                elif body_json is not None:
                                    content_type = request.headers.get("content-type", "")
                                    if not content_type or "json" in content_type.lower():
                                        return malformed_json()
                        # The body's own job_id, before the query can set one (D32).
                        job_id = extract_or_create_job_id(request, payload)

                        # Merge query params and path params
                        for k, v in request.query_params.items():
                            payload[k] = v
                        for k, v in request.path_params.items():
                            payload[k] = v

                        return await _run_declared(request, response, payload, job_id)

                    router.add_api_route(
                        path=ep_route,
                        endpoint=_generic_endpoint_handler,
                        methods=[ep_method],
                        tags=ep_tags,
                        summary=ep_summary,
                        description=ep_description,
                        status_code=ep_status,
                        response_model=out_model_cls,
                        include_in_schema=True
                    )

            _build_declared_endpoint(ep)

    return router
