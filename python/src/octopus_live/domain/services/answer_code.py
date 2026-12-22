"""The HTTP code a request that ran a job answers with (decision D29), as the
core works it out: the router answers with it and the job records it."""

from typing import Optional

from ..models.models import SETTLE_ACTIVITY, ExecutionState, ExecutionStatus, StepExecutionTrace


def error_status_code(error: Optional[str]) -> int:
    """The code for a failure with no code of its own, from its message."""
    if not error:
        return 500
    err = str(error).lower()
    if any(k in err for k in ("authentication failed", "unauthorized", "invalid credential", "credentials", "unauthenticated", "invalid token")):
        return 401
    if any(k in err for k in ("forbidden", "access denied", "not authorized", "access_denied", "lacks role", "lacks permission")):
        return 403
    if any(k in err for k in ("not found", "does not exist", "job not found")):
        return 404
    if any(k in err for k in ("rate limit", "too many requests")):
        return 429
    if any(k in err for k in ("invalid", "validation", "bad request", "missing", "malformed", "required")):
        return 400
    return 500


#: The refusals of a repeated job ID (decision D32), with their codes.
JOB_ID_REFUSALS = {"JobIdInUse": 409, "JobIdReused": 422, "JobInProgress": 409}


def is_job_id_refusal(state: ExecutionState) -> bool:
    """A request refused for its repeated job ID (decision D32): it holds
    nothing of the job it named, and it is never stored."""
    return (
        state.status == ExecutionStatus.FAILED
        and state.error_type in JOB_ID_REFUSALS
        and state.error_code == JOB_ID_REFUSALS[state.error_type]
    )


def failure_code(state: ExecutionState) -> int:
    """A failed job's answer: its error code, else one from its message."""
    return state.error_code if state.error_code is not None else error_status_code(state.error)


def settled_by(state: ExecutionState) -> Optional[StepExecutionTrace]:
    """The trace of the settle step that ended a completed job, or None."""
    if state.status != ExecutionStatus.COMPLETED:
        return None
    for trace in reversed(state.traces):
        if trace.activity_name == SETTLE_ACTIVITY:
            return trace
    return None


def answer_code(state: ExecutionState, route_code: int) -> int:
    """The code the job recorded (a repeated job id answers as the first
    request did), a failure's code, the settle step's code, else the route's."""
    if state.status_code:
        return state.status_code
    if state.status in (ExecutionStatus.FAILED, ExecutionStatus.ROLLED_BACK):
        return failure_code(state)
    trace = settled_by(state)
    code = (trace.output_payload or {}).get("status_code") if trace else None
    if isinstance(code, int) and not isinstance(code, bool) and code > 0:
        return code
    return route_code
