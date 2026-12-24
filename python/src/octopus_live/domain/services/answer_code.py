"""The HTTP code a request that ran a job answers with (decision D29), as the
core works it out: the router answers with it and the job records it."""

from typing import Optional

from ..models.models import SETTLE_ACTIVITY, ExecutionState, ExecutionStatus, StepExecutionTrace


def error_status_code(error: Optional[str]) -> int:
    """The code for a failure with no code of its own: always 500, as the
    reference's *Error mapping* says. Up to 9.0.0 it was guessed from words
    in the message ("invalid" was 400, "credentials" 401, ...), so a bug
    whose message said "invalid" told the client it was the client's fault
    (the tutorial's issue 21). `error` is kept for the callers' sake."""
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
    """A failed job's answer: its error's code, else 500."""
    return state.error_code if state.error_code is not None else error_status_code(state.error)


def compensation_failed(state: ExecutionState) -> bool:
    """Whether a compensation failed while the job rolled back (D34): a
    `<step>.compensation` trace that is FAILED. The status stays
    ROLLED_BACK; this says the undo didn't complete."""
    return any(t.status == "FAILED" and str(t.step_id).endswith(".compensation") for t in state.traces or [])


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
