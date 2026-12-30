import asyncio
import base64
import contextvars
import fnmatch
import hashlib
import hmac
import inspect
import ipaddress
import json
import logging
import os
import re
import time
import uuid
from datetime import datetime, timezone
from typing import Any, Awaitable, Callable, Dict, List, Optional, Set, Tuple, Union
from fastapi import Request, Response
from fastapi.responses import JSONResponse
from starlette.middleware.base import BaseHTTPMiddleware, RequestResponseEndpoint
from starlette.types import ASGIApp

from ..models.models import MiddlewareExceptionConfig, ExecutionState, ExecutionStatus, StepExecutionTrace
from ..models.models import ApiKeys, parse_api_keys, parse_audit_fields

logger = logging.getLogger("OctopusLive.Middleware")


# Built-in Standard Middleware Exceptions
class OctopusMiddlewareException(Exception):
    """Base exception for all Octopus middleware violations."""
    default_code: int = 400
    default_message: str = "Middleware violation"

    def __init__(
        self,
        message: Optional[str] = None,
        code: Optional[int] = None,
        details: Optional[Dict[str, Any]] = None,
        headers: Optional[Dict[str, str]] = None
    ):
        self.message = message or self.default_message
        self.code = code or self.default_code
        self.details = details or {}
        self.headers = headers or {}
        super().__init__(self.message)


class InvalidCredentials(OctopusMiddlewareException):
    default_code = 401
    default_message = "Invalid username or password. Please try again."

class UserNotAuthenticated(OctopusMiddlewareException):
    default_code = 401
    default_message = "User is not authenticated or token is missing/invalid"

class UserNotAuthorized(OctopusMiddlewareException):
    default_code = 403
    default_message = "User lacks authorization or required permissions"


class InvalidApiKeyException(OctopusMiddlewareException):
    default_code = 401
    default_message = "Invalid or missing API key"


class ApiKeyLookupFailed(OctopusMiddlewareException):
    """An API key middleware's lookup activity failed, is missing or answered
    nonsense (D31): the key couldn't be checked, so the client may retry."""
    default_code = 503
    default_message = "The API key couldn't be checked; try again later"


class RateLimitExceeded(OctopusMiddlewareException):
    default_code = 429
    default_message = "Too many requests. Rate limit exceeded"


class InvalidClaimException(OctopusMiddlewareException):
    default_code = 403
    default_message = "Required claim is missing or invalid"


class IpAccessDenied(OctopusMiddlewareException):
    default_code = 403
    default_message = "Access denied: Client IP is not in the allowed whitelist"


# 400 Bad Request & Validation Exceptions
class BadRequestException(OctopusMiddlewareException):
    default_code = 400
    default_message = "Invalid or malformed request payload. Please verify syntax and parameters."


class MalformedJsonException(BadRequestException):
    default_code = 400
    default_message = "Malformed JSON syntax in request body."


class ValidationException(BadRequestException):
    default_code = 400
    default_message = "Request validation rules failed."


class MissingRequiredFieldException(ValidationException):
    default_code = 400
    default_message = "Missing required field in request payload."


class PayloadTooLargeException(OctopusMiddlewareException):
    default_code = 413
    default_message = "Request payload exceeds maximum permitted size limit."


def _core_refusal(status: int, content: bytes, headers: Dict[str, str]) -> "OctopusMiddlewareException":
    """A core built-in's refusal as the Python exception of the same name."""
    try:
        body = json.loads(content)
    except ValueError:
        body = {}
    name = str(body.get("error") or "")
    cls = next(
        (c for c in _all_subclasses(OctopusMiddlewareException) if c.__name__ == name),
        OctopusMiddlewareException,
    )
    return cls(
        message=body.get("detail") or None,
        code=status,
        details=body.get("details") or {},
        headers={k: v for k, v in dict(headers).items() if k.lower() != "content-type"},
    )


def _all_subclasses(cls: type) -> List[type]:
    out = []
    for sub in cls.__subclasses__():
        out.append(sub)
        out.extend(_all_subclasses(sub))
    return out


class _CoreCall:
    """The request a core built-in is checking, for the hooks it calls back
    (`LiveMiddleware._hook`), and the first exception one of them raised."""

    def __init__(self, request: Request, loop: asyncio.AbstractEventLoop):
        self.request = request
        self.loop = loop
        self.error: Optional[BaseException] = None

    def wait(self, value: Any) -> Any:
        """An async hook's result. The check runs off the loop when a hook
        may be async (`core_hooks_async`), so the server's loop can run it."""
        if not inspect.isawaitable(value):
            return value
        try:
            asyncio.get_running_loop()
        except RuntimeError:
            return asyncio.run_coroutine_threadsafe(_awaited(value), self.loop).result()
        if inspect.iscoroutine(value):
            value.close()
        raise TypeError("an async middleware hook needs core_hooks_async")


async def _awaited(value: Any) -> Any:
    return await value


_CORE_CALL: contextvars.ContextVar[_CoreCall] = contextvars.ContextVar("octopus_core_call")


class RouteMatcher:
    """Utility to evaluate route exclusion and inclusion rules using exact matches, wildcards, or regex."""

    SYSTEM_EXCLUDES = [
        "/favicon.ico",
        "/favicon.png",
        "/robots.txt",
        "/health*",
        "/visualizer*",
        "/api/visualizer*",
        "*/diagram*",
        "*/diagram/x6*",
        "/docs*",
        "/openapi.json",
        "/redoc*"
    ]

    @staticmethod
    def matches(path: str, pattern: str) -> bool:
        if not pattern or not path:
            return False
        # Normalize leading slashes
        clean_path = path.rstrip("/") if path != "/" else path
        clean_pat = pattern.rstrip("/") if pattern != "/" else pattern

        # Exact match
        if clean_path == clean_pat or clean_path.lower() == clean_pat.lower():
            return True

        # Wildcard / glob match (e.g. /visualizer*, /api/v1/auth/*, */diagram*)
        if "*" in pattern or "?" in pattern:
            if fnmatch.fnmatch(path, pattern) or fnmatch.fnmatch(clean_path, clean_pat) or fnmatch.fnmatch(path.lower(), pattern.lower()):
                return True

        # Prefix match (e.g. /health matches /health/ready if configured as /health)
        if pattern.endswith("*"):
            prefix = pattern[:-1]
            if path.startswith(prefix) or path.lower().startswith(prefix.lower()):
                return True

        return False

    @staticmethod
    def should_skip(path: str, excludes: List[str], includes: Optional[List[str]] = None) -> bool:
        # 1. Automatic system infrastructure route exclusion (visualizer, swagger, health, favicon)
        if any(RouteMatcher.matches(path, sys_exc) for sys_exc in RouteMatcher.SYSTEM_EXCLUDES):
            return True

        # If includes are defined and path doesn't match any include, skip it (meaning do NOT apply middleware)
        if includes and len(includes) > 0:
            included = any(RouteMatcher.matches(path, inc) for inc in includes)
            if not included:
                return True

        # If path matches any exclude pattern, skip middleware execution
        if excludes and len(excludes) > 0:
            if any(RouteMatcher.matches(path, exc) for exc in excludes):
                return True

        return False


class LiveMiddleware(BaseHTTPMiddleware):
    """Base class for extensible Octopus Live Engine middlewares with route inclusion/exclusion support,
    declarative exception handling, and custom handler activity dispatching."""

    def __init__(
        self,
        app: Optional[ASGIApp] = None,
        excludes: Optional[List[str]] = None,
        includes: Optional[List[str]] = None,
        exceptions: Optional[List[MiddlewareExceptionConfig]] = None,
        activity_executor: Optional[Any] = None,
        temporal_replicator: Optional[Any] = None,
        state_store: Optional[Any] = None,
        durable_store: Optional[Any] = None,
        name: Optional[str] = None,
        **config: Any
    ):
        super().__init__(app) if app is not None else None
        self.excludes = list(excludes or [])
        self.includes = list(includes or [])
        self.exceptions = list(exceptions or [])
        self.activity_executor = activity_executor
        self.temporal_replicator = temporal_replicator
        self.state_store = state_store
        self.durable_store = durable_store
        self.name = name or self.__class__.__name__
        # The engine's lookup of a request's workflow, for a refusal's job (D48).
        self.workflow_of: Optional[Callable[[str, str], Optional[str]]] = None
        self.config = config

    def should_skip(self, path: str, method: str = "GET") -> bool:
        return RouteMatcher.should_skip(path, self.excludes, self.includes)

    def find_exception_config(self, exc: Exception) -> Optional[MiddlewareExceptionConfig]:
        exc_cls_name = exc.__class__.__name__
        # 1. Exact match on class name
        for ec in self.exceptions:
            if ec.exception == exc_cls_name:
                return ec
        # 2. Case-insensitive match
        for ec in self.exceptions:
            if ec.exception.lower() == exc_cls_name.lower():
                return ec
        # 3. Subclass check
        for ec in self.exceptions:
            for base in exc.__class__.__mro__:
                if base.__name__ == ec.exception:
                    return ec
        return None

    async def handle_exception(self, request: Request, exc: Exception) -> Response:
        exc_name = exc.__class__.__name__
        exc_cfg = self.find_exception_config(exc)

        # Determine default status code, message, headers, details
        if isinstance(exc, OctopusMiddlewareException):
            status_code = exc.code
            message = exc.message
            headers = dict(exc.headers)
            details = dict(exc.details)
        else:
            status_code = 500
            message = str(exc) or "Internal middleware error"
            headers = {}
            details = {}

        # Apply declarative YAML overrides if configured
        if exc_cfg:
            if exc_cfg.code:
                status_code = exc_cfg.code
            if exc_cfg.message:
                message = exc_cfg.message
            if exc_cfg.headers:
                headers.update(exc_cfg.headers)

            # Execute handler activity if declared
            if exc_cfg.activity and self.activity_executor:
                try:
                    # The core's input (D33): never the request's headers,
                    # query string or body, which carry credentials.
                    client = self.client_ip(request)
                    activity_payload = {
                        "exception": exc_name,
                        "error": exc_name,
                        "message": message,
                        "original_error": str(exc),
                        "status_code": status_code,
                        "path": request.url.path,
                        "route": request.url.path,
                        "method": request.method,
                        "client_ip": client,
                        "client_host": client,
                        "details": details,
                    }
                    if hasattr(request.state, "auth_claims"):
                        activity_payload["auth_claims"] = request.state.auth_claims

                    if exc_cfg.is_async:
                        # Non-blocking asynchronous execution in background
                        asyncio.create_task(self._run_handler_activity_safe(exc_cfg.activity, activity_payload))
                    else:
                        act_result = await self._run_handler_activity(exc_cfg.activity, activity_payload)
                        if isinstance(act_result, dict):
                            if "status_code" in act_result:
                                status_code = int(act_result["status_code"])
                            if "code" in act_result:
                                status_code = int(act_result["code"])
                            if "message" in act_result:
                                message = str(act_result["message"])
                            if "detail" in act_result:
                                message = str(act_result["detail"])
                            if "body" in act_result and isinstance(act_result["body"], dict):
                                return JSONResponse(
                                    status_code=status_code,
                                    content=act_result["body"],
                                    headers=headers or None
                                )
                            details.update({k: v for k, v in act_result.items() if k not in ("status_code", "code", "message", "detail")})
                except Exception as act_err:
                    logger.warning("Handler activity '%s' execution failed: %s", exc_cfg.activity, act_err)

        # The refusal is a job of its own (D48). On the core, the core kept it
        # and answers with its ID: that's the job, and nothing more is saved.
        # Otherwise it's a new job, never the client's job ID, so a corrected
        # retry under that ID runs as usual (D32). The time alone isn't
        # unique: two refusals in the same millisecond (Windows' clock moves
        # in ~15 ms steps) shared a job, and the second wasn't recorded. The
        # prefix marks a refusal for the visualizer.
        recorded = (headers or {}).get("X-Job-ID")
        job_id = recorded or f"job-mw-{int(time.time()*1000)}-{uuid.uuid4().hex[:12]}"
        if headers is None:
            headers = {}
        headers["X-Job-ID"] = job_id

        if (self.state_store or self.durable_store) and not recorded:
            try:
                path_parts = request.url.path.strip("/").split("/")
                wf_name = (self.workflow_of(request.method, request.url.path) if self.workflow_of else None) or "workflow"
                for idx, seg in enumerate(path_parts if wf_name == "workflow" else []):
                    if seg.startswith("v") and "." in seg and idx + 1 < len(path_parts):
                        wf_name = path_parts[idx + 1]
                        break
                    elif seg == "api" and idx + 1 < len(path_parts) and not path_parts[idx + 1].startswith("v"):
                        wf_name = path_parts[idx + 1]
                        break

                trace_guard = StepExecutionTrace(
                    step_id="ingress_guards",
                    activity_name=self.name,
                    status="FAILED",
                    input_payload={"error": exc_name, "message": message, "client_host": request.client.host if request.client else None},
                    error_message=message,
                    started_at=datetime.now(timezone.utc).isoformat(),
                    finished_at=datetime.now(timezone.utc).isoformat(),
                    duration_ms=0.1
                )
                mw_traces = [trace_guard]
                if exc_cfg and exc_cfg.activity:
                    trace_act = StepExecutionTrace(
                        step_id=f"exc_{exc_cfg.activity.lower()}",
                        activity_name=exc_cfg.activity,
                        status="COMPLETED",
                        input_payload={"exception": exc_name, "error": exc_name, "status_code": status_code, "message": message, "step_id": "ingress_guards"},
                        output_payload={"audit_logged": True},
                        started_at=datetime.now(timezone.utc).isoformat(),
                        finished_at=datetime.now(timezone.utc).isoformat(),
                        duration_ms=0.1
                    )
                    mw_traces.append(trace_act)

                mw_state = ExecutionState(
                    job_id=job_id,
                    workflow_name=wf_name,
                    status=ExecutionStatus.FAILED,
                    route=request.url.path,
                    method=request.method,
                    current_step_id="ingress_guards",
                    error=message,
                    error_code=status_code,
                    error_type=exc_name,
                    data={"exception": exc_name, "error": exc_name, "status_code": status_code, "path": request.url.path, "method": request.method, "client_host": request.client.host if request.client else None},
                    started_at=datetime.now(timezone.utc).isoformat(),
                    finished_at=datetime.now(timezone.utc).isoformat(),
                    traces=mw_traces
                )
                # A stored job is never overwritten (D32): a refused request
                # naming another's job leaves it as it was.
                for store in (self.state_store, self.durable_store):
                    if store and await store.get_state(job_id) is None:
                        await store.save_state(mw_state)
            except Exception as st_err:
                logger.debug("Failed saving middleware failure execution state: %s", st_err)

        logger.warning(
            "Middleware '%s' violation on %s %s: [%d] %s (%s)",
            self.name,
            request.method,
            request.url.path,
            status_code,
            message,
            exc_name
        )

        response_body = {
            "error": exc_name,
            "detail": message,
            "status_code": status_code
        }
        if details:
            response_body["details"] = details

        return JSONResponse(
            status_code=status_code,
            content=response_body,
            headers=headers or None
        )

    async def _run_handler_activity(self, activity_name: str, payload: Dict[str, Any]) -> Any:
        if not self.activity_executor:
            return None
        import inspect
        if hasattr(self.activity_executor, "execute_activity"):
            return await self.activity_executor.execute_activity(activity_name, payload)
        elif hasattr(self.activity_executor, "execute_async"):
            return await self.activity_executor.execute_async(activity_name, payload)
        elif hasattr(self.activity_executor, "execute"):
            if inspect.iscoroutinefunction(self.activity_executor.execute):
                return await self.activity_executor.execute(activity_name, payload)
            else:
                return self.activity_executor.execute(activity_name, payload)
        elif callable(self.activity_executor):
            if inspect.iscoroutinefunction(self.activity_executor):
                return await self.activity_executor(activity_name, payload)
            else:
                return self.activity_executor(activity_name, payload)
        return None

    async def _run_handler_activity_safe(self, activity_name: str, payload: Dict[str, Any]) -> None:
        try:
            if self.temporal_replicator and hasattr(self.temporal_replicator, "dispatch_activity"):
                await self.temporal_replicator.dispatch_activity(activity_name, payload)
            else:
                await self._run_handler_activity(activity_name, payload)
        except Exception as act_err:
            logger.warning("Background handler activity '%s' execution failed: %s", activity_name, act_err)


    async def dispatch(self, request: Request, call_next: RequestResponseEndpoint) -> Response:
        if self.should_skip(request.url.path, request.method):
            return await call_next(request)
        try:
            if self._core_middleware() is not None:
                return await self._core_process(request, call_next)
            return await self.process(request, call_next)
        except Exception as exc:
            return await self.handle_exception(request, exc)

    # --- On the engine core (decision D11) -----------------------------------
    #
    # When the engine runs on the core, a built-in's check is the core's: the
    # middleware hands the request to the core's built-in and turns a refusal
    # back into its Python exception, so `exceptions:` handlers, the recorded
    # failed job and the response stay as they are. A callable given in code,
    # or a method a subclass overrides, is a hook the core calls back for that
    # part of the check (`core_hooks`). A subclass that overrides `process`
    # replaces the built-in with its own code, which runs in Python.

    #: The `octopus_core.Engine` when the engine runs on the core; set by
    #: `OctopusLiveEngine`.
    core_engine: Optional[Any] = None
    #: Whether the core's check needs the request body / the response body.
    core_reads_body: bool = False
    core_reads_response: bool = False
    #: Whether a hook may be async; the check then runs off the event loop.
    core_hooks_async: bool = False
    #: The blueprint's top-level `auth` (D30), for an auth middleware.
    auth_mode: str = ""

    def core_config(self) -> Optional[Dict[str, Any]]:
        """This middleware as a core built-in, `{"name", "config", ...}`, or
        None to run the Python logic."""
        return None

    def core_hooks(self) -> Dict[str, Callable[..., Any]]:
        """The parts of the check the core calls back for, by hook name
        (`octopus_core.Engine.build_middleware`); see `_hook`."""
        return {}

    def _hook(self, fn: Callable[..., Any], wrap: Optional[Callable[[Exception], Exception]] = None) -> Callable[..., Any]:
        """`fn(request, *args)` as a core hook, given the request being
        checked. An exception it raises (as `wrap(ex)` when given) is raised
        once the core has answered, as the Python logic would have."""
        def hook(*args: Any) -> Any:
            call = _CORE_CALL.get()
            try:
                return call.wait(fn(call.request, *args))
            except Exception as ex:
                if call.error is None:
                    call.error = wrap(ex) if wrap else ex
                raise
        return hook

    def core_client_ip(self, request: Request) -> str:
        """The client IP the core's check sees."""
        return self.client_ip(request)

    def _overrides(self, base: type, *names: str) -> bool:
        return any(getattr(type(self), n) is not getattr(base, n) for n in names)

    def _core_middleware(self) -> Optional[Any]:
        if self.core_engine is None:
            return None
        cached = getattr(self, "_core_mw", None)
        if cached is not None and cached[0] is self.core_engine:
            return cached[1]
        cfg = self.core_config()
        mw = self.core_engine.build_middleware(cfg, self.core_hooks() or None) if cfg is not None else None
        self._core_mw = (self.core_engine, mw)
        return mw

    def client_ip(self, request: Request) -> str:
        """The client's IP. On the core, forwarded headers count only from the
        engine's `trusted_proxies` (D11)."""
        peer = request.client.host if request.client else ""
        if peer == "testclient":
            peer = "127.0.0.1"
        if self.core_engine is None:
            return peer or "127.0.0.1"
        return self.core_engine.client_ip(
            peer, request.headers.get("X-Forwarded-For", ""), request.headers.get("X-Real-IP", "")
        )

    def _core_request(self, request: Request, body: bytes = b"") -> Dict[str, Any]:
        context: Dict[str, Any] = {}
        # The caller (D30) is `auth`, `client_id` and `user_id`.
        for key in ("auth_claims", "workflow_injections", "correlation_id", "job_id",
                    "auth", "client_id", "user_id", "roles"):
            value = getattr(request.state, key, None)
            if value is not None:
                context[key] = value
        query: Dict[str, List[str]] = {}
        for k, v in request.query_params.multi_items():
            query.setdefault(k, []).append(v)
        return {
            "method": request.method,
            "path": request.url.path,
            "headers": dict(request.headers),
            "query": query,
            "client_ip": self.core_client_ip(request),
            "body": body,
            "context": context,
        }

    async def _core_process(self, request: Request, call_next: RequestResponseEndpoint) -> Response:
        mw = self._core_middleware()
        body = b""
        if self.core_reads_body and request.method.upper() in ("POST", "PUT", "PATCH"):
            body = await request.body()

            async def receive():
                return {"type": "http.request", "body": body, "more_body": False}

            request._receive = receive
        req = self._core_request(request, body)
        started = time.perf_counter()
        loop = asyncio.get_running_loop()
        call = _CoreCall(request, loop)
        token = _CORE_CALL.set(call)
        try:
            if self.core_hooks_async:
                ctx = contextvars.copy_context()
                headers, context, respond = await loop.run_in_executor(None, ctx.run, mw.before, req)
            else:
                headers, context, respond = mw.before(req)
        finally:
            _CORE_CALL.reset(token)
        if call.error is not None:
            raise call.error
        if respond is not None:
            status, content_type, content = respond
            if status >= 400:
                raise _core_refusal(status, content, headers)
            return Response(content=content, status_code=status, headers=dict(headers), media_type=content_type)
        for key, value in context.items():
            setattr(request.state, key, value)

        response = await call_next(request)
        for key, value in headers.items():
            response.headers[key] = value

        content = b""
        if self.core_reads_response and response.status_code == 200:
            async for chunk in response.body_iterator:
                content += chunk.encode("utf-8") if isinstance(chunk, str) else chunk
            out_headers = dict(response.headers)
            out_headers.pop("content-length", None)
            response = Response(content=content, status_code=response.status_code, headers=out_headers,
                                media_type=response.media_type or "application/json")

        req["context"].update(context)
        # The job the request ran (D30): the routes answer with its ID. The
        # caller, and the token's claims, are what the auth middleware after
        # this one recorded.
        for key in ("auth", "client_id", "user_id", "roles", "auth_claims"):
            value = getattr(request.state, key, None)
            if value is not None:
                req["context"].setdefault(key, value)
        job_id = response.headers.get("X-Job-ID")
        if job_id:
            req["context"].setdefault("job_id", job_id)
        mw.after(req, response.status_code, content, (time.perf_counter() - started) * 1000.0)
        return response

    async def process(self, request: Request, call_next: RequestResponseEndpoint) -> Response:
        """Override in subclasses to implement middleware behavior."""
        return await call_next(request)


def _b64url_decode(part: str) -> bytes:
    return base64.urlsafe_b64decode(part + "=" * (-len(part) % 4))


def verify_hs256_jwt(token: str, secret: str) -> Dict[str, Any]:
    """Returns the claims of an HS256 JWT signed with secret; raises ValueError otherwise (bad signature, expired, not yet valid)."""
    parts = (token or "").split(".")
    if len(parts) != 3:
        raise ValueError("malformed JWT")
    try:
        header = json.loads(_b64url_decode(parts[0]))
        claims = json.loads(_b64url_decode(parts[1]))
        signature = _b64url_decode(parts[2])
    except (ValueError, TypeError) as ex:
        raise ValueError("malformed JWT") from ex
    if not isinstance(header, dict) or header.get("alg") != "HS256" or not isinstance(claims, dict):
        raise ValueError("JWT must be HS256")
    expected = hmac.new(secret.encode(), f"{parts[0]}.{parts[1]}".encode(), hashlib.sha256).digest()
    if not hmac.compare_digest(expected, signature):
        raise ValueError("invalid JWT signature")
    now = time.time()
    if isinstance(claims.get("exp"), (int, float)) and now >= claims["exp"]:
        raise ValueError("JWT has expired")
    if isinstance(claims.get("nbf"), (int, float)) and now < claims["nbf"]:
        raise ValueError("JWT is not valid yet")
    return claims


class BearerAuthAndClaimsMiddleware(LiveMiddleware):
    """Bearer Token / JWT validation middleware with automatic token claims extraction and workflow payload enrichment."""

    def __init__(
        self,
        token_validator: Optional[Callable[[str], Dict[str, Any]]] = None,
        claims_mapper: Optional[Callable[[Dict[str, Any]], Dict[str, Any]]] = None,
        token_header: str = "Authorization",
        excludes: Optional[List[str]] = None,
        includes: Optional[List[str]] = None,
        exceptions: Optional[List[MiddlewareExceptionConfig]] = None,
        activity_executor: Optional[Any] = None,
        name: str = "BearerAuthAndClaimsMiddleware",
        **config: Any
    ):
        super().__init__(
            excludes=excludes,
            includes=includes,
            exceptions=exceptions,
            activity_executor=activity_executor,
            name=name,
            **config
        )
        # A validator registered in code wins; otherwise HS256 with jwt_secret or OCTOPUS_JWT_SECRET.
        # With neither, every token is refused.
        self.jwt_secret = config.get("jwt_secret") or os.getenv("OCTOPUS_JWT_SECRET") or None
        self.token_validator = token_validator or self._default_validator
        self.claims_mapper = claims_mapper or (lambda claims: dict(claims))
        self._custom_validator = token_validator is not None
        self._custom_mapper = claims_mapper is not None
        self.token_header = token_header

    def core_config(self) -> Optional[Dict[str, Any]]:
        if self._overrides(BearerAuthAndClaimsMiddleware, "process"):
            return None
        cfg: Dict[str, Any] = {"token_header": self.token_header}
        if self.jwt_secret:
            cfg["jwt_secret"] = self.jwt_secret
        if self.config.get("allow_anonymous"):
            cfg["allow_anonymous"] = True
        return {"name": "BearerAuthAndClaimsMiddleware", "config": cfg, "auth_mode": self.auth_mode}

    def core_hooks(self) -> Dict[str, Callable[..., Any]]:
        hooks: Dict[str, Callable[..., Any]] = {}
        if self._custom_validator or self._overrides(BearerAuthAndClaimsMiddleware, "_default_validator"):
            hooks["token_validator"] = self._hook(
                lambda request, token: self.token_validator(token),
                lambda ex: UserNotAuthenticated(f"Token validation error: {str(ex)}"))
        if self._custom_mapper:
            hooks["claims_mapper"] = self._hook(
                lambda request, claims: self.claims_mapper(claims),
                lambda ex: UserNotAuthorized(f"Claims mapping error: {str(ex)}"))
        return hooks

    def _default_validator(self, token: str) -> Dict[str, Any]:
        if not self.jwt_secret:
            raise ValueError("no token validator or jwt_secret is configured")
        return verify_hs256_jwt(token, self.jwt_secret)

    async def process(self, request: Request, call_next: RequestResponseEndpoint) -> Response:
        auth_header = request.headers.get(self.token_header) or request.headers.get(self.token_header.lower())
        if not auth_header:
            # Under `auth: any`, or with `allow_anonymous`, a request without
            # a token goes on; the engine's check decides (D30).
            if _auth_any(self.auth_mode) or self.config.get("allow_anonymous"):
                return await call_next(request)
            raise UserNotAuthenticated(f"Missing '{self.token_header}' header")

        token = auth_header
        if auth_header.lower().startswith("bearer "):
            token = auth_header[7:].strip()

        # 1. Validate & decode token
        try:
            claims = self.token_validator(token)
        except Exception as ex:
            raise UserNotAuthenticated(f"Token validation error: {str(ex)}")

        if not isinstance(claims, dict):
            claims = {"sub": str(claims)}

        # 2. Extract and map workflow injection claims
        try:
            injections = self.claims_mapper(claims)
        except Exception as ex:
            raise UserNotAuthorized(f"Claims mapping error: {str(ex)}")

        # 3. Attach claims to request state so router and engine merge into workflow data
        request.state.auth_claims = claims
        request.state.workflow_injections = injections
        # 4. The caller (D30): a person's user_id, and the application's
        # client_id when the token names one.
        request.state.auth = "jwt"
        user_id = _first_claim(claims, "user_id", "sub")
        if user_id is not None:
            request.state.user_id = user_id
        client_id = _first_claim(claims, "client_id", "azp")
        if client_id is not None:
            request.state.client_id = client_id
        # The roles the role check reads (D31).
        request.state.roles = _roles_from_claims(claims)

        return await call_next(request)


class ApiKeyAuthMiddleware(LiveMiddleware):
    """API Key verification middleware with customizable header and route exemptions."""

    #: How many found callers a lookup keeps at most (D31).
    LOOKUP_CACHE_MAX = 10_000

    def __init__(
        self,
        api_keys: Optional[Union[List[str], Set[str], str, Dict[str, Any]]] = None,
        header_name: str = "X-API-Key",
        excludes: Optional[List[str]] = None,
        includes: Optional[List[str]] = None,
        exceptions: Optional[List[MiddlewareExceptionConfig]] = None,
        activity_executor: Optional[Any] = None,
        name: str = "ApiKeyAuthMiddleware",
        **config: Any
    ):
        super().__init__(
            excludes=excludes,
            includes=includes,
            exceptions=exceptions,
            activity_executor=activity_executor,
            name=name,
            **config
        )
        # No configured keys means no request passes: there are no built-in keys to fall back on.
        # With none given, the keys in OCTOPUS_API_KEYS, each by name.
        given = dict(config)
        if api_keys is not None:
            given["api_keys"] = sorted(api_keys) if isinstance(api_keys, set) else api_keys
        keys: ApiKeys = parse_api_keys(given)
        # Keys by name (D30): the caller is known by its key's name; and its roles (D31).
        self.named_keys: Dict[str, str] = dict(keys.named)
        self.key_roles: Dict[str, List[str]] = dict(keys.roles)
        self.valid_keys: Set[str] = set(keys.listed)
        self.header_name = config.get("header_name") or header_name
        # The activity that looks up a key no static key matches (D31).
        self.lookup_activity: str = str(config.get("activity") or "").strip()
        cache = config.get("cache_seconds")
        self.cache_seconds: int = cache if isinstance(cache, int) and not isinstance(cache, bool) and cache > 0 else 0
        self._lookup_cache: Dict[str, Any] = {}
        self._missing_logged = False

    def core_config(self) -> Optional[Dict[str, Any]]:
        # A lookup activity runs here, in Python, so the middleware's
        # `exceptions` can map its own errors (D31); static keys go to the core.
        if self._overrides(ApiKeyAuthMiddleware, "process") or self.lookup_activity:
            return None
        api_keys: Any = sorted(self.valid_keys)
        if self.named_keys:
            api_keys = {name: ({"key": key, "roles": self.key_roles[name]} if name in self.key_roles else key)
                        for name, key in self.named_keys.items()}
        cfg: Dict[str, Any] = {"api_keys": api_keys, "header_name": self.header_name}
        if self.config.get("allow_anonymous"):
            cfg["allow_anonymous"] = True
        return {"name": "ApiKeyAuthMiddleware", "config": cfg, "auth_mode": self.auth_mode}

    async def process(self, request: Request, call_next: RequestResponseEndpoint) -> Response:
        req_key = request.headers.get(self.header_name) or request.headers.get(self.header_name.lower())
        if not req_key and (_auth_any(self.auth_mode) or self.config.get("allow_anonymous")):
            return await call_next(request)
        caller = self.static_caller(req_key or "")
        if caller is None and req_key and self.lookup_activity:
            caller = await self.lookup(request, req_key)
        if caller is None:
            raise InvalidApiKeyException(f"Invalid or missing '{self.header_name}' header")
        # The caller (D30): an application, so client_id, never user_id; and
        # its roles (D31).
        request.state.auth = "api_key"
        request.state.client_id, request.state.roles = caller
        return await call_next(request)

    def match(self, key: str) -> Optional[str]:
        """The client_id of the caller with `key` among the static keys: its
        name for a key given by name, else its fingerprint; None when no key
        matches. Keys are compared in constant time."""
        caller = self.static_caller(key)
        return caller[0] if caller else None

    def static_caller(self, key: str) -> Optional[Tuple[str, List[str]]]:
        """`(client_id, roles)` of the static key `key`, or None."""
        if not key:
            return None
        presented = key.encode()
        for name, k in self.named_keys.items():
            if hmac.compare_digest(k.encode(), presented):
                return name, list(self.key_roles.get(name, []))
        for k in self.valid_keys:
            if hmac.compare_digest(k.encode(), presented):
                return api_key_fingerprint(k), []
        return None

    async def lookup(self, request: Request, key: str) -> Optional[Tuple[str, List[str]]]:
        """Asks the lookup activity about `key` by its SHA-256 (D31):
        `(client_id, roles)`, or None for an unknown key. Raises
        ApiKeyLookupFailed when the activity fails, is missing or answers
        nonsense, or the activity's own error when `exceptions` maps it.
        Neither the hash nor the answer is logged or stored, apart from the
        cache of found callers."""
        digest = api_key_sha256(key)
        now = time.monotonic()
        cached = self._lookup_cache.get(digest)
        if cached is not None:
            if now - cached[0] < self.cache_seconds:
                return cached[1]
            self._lookup_cache.pop(digest, None)
        executor = self.activity_executor
        has = getattr(executor, "has_activity", None)
        if executor is None or (callable(has) and not has(self.lookup_activity)):
            if not self._missing_logged:
                self._missing_logged = True
                logger.error("ApiKeyAuthMiddleware's activity %r isn't registered; keys no static key "
                             "matches are answered 503", self.lookup_activity)
            raise ApiKeyLookupFailed()
        payload = {"key_sha256": digest, "header": self.header_name,
                   "route": request.url.path, "method": request.method}
        try:
            answer = await self._run_handler_activity(self.lookup_activity, payload)
        except Exception as ex:
            if self.find_exception_config(ex) is not None:
                if isinstance(ex, OctopusMiddlewareException):
                    raise
                # Mapped by `exceptions`: answered as mapped, 503 without a code.
                mapped = type(ex.__class__.__name__, (OctopusMiddlewareException,), {"default_code": 503})
                raise mapped(str(ex) or None) from None
            logger.error("ApiKeyAuthMiddleware's activity %r failed: %s", self.lookup_activity, ex)
            raise ApiKeyLookupFailed() from None
        try:
            caller = _caller_from_answer(answer)
        except ValueError as why:
            logger.error("ApiKeyAuthMiddleware's activity %r %s", self.lookup_activity, why)
            raise ApiKeyLookupFailed() from None
        if caller is not None and self.cache_seconds:
            if len(self._lookup_cache) >= self.LOOKUP_CACHE_MAX:
                self._lookup_cache = {h: v for h, v in self._lookup_cache.items()
                                      if now - v[0] < self.cache_seconds}
            if len(self._lookup_cache) >= self.LOOKUP_CACHE_MAX:
                oldest = min(self._lookup_cache, key=lambda h: self._lookup_cache[h][0])
                self._lookup_cache.pop(oldest, None)
            self._lookup_cache[digest] = (now, caller)
        return caller


def _caller_from_answer(answer: Any) -> Optional[Tuple[str, List[str]]]:
    """The caller a lookup activity answered (D31): None for an unknown key
    (nothing, or only nulls), else `(client_id, roles)`. Raises ValueError
    for an answer without a client_id or with roles that aren't names."""
    if hasattr(answer, "model_dump"):
        answer = answer.model_dump()
    if answer is None:
        return None
    if not isinstance(answer, dict):
        raise ValueError("answered something other than a caller or nothing")
    if all(v is None for v in answer.values()):
        return None
    client_id = answer.get("client_id")
    if not isinstance(client_id, str) or not client_id.strip():
        raise ValueError("answered without a client_id (a non-empty string)")
    roles = answer.get("roles")
    if roles is None:
        roles = []
    if not isinstance(roles, list) or not all(isinstance(r, str) and r.strip() for r in roles):
        raise ValueError("answered roles that aren't a list of names")
    return client_id, [r.strip() for r in roles]


def api_key_sha256(key: str) -> str:
    """A key's SHA-256 in lowercase hex, what a lookup activity gets (D31)."""
    return hashlib.sha256(key.encode()).hexdigest()


def _roles_from_claims(claims: Dict[str, Any]) -> List[str]:
    """Roles as a token gives them (D31): its `roles` claim, else `role`; a
    list, or one role."""
    value = claims.get("roles")
    if value is None:
        value = claims.get("role")
    if value is None:
        return []
    return [str(v) for v in value] if isinstance(value, list) else [str(value)]


class RoleAuthorizationMiddleware(LiveMiddleware):
    """Role-Based Access Control (RBAC) middleware verifying required roles against request headers or claims."""

    def __init__(
        self,
        required_roles: Optional[List[str]] = None,
        roles_header: Optional[str] = None,
        role_extractor: Optional[Callable[[Request], List[str]]] = None,
        excludes: Optional[List[str]] = None,
        includes: Optional[List[str]] = None,
        exceptions: Optional[List[MiddlewareExceptionConfig]] = None,
        activity_executor: Optional[Any] = None,
        name: str = "RoleAuthorizationMiddleware",
        **config: Any
    ):
        super().__init__(
            excludes=excludes,
            includes=includes,
            exceptions=exceptions,
            activity_executor=activity_executor,
            name=name,
            **config
        )
        self.required_roles = set(required_roles or [])
        self._role_order = list(dict.fromkeys(required_roles or []))
        # The header counts only when the blueprint (or code) names it, and
        # only for a request nobody authenticated (D31).
        self.roles_header = roles_header or "X-User-Roles"
        self.trust_roles_header = roles_header is not None
        self.role_extractor = role_extractor

    def core_config(self) -> Optional[Dict[str, Any]]:
        if self._overrides(RoleAuthorizationMiddleware, "process"):
            return None
        cfg: Dict[str, Any] = {"required_roles": self._role_order}
        if self.trust_roles_header:
            cfg["roles_header"] = self.roles_header
        return {"name": "RoleAuthorizationMiddleware", "config": cfg}

    def core_hooks(self) -> Dict[str, Callable[..., Any]]:
        if not self.role_extractor:
            return {}
        return {"role_extractor": self._hook(
            lambda request: self.role_extractor(request),
            lambda ex: UserNotAuthorized(f"Role extraction failed: {str(ex)}"))}

    async def process(self, request: Request, call_next: RequestResponseEndpoint) -> Response:
        user_roles: List[str] = []
        if self.role_extractor:
            try:
                user_roles = self.role_extractor(request)
            except Exception as err:
                raise UserNotAuthorized(f"Role extraction failed: {str(err)}")
        else:
            user_roles = self.caller_roles(request)

        if self.required_roles and not self.required_roles.intersection(set(user_roles)):
            raise UserNotAuthorized(f"User lacks required role(s): {list(self.required_roles)}")

        return await call_next(request)

    def caller_roles(self, request: Request) -> List[str]:
        """The caller's roles (D31): those the auth middleware recorded, else
        a verified token's `roles` (or `role`) claim. A caller someone
        authenticated has no others. For a request nobody authenticated, the
        roles header counts only when it was named, for a gateway that sets
        it and strips the client's."""
        state = request.state
        roles = getattr(state, "roles", None)
        if isinstance(roles, list):
            return [str(r) for r in roles]
        claims = getattr(state, "auth_claims", None)
        if isinstance(claims, dict):
            return _roles_from_claims(claims)
        if getattr(state, "auth", None) is not None or not self.trust_roles_header:
            return []
        raw_hdr = request.headers.get(self.roles_header) or request.headers.get(self.roles_header.lower())
        return [r.strip() for r in (raw_hdr or "").split(",") if r.strip()]


class CorrelationIdMiddleware(LiveMiddleware):
    """Correlation and Request ID tracking middleware injecting trace headers into requests and responses."""

    def __init__(
        self,
        header_name: str = "X-Correlation-ID",
        excludes: Optional[List[str]] = None,
        includes: Optional[List[str]] = None,
        exceptions: Optional[List[MiddlewareExceptionConfig]] = None,
        activity_executor: Optional[Any] = None,
        name: str = "CorrelationIdMiddleware",
        **config: Any
    ):
        super().__init__(
            excludes=excludes,
            includes=includes,
            exceptions=exceptions,
            activity_executor=activity_executor,
            name=name,
            **config
        )
        self.header_name = header_name

    def core_config(self) -> Optional[Dict[str, Any]]:
        if self._overrides(CorrelationIdMiddleware, "process"):
            return None
        return {"name": "CorrelationIdMiddleware", "config": {"header_name": self.header_name}}

    async def process(self, request: Request, call_next: RequestResponseEndpoint) -> Response:
        corr_id = (
            request.headers.get(self.header_name)
            or request.headers.get("X-Request-ID")
            or f"req_{int(time.time()*1000)}_{uuid.uuid4().hex[:6]}"
        )
        request.state.correlation_id = corr_id
        response = await call_next(request)
        response.headers[self.header_name] = corr_id
        return response


class RateLimitMiddleware(LiveMiddleware):
    """Declarative in-memory sliding window rate limiting middleware with dynamic tier limits,
    pluggable key extraction strategies, standard RFC 6585 headers, and breach handler activities."""

    def __init__(
        self,
        limit: int = 60,
        window_seconds: int = 60,
        key_by: str = "client_ip",
        tier_limits: Optional[Dict[str, int]] = None,
        tier_claim: Optional[str] = "customer_tier",
        tier_header: Optional[str] = "X-User-Tier",
        key_extractor: Optional[Callable[[Request], str]] = None,
        include_headers: bool = True,
        excludes: Optional[List[str]] = None,
        includes: Optional[List[str]] = None,
        exceptions: Optional[List[MiddlewareExceptionConfig]] = None,
        activity_executor: Optional[Any] = None,
        name: str = "RateLimitMiddleware",
        **config: Any
    ):
        super().__init__(
            excludes=excludes,
            includes=includes,
            exceptions=exceptions,
            activity_executor=activity_executor,
            name=name,
            **config
        )
        self.default_limit = int(limit)
        self.window_seconds = int(window_seconds)
        self.key_by = key_by
        self.tier_limits = dict(tier_limits or {})
        self.tier_claim = tier_claim or "customer_tier"
        self.tier_header = tier_header or "X-User-Tier"
        self.key_extractor = key_extractor
        self.include_headers = include_headers
        self._requests: Dict[str, List[float]] = {}

    def core_config(self) -> Optional[Dict[str, Any]]:
        if self._overrides(RateLimitMiddleware, "process"):
            return None
        return {"name": "RateLimitMiddleware", "config": {
            "limit": self.default_limit,
            "window_seconds": self.window_seconds,
            "key_by": self.key_by or "client_ip",
            "tier_limits": dict(self.tier_limits),
            "tier_claim": self.tier_claim,
            "tier_header": self.tier_header,
            "include_headers": bool(self.include_headers),
        }}

    def core_hooks(self) -> Dict[str, Callable[..., Any]]:
        hooks: Dict[str, Callable[..., Any]] = {}
        if self.key_extractor or self._overrides(RateLimitMiddleware, "_resolve_key"):
            hooks["rate_limit_key"] = self._hook(lambda request: self._resolve_key(request))
        if self._overrides(RateLimitMiddleware, "_resolve_limit"):
            hooks["rate_limit"] = self._hook(lambda request: self._resolve_limit(request))
        return hooks

    def _resolve_key(self, request: Request) -> str:
        if self.key_extractor:
            return self.key_extractor(request)

        strat = (self.key_by or "client_ip").lower()
        if strat in ("jwt_user", "user", "user_id", "sub"):
            if hasattr(request.state, "auth_claims") and isinstance(request.state.auth_claims, dict):
                claims = request.state.auth_claims
                user_id = claims.get("user_id") or claims.get("sub") or claims.get("username")
                if user_id:
                    return f"user:{user_id}"
            # Fallback if unauthenticated
            client_ip = request.headers.get("X-Forwarded-For") or (request.client.host if request.client else "unknown")
            return f"ip:{client_ip}"

        elif strat in ("api_key", "key"):
            key = request.headers.get("X-API-Key") or request.headers.get("x-api-key") or "anonymous_key"
            return f"apikey:{key}"

        elif strat in ("tenant_id", "tenant"):
            if hasattr(request.state, "auth_claims") and isinstance(request.state.auth_claims, dict):
                tenant = request.state.auth_claims.get("tenant_id")
                if tenant:
                    return f"tenant:{tenant}"
            hdr_tenant = request.headers.get("X-Tenant-ID") or "default_tenant"
            return f"tenant:{hdr_tenant}"

        elif strat in ("path", "route"):
            return f"path:{request.url.path}"

        else:  # default: client_ip
            client_ip = request.headers.get("X-Forwarded-For")
            if client_ip:
                client_ip = client_ip.split(",")[0].strip()
            elif request.client:
                client_ip = request.client.host
            else:
                client_ip = "127.0.0.1"
            return f"ip:{client_ip}"

    def _resolve_limit(self, request: Request) -> int:
        if self.tier_limits:
            tier = None
            if hasattr(request.state, "auth_claims") and isinstance(request.state.auth_claims, dict):
                claims = request.state.auth_claims
                if self.tier_claim and self.tier_claim in claims:
                    tier = str(claims[self.tier_claim])
                if not tier:
                    tier = (
                        claims.get("customer_tier")
                        or claims.get("tier")
                        or claims.get("subscription_plan")
                        or claims.get("role")
                    )
            if not tier:
                hdr_name = self.tier_header or "X-User-Tier"
                tier = request.headers.get(hdr_name) or "ANONYMOUS"

            if tier in self.tier_limits:
                return self.tier_limits[tier]
            elif tier.upper() in self.tier_limits:
                return self.tier_limits[tier.upper()]

        return self.default_limit

    async def process(self, request: Request, call_next: RequestResponseEndpoint) -> Response:
        now = time.time()
        key = self._resolve_key(request)
        max_limit = self._resolve_limit(request)
        cutoff = now - self.window_seconds

        # Get or create timestamp records for this key
        timestamps = self._requests.setdefault(key, [])
        # Evict timestamps older than current sliding window
        timestamps[:] = [ts for ts in timestamps if ts > cutoff]

        if len(timestamps) >= max_limit:
            oldest = timestamps[0]
            retry_after = max(1, int(self.window_seconds - (now - oldest)))
            reset_ts = int(now + retry_after)

            headers = {
                "Retry-After": str(retry_after),
                "X-RateLimit-Limit": str(max_limit),
                "X-RateLimit-Remaining": "0",
                "X-RateLimit-Reset": str(reset_ts)
            }
            raise RateLimitExceeded(
                message=f"Rate limit exceeded. Quota: {max_limit} req/{self.window_seconds}s. Retry in {retry_after}s.",
                code=429,
                details={
                    "limit": max_limit,
                    "window_seconds": self.window_seconds,
                    "retry_after_seconds": retry_after,
                    "rate_limited_key": key
                },
                headers=headers
            )

        # Record this request timestamp
        timestamps.append(now)
        remaining = max(0, max_limit - len(timestamps))
        reset_ts = int(timestamps[0] + self.window_seconds)

        response = await call_next(request)

        if self.include_headers:
            response.headers["X-RateLimit-Limit"] = str(max_limit)
            response.headers["X-RateLimit-Remaining"] = str(remaining)
            response.headers["X-RateLimit-Reset"] = str(reset_ts)

        return response


class IpWhitelistMiddleware(LiveMiddleware):
    """Declarative and extensible IP Whitelisting Middleware supporting exact IP addresses,
    CIDR network subnets (e.g. 192.168.1.0/24, 10.0.0.0/8), blacklist overrides,
    custom database/cache validators, route exemptions, and breach handler activities."""

    def __init__(
        self,
        allowed_ips: Optional[Union[List[str], Set[str], str]] = None,
        blocked_ips: Optional[Union[List[str], Set[str], str]] = None,
        whitelist: Optional[Union[List[str], Set[str], str]] = None,
        allow_list: Optional[Union[List[str], Set[str], str]] = None,
        blacklist: Optional[Union[List[str], Set[str], str]] = None,
        block_list: Optional[Union[List[str], Set[str], str]] = None,
        custom_validator: Optional[Callable[[str, Request], Union[bool, Awaitable[bool]]]] = None,
        ip_extractor: Optional[Callable[[Request], str]] = None,
        allow_all: bool = False,
        excludes: Optional[List[str]] = None,
        includes: Optional[List[str]] = None,
        exceptions: Optional[List[MiddlewareExceptionConfig]] = None,
        activity_executor: Optional[Any] = None,
        name: str = "IpWhitelistMiddleware",
        **config: Any
    ):
        super().__init__(
            excludes=excludes,
            includes=includes,
            exceptions=exceptions,
            activity_executor=activity_executor,
            name=name,
            **config
        )
        raw_allowed = allowed_ips if allowed_ips is not None else (whitelist if whitelist is not None else allow_list)
        raw_blocked = blocked_ips if blocked_ips is not None else (blacklist if blacklist is not None else block_list)

        self.allowed_networks: List[Union[ipaddress.IPv4Network, ipaddress.IPv6Network]] = self._parse_ip_networks(raw_allowed)
        self.blocked_networks: List[Union[ipaddress.IPv4Network, ipaddress.IPv6Network]] = self._parse_ip_networks(raw_blocked)
        self.custom_validator = custom_validator
        self.ip_extractor = ip_extractor
        self.allow_all = allow_all or ("*" in self._normalize_raw_list(raw_allowed))

    def core_config(self) -> Optional[Dict[str, Any]]:
        if self._overrides(IpWhitelistMiddleware, "process"):
            return None
        allowed = [str(n) for n in self.allowed_networks] + (["*"] if self.allow_all else [])
        return {"name": "IpWhitelistMiddleware",
                "config": {"allowed_ips": allowed, "blocked_ips": [str(n) for n in self.blocked_networks]}}

    def core_hooks(self) -> Dict[str, Callable[..., Any]]:
        if self._overrides(IpWhitelistMiddleware, "is_ip_allowed"):
            return {"ip_allowed": self._hook(lambda request, ip: self.is_ip_allowed(ip, request))}
        if self.custom_validator:
            return {"ip_validator": self._hook(lambda request, ip: self.custom_validator(ip, request))}
        return {}

    @property
    def core_hooks_async(self) -> bool:  # type: ignore[override]
        # `is_ip_allowed` is async, and so may a custom validator be.
        return bool(self.custom_validator) or self._overrides(IpWhitelistMiddleware, "is_ip_allowed")

    def core_client_ip(self, request: Request) -> str:
        return self.extract_ip(request)

    @staticmethod
    def _normalize_raw_list(val: Any) -> List[str]:
        if val is None:
            return []
        if isinstance(val, str):
            return [x.strip() for x in val.split(",") if x.strip()]
        if isinstance(val, (list, set, tuple)):
            return [str(x).strip() for x in val if str(x).strip()]
        return []

    def _parse_ip_networks(self, raw: Any) -> List[Union[ipaddress.IPv4Network, ipaddress.IPv6Network]]:
        networks = []
        for item in self._normalize_raw_list(raw):
            if item == "*":
                continue
            try:
                net = ipaddress.ip_network(item, strict=False)
                networks.append(net)
            except ValueError as ex:
                logger.warning("Invalid IP or CIDR format in IpWhitelistMiddleware: '%s' (%s)", item, ex)
        return networks

    def extract_ip(self, request: Request) -> str:
        if self.ip_extractor:
            return self.ip_extractor(request)
        if self.core_engine is not None:
            return self.client_ip(request)

        # 1. X-Forwarded-For (first IP in chain)
        xfwd = request.headers.get("X-Forwarded-For") or request.headers.get("x-forwarded-for")
        if xfwd:
            return xfwd.split(",")[0].strip()

        # 2. X-Real-IP
        xreal = request.headers.get("X-Real-IP") or request.headers.get("x-real-ip")
        if xreal:
            return xreal.strip()

        # 3. Request Client Host
        if request.client and request.client.host and request.client.host != "testclient":
            return request.client.host

        return "127.0.0.1"

    async def is_ip_allowed(self, ip_str: str, request: Request) -> bool:
        """Extensible check method. Can be overridden by subclasses to query a database, Redis, or dynamic cache."""
        try:
            ip_obj = ipaddress.ip_address(ip_str)
        except ValueError:
            return False

        # 1. Check blacklist first
        for b_net in self.blocked_networks:
            if ip_obj in b_net:
                return False

        # 2. Check custom validator callback if provided
        if self.custom_validator:
            import inspect
            if inspect.iscoroutinefunction(self.custom_validator):
                res = await self.custom_validator(ip_str, request)
            else:
                res = self.custom_validator(ip_str, request)
            if res is not None:
                return bool(res)

        # 3. Check wildcard allow all
        if self.allow_all:
            return True

        # 4. Check allowed networks list
        if self.allowed_networks:
            for a_net in self.allowed_networks:
                if ip_obj in a_net:
                    return True
            return False

        # If no networks defined and no custom validator, default allow loopback/local
        return ip_obj.is_loopback

    async def process(self, request: Request, call_next: RequestResponseEndpoint) -> Response:
        client_ip = self.extract_ip(request)
        allowed = await self.is_ip_allowed(client_ip, request)

        if not allowed:
            raise IpAccessDenied(
                message=f"Access denied: Client IP '{client_ip}' is not in the allowed IP whitelist",
                code=403,
                details={
                    "client_ip": client_ip,
                    "path": request.url.path,
                    "method": request.method
                }
            )

        return await call_next(request)


class ResponseAuditMiddleware(LiveMiddleware):
    """Post-request middleware that measures request latency and dispatches an audit activity."""

    def __init__(
        self,
        app: Optional[ASGIApp] = None,
        excludes: Optional[List[str]] = None,
        includes: Optional[List[str]] = None,
        activity: Optional[str] = None,
        is_async: Optional[bool] = None,
        activity_executor: Optional[Any] = None,
        temporal_replicator: Optional[Any] = None,
        name: Optional[str] = "ResponseAuditMiddleware",
        **config: Any
    ):
        super().__init__(
            app=app,
            excludes=excludes,
            includes=includes,
            activity_executor=activity_executor,
            temporal_replicator=temporal_replicator,
            name=name,
            **config
        )
        # Given as arguments (from beside the YAML entry's `name`) or in
        # `config`; up to 4.2.0 the defaults hid the `config` ones.
        self.activity_name = activity or config.get("activity") or "RecordResponseAuditLog"
        if is_async is None:
            is_async = config.get("async", config.get("is_async", True))
        self.is_async = bool(is_async)
        # What the activity gets (D30): `(kind, key)` pairs, the default set
        # unless `fields` is given. A blueprint's were checked when it loaded.
        self.fields = [_audit_field(e) for e in parse_audit_fields(config.get("fields"), [])]

    def core_config(self) -> Optional[Dict[str, Any]]:
        if self._overrides(ResponseAuditMiddleware, "process"):
            return None
        cfg: Dict[str, Any] = {"name": "ResponseAuditMiddleware", "activity": self.activity_name or "",
                               "async": bool(self.is_async)}
        # What the activity gets (D30); the core's default set without it.
        if self.config.get("fields") is not None:
            cfg["config"] = {"fields": self.config["fields"]}
        return cfg

    async def process(self, request: Request, call_next: RequestResponseEndpoint) -> Response:
        start_time = time.time()
        response = await call_next(request)
        duration_ms = (time.time() - start_time) * 1000

        audit_payload = self.payload(request, response, round(duration_ms, 2))

        if self.activity_name:
            if self.is_async:
                if self.temporal_replicator and hasattr(self.temporal_replicator, "dispatch_activity"):
                    asyncio.create_task(self.temporal_replicator.dispatch_activity(self.activity_name, audit_payload))
                elif self.activity_executor:
                    asyncio.create_task(self._run_handler_activity_safe(self.activity_name, audit_payload))
            else:
                if self.temporal_replicator and hasattr(self.temporal_replicator, "dispatch_activity"):
                    await self.temporal_replicator.dispatch_activity(self.activity_name, audit_payload)
                elif self.activity_executor:
                    await self._run_handler_activity(self.activity_name, audit_payload)

        return response

    def payload(self, request: Request, response: Response, duration_ms: float) -> Dict[str, Any]:
        """What the audit activity gets: each of its fields under its name,
        None when the request has no value for it (D30)."""
        state = request.state
        # The job the request ran: the routes answer with its ID.
        job_id = getattr(state, "job_id", None) or response.headers.get("X-Job-ID") or None
        out: Dict[str, Any] = {}
        for kind, key in self.fields:
            if kind == "claim":
                claims = getattr(state, "auth_claims", None)
                value = claims.get(key) if isinstance(claims, dict) else None
            elif kind == "header":
                value = request.headers.get(key) or None
            elif kind == "query":
                values = request.query_params.getlist(key)
                value = (values[0] or None) if values else None
            elif key == "job_id":
                value = job_id
            elif key == "route":
                value = request.url.path
            elif key == "method":
                value = request.method
            elif key == "status_code":
                value = response.status_code
            elif key == "duration_ms":
                value = duration_ms
            elif key == "client_ip":
                value = self.client_ip(request) or None
            else:
                value = getattr(state, key, None)
            out[key] = value
        return out


class AuthCheckMiddleware(LiveMiddleware):
    """The engine's check that someone authenticated (D30), when the engine
    runs without the core: under a blueprint's `auth: any`, after the last
    auth middleware. On a path an auth middleware covers it refuses a
    request with two credentials (400) and, unless every covering middleware
    allows anonymous callers, one no middleware recorded a caller for (401
    `UserNotAuthenticated`, naming what the path accepts). Nobody declares
    it; its refusals follow the auth middlewares' `exceptions`.

    `covers` are dicts with excludes, includes, allow_anonymous, credential
    (what a caller sends, "an X-API-Key header") and header (where it comes;
    empty when unknown)."""

    def __init__(self, covers: List[Dict[str, Any]], exceptions: Optional[List[MiddlewareExceptionConfig]] = None,
                 activity_executor: Optional[Any] = None):
        super().__init__(exceptions=exceptions, activity_executor=activity_executor, name="octopus:auth_check")
        self.covers = list(covers)

    def should_skip(self, path: str, method: str = "GET") -> bool:
        # Each auth middleware's includes and excludes decide.
        return False

    async def process(self, request: Request, call_next: RequestResponseEndpoint) -> Response:
        path = request.url.path
        covering = [c for c in self.covers
                    if not RouteMatcher.should_skip(path, c.get("excludes") or [], c.get("includes") or [])]
        if not covering:
            return await call_next(request)
        presented: List[str] = []
        seen: Set[str] = set()
        for c in covering:
            header = (c.get("header") or "").lower()
            if header and header not in seen and request.headers.get(header):
                seen.add(header)
                presented.append(c["credential"])
        if len(presented) > 1:
            raise BadRequestException(f"Send one credential, not several: this request has {' and '.join(presented)}")
        if all(c.get("allow_anonymous") for c in covering) or getattr(request.state, "auth", None) is not None:
            return await call_next(request)
        accepted: List[str] = []
        for c in covering:
            if c["credential"] not in accepted:
                accepted.append(c["credential"])
        raise UserNotAuthenticated(f"Authentication required: send {_either(accepted)}")


def auth_cover(mw: Any, code_auth: Dict[str, str]) -> Optional[Dict[str, Any]]:
    """What an auth middleware covers, for `AuthCheckMiddleware`, or None
    when `mw` isn't one. `code_auth` maps the names of middleware registered
    with `auth=True` to what a caller sends them; a name there wins."""
    name = getattr(mw, "name", None) or mw.__class__.__name__
    key = _middleware_name_key(name)
    code = next((cred for n, cred in code_auth.items() if n == name or _middleware_name_key(n) == key), None)
    config = getattr(mw, "config", None) or {}
    if code is not None:
        credential, header = (code.strip() or f"credentials for {name}"), ""
    elif isinstance(mw, BearerAuthAndClaimsMiddleware):
        header = mw.token_header
        credential = _with_article(f"{header} bearer token")
    elif isinstance(mw, ApiKeyAuthMiddleware):
        header = mw.header_name
        credential = _with_article(f"{header} header")
    else:
        return None
    return {
        "name": name,
        "excludes": list(getattr(mw, "excludes", None) or []),
        "includes": list(getattr(mw, "includes", None) or []),
        "allow_anonymous": bool(config.get("allow_anonymous")),
        "credential": credential,
        "header": header,
    }


def api_key_fingerprint(key: str) -> str:
    """The client_id of a caller whose key was given in a list (D30): `key:`
    and the first 8 hex digits of its SHA-256, enough to tell keys apart and
    see which to rotate, never enough to use."""
    return "key:" + hashlib.sha256(key.encode()).hexdigest()[:8]


def _audit_field(entry: str) -> tuple:
    if ":" in entry:
        prefix, name = (p.strip() for p in entry.split(":", 1))
        return prefix, name
    return "name", entry


def _auth_any(mode: Any) -> bool:
    return isinstance(mode, str) and mode.strip().lower() == "any"


def _first_claim(claims: Dict[str, Any], *names: str) -> Any:
    for n in names:
        if claims.get(n) is not None:
            return claims[n]
    return None


def _middleware_name_key(name: str) -> str:
    return (name or "").strip().replace("_", "").replace("-", "").lower()


def _with_article(s: str) -> str:
    return ("an " if s[:1] in "aeiouxAEIOUX" and s else "a ") + s


def _either(items: List[str]) -> str:
    if len(items) <= 1:
        return "".join(items)
    return ", ".join(items[:-1]) + " or " + items[-1]


class CoreAuthCheck(LiveMiddleware):
    """The engine's check that someone authenticated (D30), from the core:
    under a blueprint's `auth: any`, after the last auth middleware, it
    refuses a request on a path an auth middleware covers when none of them
    recorded a caller (401 `UserNotAuthenticated`, naming what the path
    accepts), or when it carries two credentials (400). Nobody declares it;
    its refusals follow the auth middlewares' `exceptions`."""

    def __init__(self, check: Any, exceptions: Optional[List[MiddlewareExceptionConfig]] = None,
                 activity_executor: Optional[Any] = None):
        super().__init__(exceptions=exceptions, activity_executor=activity_executor, name="octopus:auth_check")
        self._check = check

    def should_skip(self, path: str, method: str = "GET") -> bool:
        # Each auth middleware's includes and excludes decide, in the core.
        return False

    def _core_middleware(self) -> Optional[Any]:
        return self._check


class RedisCacheMiddleware(LiveMiddleware):
    """Declarative Redis Response Cache Middleware with sub-millisecond short-circuiting,
    composite cache keys, in-memory fallback cache, and RFC bypass headers."""

    def __init__(
        self,
        app: Optional[ASGIApp] = None,
        ttl_seconds: int = 300,
        key_strategy: Optional[List[str]] = None,
        redis_url: str = "redis://localhost:6379/0",
        cache_headers: bool = True,
        excludes: Optional[List[str]] = None,
        includes: Optional[List[str]] = None,
        exceptions: Optional[List[MiddlewareExceptionConfig]] = None,
        activity_executor: Optional[Any] = None,
        temporal_replicator: Optional[Any] = None,
        name: str = "RedisCacheMiddleware",
        **config: Any
    ):
        super().__init__(
            app=app,
            excludes=excludes,
            includes=includes,
            exceptions=exceptions,
            activity_executor=activity_executor,
            temporal_replicator=temporal_replicator,
            name=name,
            **config
        )
        self.ttl_seconds = int(ttl_seconds if ttl_seconds is not None else config.get("ttl_seconds", 300))
        self.key_strategy = list(key_strategy or config.get("key_strategy", ["route", "claim:user_id", "query"]))
        self.redis_url = str(redis_url or config.get("redis_url", "redis://localhost:6379/0"))
        self.cache_headers = cache_headers if cache_headers is not None else config.get("cache_headers", True)
        self._redis: Optional[Any] = None
        self._redis_initialized = False
        self._memory_cache: Dict[str, Dict[str, Any]] = {}

    core_reads_response = True

    def core_config(self) -> Optional[Dict[str, Any]]:
        if self._overrides(RedisCacheMiddleware, "process"):
            return None
        return {"name": "RedisCacheMiddleware", "config": {
            "ttl_seconds": self.ttl_seconds,
            "key_strategy": list(self.key_strategy),
            "redis_url": self.redis_url,
            "cache_control_headers": bool(self.cache_headers),
        }}

    def core_hooks(self) -> Dict[str, Callable[..., Any]]:
        hooks: Dict[str, Callable[..., Any]] = {}
        if self._overrides(RedisCacheMiddleware, "build_cache_key"):
            hooks["cache_key"] = self._hook(lambda request: self.build_cache_key(request))
        if self._overrides(RedisCacheMiddleware, "is_bypass_requested"):
            hooks["cache_bypass"] = self._hook(lambda request: self.is_bypass_requested(request))
        return hooks

    async def _get_redis(self) -> Optional[Any]:
        if not self._redis_initialized:
            self._redis_initialized = True
            try:
                import redis.asyncio as aioredis
                self._redis = aioredis.from_url(self.redis_url, decode_responses=False)
                await asyncio.wait_for(self._redis.ping(), timeout=0.5)
            except Exception as ex:
                logger.warning("RedisCacheMiddleware: Redis unreachable at %s (%s). Using in-memory fallback cache.", self.redis_url, ex)
                self._redis = None
        return self._redis

    def build_cache_key(self, request: Request) -> str:
        method = request.method.upper()
        route = request.url.path
        parts = ["octopus", "cache", method, route]

        claims = getattr(request.state, "auth_claims", {}) or {}
        if not isinstance(claims, dict):
            claims = {}

        for strat in self.key_strategy:
            strat_lower = strat.lower()
            if strat_lower in ("method", "route"):
                continue
            elif strat_lower.startswith("claim:"):
                claim_name = strat[6:].strip()
                val = claims.get(claim_name)
                if val is None and claim_name == "user_id":
                    val = claims.get("sub") or request.headers.get("X-User-ID")
                if val is not None:
                    parts.append(f"{claim_name}={val}")
            elif strat_lower.startswith("header:"):
                hdr_name = strat[7:].strip()
                val = request.headers.get(hdr_name)
                if val:
                    parts.append(f"{hdr_name}={val}")
            elif strat_lower == "query":
                if request.query_params:
                    sorted_params = sorted(request.query_params.items())
                    query_str = "&".join(f"{k}={v}" for k, v in sorted_params if k not in ("no_cache", "force_refresh"))
                    if query_str:
                        parts.append(f"query={query_str}")
            elif strat_lower.startswith("query:"):
                q_name = strat[6:].strip()
                val = request.query_params.get(q_name)
                if val is not None:
                    parts.append(f"{q_name}={val}")

        return ":".join(parts)

    def is_bypass_requested(self, request: Request) -> bool:
        cache_ctrl = (request.headers.get("Cache-Control") or "").lower()
        if "no-cache" in cache_ctrl or "no-store" in cache_ctrl:
            return True
        pragma = (request.headers.get("Pragma") or "").lower()
        if "no-cache" in pragma:
            return True
        qp = request.query_params
        if qp.get("no_cache") in ("1", "true", "yes") or qp.get("force_refresh") in ("1", "true", "yes"):
            return True
        return False

    async def process(self, request: Request, call_next: RequestResponseEndpoint) -> Response:
        # Only cache idempotent GET requests
        if request.method.upper() != "GET":
            return await call_next(request)

        cache_key = self.build_cache_key(request)

        # 1. Check bypass
        if self.is_bypass_requested(request):
            response = await call_next(request)
            if self.cache_headers:
                response.headers["X-Cache"] = "BYPASS"
                response.headers["X-Cache-Key"] = cache_key
            return response

        # 2. Check Cache HIT
        cached_data = None
        r = await self._get_redis()
        if r:
            try:
                cached_data = await asyncio.wait_for(r.get(cache_key), timeout=0.2)
            except Exception as ex:
                logger.debug("Redis GET error: %s", ex)
                cached_data = None

        now = time.time()
        if not cached_data and cache_key in self._memory_cache:
            entry = self._memory_cache[cache_key]
            if entry["expire_at"] > now:
                cached_data = entry["data"]
            else:
                self._memory_cache.pop(cache_key, None)

        if cached_data is not None:
            # CACHE HIT! Short-circuit immediately
            import hashlib
            short_id = hashlib.sha256(cache_key.encode()).hexdigest()[:12]
            headers = {
                "Content-Type": "application/json",
                "X-Job-ID": f"job_cached_{short_id}",
                "X-Execution-Status": "COMPLETED",
            }
            if self.cache_headers:
                headers["X-Cache"] = "HIT"
                headers["X-Cache-Key"] = cache_key
                headers["X-Cache-TTL"] = str(self.ttl_seconds)

            return Response(
                content=cached_data,
                status_code=200,
                headers=headers,
                media_type="application/json"
            )

        # 3. CACHE MISS
        response = await call_next(request)

        # Only cache 200 OK responses
        if response.status_code == 200:
            body = b""
            async for chunk in response.body_iterator:
                if isinstance(chunk, str):
                    body += chunk.encode("utf-8")
                else:
                    body += chunk

            # Write to Redis
            if r:
                try:
                    await asyncio.wait_for(r.setex(cache_key, self.ttl_seconds, body), timeout=0.5)
                except Exception as ex:
                    logger.debug("Redis SETEX error: %s", ex)

            # Write to Memory Cache
            self._memory_cache[cache_key] = {
                "data": body,
                "expire_at": now + self.ttl_seconds
            }

            headers = dict(response.headers)
            headers.pop("content-length", None)
            if self.cache_headers:
                headers["X-Cache"] = "MISS"
                headers["X-Cache-Key"] = cache_key
                headers["X-Cache-TTL"] = str(self.ttl_seconds)

            return Response(
                content=body,
                status_code=response.status_code,
                headers=headers,
                media_type=response.media_type or "application/json"
            )

        return response


class PayloadValidationMiddleware(LiveMiddleware):
    """
    Ingress middleware for intercepting and validating incoming request bodies.
    Validates JSON syntax, prevents memory flooding with max_body_size_bytes,
    and enforces required fields and headers, raising standard 400 Bad Request exceptions.
    """

    def __init__(
        self,
        app: Optional[ASGIApp] = None,
        max_body_size_bytes: int = 10485760,  # 10MB default
        require_json_body: bool = False,
        required_headers: Optional[List[str]] = None,
        required_fields: Optional[Dict[str, List[str]]] = None,
        excludes: Optional[List[str]] = None,
        includes: Optional[List[str]] = None,
        exceptions: Optional[List[MiddlewareExceptionConfig]] = None,
        activity_executor: Optional[Any] = None,
        temporal_replicator: Optional[Any] = None,
        state_store: Optional[Any] = None,
        durable_store: Optional[Any] = None,
        name: Optional[str] = None,
        **config: Any
    ):
        super().__init__(
            app=app,
            excludes=excludes,
            includes=includes,
            exceptions=exceptions,
            activity_executor=activity_executor,
            temporal_replicator=temporal_replicator,
            state_store=state_store,
            durable_store=durable_store,
            name=name or "PayloadValidationMiddleware",
            **config
        )
        self.max_body_size = int(max_body_size_bytes or config.get("max_body_size_bytes", 10485760))
        self.require_json_body = bool(require_json_body if require_json_body is not None else config.get("require_json_body", False))
        self.required_headers = list(required_headers or config.get("required_headers", []))
        if isinstance(required_fields, (dict, list)):
            self.required_fields = required_fields
        elif isinstance(config.get("required_fields"), (dict, list)):
            self.required_fields = config.get("required_fields")
        else:
            self.required_fields = {}

    core_reads_body = True

    def core_config(self) -> Optional[Dict[str, Any]]:
        if self._overrides(PayloadValidationMiddleware, "process"):
            return None
        return {"name": "PayloadValidationMiddleware", "config": {
            "max_body_size_bytes": self.max_body_size,
            "require_json_body": self.require_json_body,
            "required_headers": list(self.required_headers),
            "required_fields": self.required_fields,
        }}

    async def process(self, request: Request, call_next: RequestResponseEndpoint) -> Response:
        method = request.method.upper()
        path = request.url.path

        # 1. Check required headers
        for req_hdr in self.required_headers:
            if req_hdr.lower() not in [h.lower() for h in request.headers.keys()]:
                raise BadRequestException(
                    message=f"Missing required request header: '{req_hdr}'",
                    details={"missing_header": req_hdr}
                )

        # 2. Check Content-Length header against max payload size
        content_length = request.headers.get("content-length")
        if content_length:
            try:
                cl_val = int(content_length)
                if cl_val > self.max_body_size:
                    raise PayloadTooLargeException(
                        message=f"Request payload size ({cl_val} bytes) exceeds maximum permitted limit ({self.max_body_size} bytes)",
                        details={"content_length": cl_val, "max_allowed": self.max_body_size}
                    )
            except ValueError:
                raise MalformedJsonException(message="Invalid Content-Length header value")

        # 3. For mutating requests, validate body and JSON formatting
        if method in ("POST", "PUT", "PATCH"):
            raw_body = await request.body()

            if len(raw_body) > self.max_body_size:
                raise PayloadTooLargeException(
                    message=f"Request payload size ({len(raw_body)} bytes) exceeds maximum permitted limit ({self.max_body_size} bytes)",
                    details={"body_size": len(raw_body), "max_allowed": self.max_body_size}
                )

            content_type = (request.headers.get("content-type") or "").lower()
            is_json_declared = "application/json" in content_type or "+json" in content_type

            if self.require_json_body and not is_json_declared and len(raw_body) > 0:
                raise BadRequestException(
                    message="Content-Type must be application/json for this endpoint",
                    details={"content_type": content_type}
                )

            parsed_json = None
            if len(raw_body) > 0 and (is_json_declared or self.require_json_body):
                try:
                    parsed_json = json.loads(raw_body.decode("utf-8"))
                except (json.JSONDecodeError, UnicodeDecodeError) as err:
                    raise MalformedJsonException(
                        message=f"Invalid or malformed JSON payload: {err}",
                        details={"parse_error": str(err)}
                    )

            # Validate required fields if configured
            if isinstance(parsed_json, dict):
                req_fields = []
                if isinstance(self.required_fields, list):
                    req_fields = self.required_fields
                elif isinstance(self.required_fields, dict):
                    req_fields = (
                        self.required_fields.get(path)
                        or self.required_fields.get(path.rstrip("/"))
                        or next((v for k, v in self.required_fields.items() if path.endswith(k.rstrip("/")) or fnmatch.fnmatch(path, k)), [])
                    )
                for f in req_fields:
                    if f not in parsed_json or parsed_json[f] is None or (isinstance(parsed_json[f], str) and parsed_json[f].strip() == ""):
                        raise MissingRequiredFieldException(
                            message=f"Missing required field '{f}' in request body",
                            details={"field": f, "route": path}
                        )

            # Rewind stream for downstream handlers
            async def receive():
                return {"type": "http.request", "body": raw_body, "more_body": False}
            request._receive = receive

        return await call_next(request)


# Standard Aliases
BadRequestMiddleware = PayloadValidationMiddleware
ValidationMiddleware = PayloadValidationMiddleware
InputValidationMiddleware = PayloadValidationMiddleware




