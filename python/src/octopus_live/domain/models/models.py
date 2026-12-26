import os
from dataclasses import dataclass, field as dc_field
from datetime import datetime, timezone
from enum import Enum
from typing import Any, Dict, List, Optional
from pydantic import BaseModel
from pydantic import Field as PydanticField


class ExecutionStatus(str, Enum):
    IDLE = "IDLE"
    RUNNING = "RUNNING"
    COMPLETED = "COMPLETED"
    FAILED = "FAILED"
    ROLLED_BACK = "ROLLED_BACK"
    CANCELLED = "CANCELLED"
    # Paused at an `await_signal` step until its signal arrives (decision
    # D24). Only on the core.
    AWAITING_SIGNAL = "AWAITING_SIGNAL"


@dataclass
class StepCondition:
    rule: Optional[str] = None
    operator: Optional[str] = None
    field: Optional[str] = None
    value: Any = None
    rules: List[Dict[str, Any]] = dc_field(default_factory=list)
    match: str = "all"
    rule_type: Optional[str] = None
    then_steps: List["WorkflowStep"] = dc_field(default_factory=list)
    else_steps: List["WorkflowStep"] = dc_field(default_factory=list)


@dataclass
class WorkflowStep:
    id: str
    activity: Optional[str] = None
    description: Optional[str] = None
    # Seconds an activity call may take; 0 is no limit (decision D17).
    timeout_seconds: int = 0
    delay_seconds: float = 0.0
    compensation: Optional[str] = None
    condition: Optional[StepCondition] = None
    loop: Optional[Dict[str, Any]] = None
    for_each: Optional[Dict[str, Any]] = None
    retry_policy: Optional[Dict[str, Any]] = None
    jump_to: Optional[str] = None
    jump_to_step_index: Optional[int] = None
    rewind_to_step_index: Optional[int] = None
    is_async: bool = False
    compensate: bool = False
    rollback: bool = False
    trigger_compensation: bool = False
    terminate: bool = False
    settle: bool = False
    reason: Optional[str] = None
    # On a settle/terminate step: the code a declared route answers when the
    # job settles there, 200-299 (decision D29). None: the route's own code.
    status_code: Optional[int] = None
    dynamic_branching: Optional[Dict[str, Any]] = None
    is_output: bool = False
    # A pivot is the point of no return: once it has run, earlier steps are
    # no longer compensated if a later step fails (decision D9).
    pivot: bool = False
    # The only data fields (plus job_id) a background step gets. Empty: all
    # the data except masked fields.
    input: List[str] = dc_field(default_factory=list)
    exceptions: List["MiddlewareExceptionConfig"] = dc_field(default_factory=list)
    mask_fields: List[str] = dc_field(default_factory=list)
    masking: Optional["MaskingConfig"] = None
    # A wait for a signal (decision D24): the signal's name, or the long
    # form's mapping, passed to the core as written. The core reads and
    # checks it; the Python engine refuses it (`validate`).
    await_signal: Any = None
    human_step: Any = None


@dataclass
class MaskingConfig:
    enabled: bool = True
    fields: List[str] = dc_field(default_factory=list)
    # Empty when not given, so a block without one (a step's, say) doesn't
    # reset a mask_value set elsewhere to the default; the default,
    # "********", is get_mask_config's (the tutorial's 17).
    mask_value: str = ""


@dataclass
class TelemetryConfig:
    mask_fields: List[str] = dc_field(default_factory=list)
    masking: Optional[MaskingConfig] = None


@dataclass
class FileSpec:
    """A file a route takes (`files:`, decision D43)."""
    name: str
    max_size: int = 10 * 1024 * 1024
    types: List[str] = dc_field(default_factory=list)
    required: bool = True
    multiple: bool = False
    max_count: int = 10
    keep: float = 3600.0


@dataclass
class ApiEndpointConfig:
    route: str
    method: str = "POST"
    input_model: Optional[str] = None
    output_model: Optional[str] = None
    status_code: int = 200
    summary: Optional[str] = None
    description: Optional[str] = None
    tags: List[str] = dc_field(default_factory=list)
    steps: List[WorkflowStep] = dc_field(default_factory=list)
    files: List[FileSpec] = dc_field(default_factory=list)


@dataclass
class MiddlewareExceptionConfig:
    exception: str
    code: int = 400
    # Whether the blueprint gave `code` (400 is only the default): only a
    # 4xx code given for a named error stops its retries (D35). The YAML
    # loader says; an entry built in code counts any code but the default.
    code_given: Optional[bool] = None
    message: Optional[str] = None
    activity: Optional[str] = None
    is_async: bool = False
    headers: Dict[str, str] = dc_field(default_factory=dict)

    def __post_init__(self) -> None:
        if self.code_given is None:
            self.code_given = self.code != 400


@dataclass
class MiddlewareConfig:
    name: str
    type: str = "pre-request"
    activity: Optional[str] = None
    # None when the blueprint doesn't say, so the middleware's own default holds.
    is_async: Optional[bool] = None
    excludes: List[str] = dc_field(default_factory=list)
    includes: List[str] = dc_field(default_factory=list)
    exceptions: List[MiddlewareExceptionConfig] = dc_field(default_factory=list)
    config: Dict[str, Any] = dc_field(default_factory=dict)


@dataclass
class GlobalExceptionHandlerConfig:
    activity: Optional[str] = None
    code: int = 500
    message: Optional[str] = None
    is_async: bool = False
    include_stack_trace: bool = True
    headers: Dict[str, str] = dc_field(default_factory=dict)


@dataclass
class ErrorHandlingConfig:
    global_handler: Optional[GlobalExceptionHandlerConfig] = None


# --- D30: who called, and how ---

#: The names an audit's `fields` may list.
AUDIT_FIELD_NAMES = ("job_id", "route", "method", "status_code", "duration_ms",
                     "client_ip", "auth", "client_id", "user_id", "roles")
#: The audit payload without `fields`, the same in every engine.
DEFAULT_AUDIT_FIELDS = ("job_id", "route", "method", "status_code", "duration_ms",
                        "auth", "client_id", "user_id")
#: Headers an audit never records; the auth middlewares' own headers too.
AUDIT_CREDENTIAL_HEADERS = ("Authorization", "Cookie", "Proxy-Authorization", "X-API-Key")


#: The environment variable an API key middleware reads its keys from when
#: its config gives none: `name=key` pairs (or `name=key:role1|role2`,
#: D31), separated by commas.
API_KEYS_ENV = "OCTOPUS_API_KEYS"


@dataclass
class ApiKeys:
    """An API key middleware's keys: those given in a list (a caller with one
    is its fingerprint), those given by name (a caller with one is its
    name), and the roles of named keys, by name (D31)."""
    listed: List[str] = dc_field(default_factory=list)
    named: Dict[str, str] = dc_field(default_factory=dict)
    roles: Dict[str, List[str]] = dc_field(default_factory=dict)


def _quote(name: str) -> str:
    return '"' + name.replace("\\", "\\\\").replace('"', '\\"') + '"'


def _check_role(name: str, role: str) -> str:
    """A role of a named key: not empty, and without `,`, `:` or `|`, which
    separate keys and roles in `OCTOPUS_API_KEYS` (D31)."""
    role = role.strip()
    if not role:
        raise ValueError(f"API key {_quote(name)} has an empty role")
    if any(c in role for c in ",:|"):
        raise ValueError(f"API key {_quote(name)} has a role holding ',', ':' or '|'")
    return role


def _key_string(name: str, value: Any) -> str:
    if value is None or value == "":
        raise ValueError(f"API key {_quote(name)} is empty")
    if not isinstance(value, str):
        raise ValueError(f"API key {_quote(name)} must be a string")
    return value


def _add_named_key(keys: ApiKeys, name: str, key: str, roles: List[str]) -> None:
    for other, k in keys.named.items():
        if k == key:
            raise ValueError(f"API keys {_quote(other)} and {_quote(name)} are the same key; "
                             "give each caller its own")
    keys.named[name] = key
    if roles:
        keys.roles[name] = roles


def parse_api_keys_env(value: Optional[str]) -> ApiKeys:
    """The keys in `OCTOPUS_API_KEYS`: `name=key` or `name=key:role1|role2`
    pairs separated by commas, in their order. Spaces around a name, key or
    role are dropped, and so are empty entries; a key may hold `=` but not
    `,`, `:` or `|`. Raises ValueError for an entry without a name, an empty
    key, a key with `|`, an empty role, a name used twice and one key under
    two names. A message never shows a key."""
    keys = ApiKeys()
    entries = [e.strip() for e in (value or "").split(",")]
    for i, entry in enumerate([e for e in entries if e], start=1):
        name, eq, rest = entry.partition("=")
        name = name.strip()
        if not eq or not name:
            raise ValueError(f"{API_KEYS_ENV}: entry {i} has no name; write name=key")
        key, colon, roles_text = rest.partition(":")
        key = key.strip()
        try:
            if not key:
                raise ValueError(f"API key {_quote(name)} is empty")
            if "|" in key:
                raise ValueError(f"API key {_quote(name)} holds ':' or '|', which are kept for roles")
            roles = [_check_role(name, r) for r in roles_text.split("|")] if colon else []
            if name in keys.named:
                raise ValueError(f"API key {_quote(name)} is given twice")
            _add_named_key(keys, name, key, roles)
        except ValueError as ex:
            raise ValueError(f"{API_KEYS_ENV}: {ex}") from None
    return keys


def parse_api_keys(config: Dict[str, Any], env: Optional[str] = None,
                   use_environment: bool = True) -> ApiKeys:
    """An API key middleware's keys, as the core reads them. `api_keys` wins
    over `valid_keys`; each may be a list or a map from a name to a key
    (D30), or to `{key, roles}` (D31). With neither, those in
    `OCTOPUS_API_KEYS` (or `env`), as `jwt_secret` falls back to
    `OCTOPUS_JWT_SECRET`. Raises ValueError for a map with an empty name or
    key, a key that isn't a string, one key under two names, and roles that
    aren't a list of plain names."""
    given = config.get("api_keys")
    if given is None:
        given = config.get("valid_keys")
    if given is None:
        if not use_environment:
            return ApiKeys()
        return parse_api_keys_env(env if env is not None else os.getenv(API_KEYS_ENV))
    if isinstance(given, str):
        return ApiKeys(listed=[given] if given else [])
    if isinstance(given, (list, tuple, set)):
        return ApiKeys(listed=[str(k) for k in given if isinstance(k, str) and k])
    if not isinstance(given, dict):
        return ApiKeys()
    keys = ApiKeys()
    for name, entry in given.items():
        name = str(name or "")
        if not name.strip():
            raise ValueError("an API key's name can't be empty")
        if isinstance(entry, dict):
            other = next((k for k in entry if k not in ("key", "roles")), None)
            if other is not None:
                raise ValueError(f"API key {_quote(name)} has {_quote(str(other))}; give only key and roles")
            key = _key_string(name, entry.get("key"))
            raw_roles = entry.get("roles")
            if raw_roles is None:
                roles: List[str] = []
            elif isinstance(raw_roles, list) and all(isinstance(r, str) for r in raw_roles):
                roles = [_check_role(name, r) for r in raw_roles]
            else:
                raise ValueError(f"the roles of API key {_quote(name)} must be a list of names")
        else:
            key, roles = _key_string(name, entry), []
        _add_named_key(keys, name, key, roles)
    return keys


def _middleware_name_key(name: str) -> str:
    return str(name or "").strip().lower().replace("_", "").replace("-", "")


def _auth_kind(name: str) -> Optional[str]:
    key = _middleware_name_key(name)
    if key in ("bearerauthandclaimsmiddleware", "bearerauth", "bearerauthandclaims",
               "bearerauthmiddleware", "jwtauthmiddleware", "jwtauth"):
        return "jwt"
    if key in ("apikeyauthmiddleware", "apikeyauth", "apikey", "apikeyauthmw"):
        return "api_key"
    return None


def _is_audit(mw: "MiddlewareConfig") -> bool:
    key = _middleware_name_key(mw.name)
    if key in ("responseauditmiddleware", "responseaudit", "auditlogmiddleware", "auditmiddleware"):
        return True
    return mw.type == "post-request" and bool(mw.activity)


def parse_audit_fields(value: Any, credential_headers: List[str] = ()) -> List[str]:
    """An audit's `fields` (D30): the default set when None. Raises
    ValueError, as the core refuses them, for a value that isn't a list of
    strings, an unknown name or prefix, two fields arriving under one name,
    or a header in `credential_headers` (lowercase)."""
    if value is None:
        return list(DEFAULT_AUDIT_FIELDS)
    if not isinstance(value, list):
        raise ValueError("fields must be a list")
    out: List[str] = []
    keys: List[str] = []
    for item in value:
        if not isinstance(item, str):
            raise ValueError(f"audit field {item!r} is not a string")
        entry = item.strip()
        if ":" in entry:
            prefix, name = (p.strip() for p in entry.split(":", 1))
            if prefix not in ("claim", "header", "query"):
                raise ValueError(f"unknown audit field prefix {prefix!r} in {entry!r}; use claim:, header: or query:")
            if not name:
                raise ValueError(f"audit field {entry!r} names nothing")
            if prefix == "header" and name.lower() in credential_headers:
                raise ValueError(
                    f"audit field {entry!r} would record a credential; an audit never records the {name} header")
            key = name
        elif entry in AUDIT_FIELD_NAMES:
            key = entry
        else:
            raise ValueError(
                f"unknown audit field {entry!r}; use one of {', '.join(AUDIT_FIELD_NAMES)}, "
                "or claim:, header: or query:")
        if key in keys:
            raise ValueError(f"two audit fields arrive as {key!r}; list each name once")
        keys.append(key)
        out.append(entry)
    return out


@dataclass
class WorkflowBlueprint:
    workflow_name: str
    version: str = "1.0.0"
    namespace: str = "default"
    description: str = ""
    mode: str = "sync"
    compensation_mode: str = "sync"
    allowed_initiator_roles: List[str] = dc_field(default_factory=list)
    # How the auth middlewares covering a path combine (D30): "all" (the
    # default when empty) or "any". Kept as written, so `validate` names a
    # wrong value.
    auth: Any = ""
    middlewares: List[MiddlewareConfig] = dc_field(default_factory=list)
    steps: List[WorkflowStep] = dc_field(default_factory=list)
    api: List[ApiEndpointConfig] = dc_field(default_factory=list)
    persistence: Dict[str, Any] = dc_field(default_factory=dict)
    metadata: Dict[str, Any] = dc_field(default_factory=dict)
    masking: Optional[MaskingConfig] = None
    telemetry: Optional[TelemetryConfig] = None
    redaction: Optional[MaskingConfig] = None
    error_handling: Optional[ErrorHandlingConfig] = None
    global_exception_handler: Optional[GlobalExceptionHandlerConfig] = None

    def validate(self, signal_waits: bool = False) -> None:
        """Refuses the keys no engine runs, so they fail when the blueprint
        loads instead of seeming to work. The core, Go and Java refuse
        ``allowed_initiator_roles`` the same way.

        ``signal_waits``: whether the engine waits for signals (decision
        D24), as the core does. Without it, ``await_signal`` and
        ``human_step`` are refused; with it, the core checks them.

        Raises ValueError naming the key and what to use instead.
        """
        if self.allowed_initiator_roles:
            key = "allowed_initiator_roles"
            if "allowed_initiator_roles" not in self.metadata and "allowed_roles" in self.metadata:
                key = "allowed_roles"
            raise ValueError(
                f"blueprint {self.workflow_name!r}: {key} is not supported; use an auth middleware,"
                " such as BearerAuthAndClaimsMiddleware with RoleAuthorizationMiddleware"
            )
        for steps in [self.steps] + [ep.steps for ep in self.api or []]:
            if not signal_waits:
                self._refuse_signal_waits(steps)
            self._check_settle_steps(steps)
        self._check_auth_settings()

    def _check_auth_settings(self) -> None:
        """D30's load checks, as the core makes them: the top-level `auth`,
        API keys by name, and an audit's `fields`."""
        auth = self.auth.strip().lower() if isinstance(self.auth, str) else self.auth
        if auth not in ("", "all", "any", None):
            raise ValueError(f"blueprint {self.workflow_name!r}: auth must be all or any, not {self.auth!r}")
        credential_headers = [h.lower() for h in AUDIT_CREDENTIAL_HEADERS]
        for mw in self.middlewares:
            kind = _auth_kind(mw.name)
            where = f"blueprint {self.workflow_name!r} middleware {mw.name!r}"
            if kind == "api_key":
                try:
                    parse_api_keys(mw.config)
                except ValueError as ex:
                    raise ValueError(f"{where}: {ex}") from None
                cache = mw.config.get("cache_seconds")
                if cache is not None and (isinstance(cache, bool) or not isinstance(cache, int) or cache < 0):
                    raise ValueError(f"{where}: cache_seconds must be a whole number of seconds, 0 or more")
                credential_headers.append(str(mw.config.get("header_name") or "X-API-Key").lower())
            elif kind == "jwt":
                credential_headers.append(str(mw.config.get("token_header") or "Authorization").lower())
        for mw in self.middlewares:
            if _is_audit(mw):
                where = f"blueprint {self.workflow_name!r} middleware {mw.name!r}"
                try:
                    parse_audit_fields(mw.config.get("fields"), credential_headers)
                except ValueError as ex:
                    raise ValueError(f"{where}: {ex}") from None

    def _check_settle_steps(self, steps: List[WorkflowStep]) -> None:
        """What a settle step can't do (decision D29), refused as the core
        refuses it, naming the step."""
        for step in steps or []:
            where = f"blueprint {self.workflow_name!r} step {step.id!r}"
            settles = step.settle or step.terminate
            rolls_back = step.compensate or step.rollback or step.trigger_compensation
            code = step.status_code
            if code is not None and rolls_back and not settles:
                # D34: a compensate step's code is its rollback's answer.
                if isinstance(code, bool) or not isinstance(code, int) or not 400 <= code <= 599:
                    raise ValueError(
                        f"{where}: a compensate step's status_code must be from 400 to 599; a rolled-back job is a failure"
                    )
            elif code is not None:
                if not settles:
                    raise ValueError(f"{where}: status_code is only for a settle, terminate or compensate step")
                if isinstance(code, bool) or not isinstance(code, int) or not 200 <= code <= 299:
                    raise ValueError(
                        f"{where}: a settle step's status_code must be from 200 to 299; a settled job is"
                        " COMPLETED, and a failure takes its code from exceptions"
                    )
            then_steps = step.condition.then_steps if step.condition is not None else []
            else_steps = step.condition.else_steps if step.condition is not None else []
            if settles:
                keys = [k for k, present in (
                    ("condition", step.condition is not None),
                    ("then_steps", bool(then_steps)),
                    ("else_steps", bool(else_steps)),
                ) if present]
                if keys:
                    raise ValueError(
                        f"{where}: a settle or terminate step can't have {', '.join(keys)}; it settles before"
                        " any condition is checked. To settle only sometimes, put the settle step in a"
                        " branch: then_steps: [{id: stop, settle: true}]"
                    )
            self._check_settle_steps(then_steps)
            self._check_settle_steps(else_steps)

    def has_signal_waits(self) -> bool:
        """Whether a step anywhere waits for a signal (decision D24)."""
        def waits(steps: List[WorkflowStep]) -> bool:
            for step in steps or []:
                if any(getattr(step, k, None) not in (None, "") for k in ("await_signal", "human_step")):
                    return True
                if step.condition is not None and (waits(step.condition.then_steps) or waits(step.condition.else_steps)):
                    return True
            return False
        return any(waits(steps) for steps in [self.steps] + [ep.steps for ep in self.api or []])

    def _refuse_signal_waits(self, steps: List[WorkflowStep]) -> None:
        # The Python engine doesn't wait (D24 is on the core): the steps after
        # the wait would run without the signal, so an approval would be
        # skipped silently.
        for step in steps or []:
            for key in ("await_signal", "human_step"):
                if getattr(step, key, None) not in (None, ""):
                    raise ValueError(
                        f"blueprint {self.workflow_name!r}, step {step.id!r}: {key} needs the core"
                        " (decision D24): the Python engine doesn't wait, so the steps after it would run"
                        " without the signal. Run on the core (install octopus-core; engine=\"core\"), or"
                        " split the workflow at this step and start the second part when the signal arrives"
                    )
            if step.condition is not None:
                self._refuse_signal_waits(step.condition.then_steps)
                self._refuse_signal_waits(step.condition.else_steps)

    def get_mask_config(self, step: Optional[WorkflowStep] = None) -> tuple[List[str], str]:
        mask_value = "********"
        fields = []
        seen = set()

        def add_fields(f_list):
            nonlocal mask_value
            if not f_list:
                return
            for f in f_list:
                trimmed = str(f).strip()
                if trimmed and trimmed.lower() not in seen:
                    seen.add(trimmed.lower())
                    fields.append(trimmed)

        # 1. Top-level masking
        if self.masking and getattr(self.masking, "enabled", True):
            if getattr(self.masking, "mask_value", None):
                mask_value = self.masking.mask_value
            add_fields(getattr(self.masking, "fields", []))

        # 2. Telemetry masking
        if self.telemetry:
            if self.telemetry.masking and getattr(self.telemetry.masking, "enabled", True):
                if getattr(self.telemetry.masking, "mask_value", None):
                    mask_value = self.telemetry.masking.mask_value
                add_fields(getattr(self.telemetry.masking, "fields", []))
            if getattr(self.telemetry, "mask_fields", None):
                add_fields(self.telemetry.mask_fields)

        # 3. Redaction
        if self.redaction and getattr(self.redaction, "enabled", True):
            if getattr(self.redaction, "mask_value", None):
                mask_value = self.redaction.mask_value
            add_fields(getattr(self.redaction, "fields", []))

        # 4. Step-level masking
        if step:
            if getattr(step, "masking", None) and getattr(step.masking, "enabled", True):
                if getattr(step.masking, "mask_value", None):
                    mask_value = step.masking.mask_value
                add_fields(getattr(step.masking, "fields", []))
            if getattr(step, "mask_fields", None):
                add_fields(step.mask_fields)

        return fields, mask_value

    def step_mask_config(self, step: Optional[WorkflowStep] = None) -> tuple[List[str], str]:
        """What a step's payloads are masked with: every field masked
        anywhere in the blueprint (a step's fields are hidden in every step,
        not only its own), and the step's own `mask_value` when its
        `masking` sets one, else the blueprint's. The live stream and traces
        use it (the tutorial's 16 and 17)."""
        fields, mask_value = self.all_mask_fields()
        own = getattr(step, "masking", None) if step is not None else None
        if own is not None and getattr(own, "enabled", True) and getattr(own, "mask_value", None):
            mask_value = own.mask_value
        return fields, mask_value

    def mask_value_for_step_id(self, step_id: str) -> str:
        """The `mask_value` a stored trace is masked with: its step's own (a
        `<step>.compensation` trace counts as its step's), found in branches
        and declared routes too, else the blueprint's."""
        wanted = step_id[: -len(".compensation")] if step_id.endswith(".compensation") else step_id

        def find(steps: List[WorkflowStep]) -> Optional[WorkflowStep]:
            for st in steps:
                if st.id == wanted:
                    return st
                if st.condition:
                    found = find(st.condition.then_steps) or find(st.condition.else_steps)
                    if found:
                        return found
            return None

        step = find(self.steps)
        for ep in self.api:
            step = step or find(ep.steps)
        return self.step_mask_config(step)[1]

    def all_mask_fields(self) -> tuple[List[str], str]:
        """Every field masked anywhere in the blueprint: top level and every
        step, including branches and declared routes."""
        fields, mask_value = self.get_mask_config()
        seen = {f.lower() for f in fields}

        def walk(steps: List[WorkflowStep]) -> None:
            for st in steps:
                for f in self.get_mask_config(st)[0]:
                    if f.lower() not in seen:
                        seen.add(f.lower())
                        fields.append(f)
                if st.condition:
                    walk(st.condition.then_steps)
                    walk(st.condition.else_steps)

        walk(self.steps)
        for ep in self.api:
            walk(ep.steps)
        return fields, mask_value


# The trace activity of the step that settled a job, in both engines.
SETTLE_ACTIVITY = "terminate_settle"


@dataclass
class StepExecutionTrace:
    step_id: str
    activity_name: Optional[str] = None
    status: str = "COMPLETED"
    is_async: bool = False
    input_payload: Dict[str, Any] = dc_field(default_factory=dict)
    output_payload: Dict[str, Any] = dc_field(default_factory=dict)
    error_message: Optional[str] = None
    started_at: str = dc_field(default_factory=lambda: datetime.now(timezone.utc).isoformat())
    finished_at: str = dc_field(default_factory=lambda: datetime.now(timezone.utc).isoformat())
    duration_ms: float = 0.0
    attempts: int = 1


@dataclass
class ExecutionState:
    job_id: str
    workflow_name: str
    status: ExecutionStatus = ExecutionStatus.IDLE
    route: Optional[str] = None
    method: Optional[str] = None
    current_step_id: Optional[str] = None
    current_index: int = 0
    total_steps: int = 0
    data: Dict[str, Any] = dc_field(default_factory=dict)
    output_data: Optional[Dict[str, Any]] = None
    traces: List[StepExecutionTrace] = dc_field(default_factory=list)
    started_at: str = dc_field(default_factory=lambda: datetime.now(timezone.utc).isoformat())
    finished_at: Optional[str] = None
    error: Optional[str] = None
    error_code: Optional[int] = None
    error_type: Optional[str] = None
    client_host: Optional[str] = None
    duration_ms: Optional[float] = None
    # The HTTP code the request that ran the job was answered with (decision
    # D29): a declared route's or its settle step's, the failure's, or 202 for
    # /initiate. None until the job is answered, and for one started from code.
    status_code: Optional[int] = None
    # The headers of the `exceptions` entry or global handler that mapped the
    # job's failure, which its answer carries (the tutorial's issue 1).
    error_headers: Dict[str, str] = dc_field(default_factory=dict)
    # The unmasked output a declared api: route responds with. Everything
    # else about a job is masked (decision D5); stores never persist this.
    route_output: Optional[Dict[str, Any]] = dc_field(default=None, repr=False, compare=False)



class BaseWorkflowPayload(BaseModel):
    job_id: Optional[str] = PydanticField(None, description="Unique tracking and correlation identifier")
    submitted_by_id: Optional[str] = PydanticField(None, description="Initiator identity")


class BaseWorkflowResponse(BaseModel):
    job_id: str
    workflow_name: str
    status: str
    data: Dict[str, Any]
    traces: List[Dict[str, Any]] = PydanticField(default_factory=list)
