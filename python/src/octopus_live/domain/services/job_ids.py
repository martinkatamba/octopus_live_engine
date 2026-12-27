"""Job IDs (decision D16)."""

import uuid


def new_job_id() -> str:
    """`job_` and a random version 4 UUID. Job IDs are opaque: nothing may
    parse them."""
    return f"job_{uuid.uuid4()}"


# --- Repeats (decision D32) ---------------------------------------------------

import hashlib
import json
from typing import Any, Dict, Optional

#: The data key a job keeps who started it and what they sent (D32). Answers
#: and the visualizer leave it out; activities see it.
JOB_ORIGIN = "_job_origin"

#: The data key holding the ids of the files a request uploaded (D43, D44),
#: set by the engine: the fingerprint counts each of those files by what the
#: client sent, without its id.
UPLOADS = "_uploads"

_REFUSAL_MESSAGES = {
    "JobIdReused": "Job ID '{}' was already used for a different request.",
    "JobInProgress": "Job '{}' is still running.",
    "JobIdInUse": "Job ID '{}' is already in use.",
}


def _canonical(value: Any) -> str:
    return json.dumps(value, sort_keys=True, separators=(",", ":"), default=str)


def request_origin(payload: Dict[str, Any]) -> Dict[str, Any]:
    """Who sent a request and what (D32). The caller is what auth middleware
    recorded (D30): `_injected_auth`, `_injected_client_id` and the verified
    claims' `sub` as `user_id`, each None when nobody authenticated. The
    fingerprint is the SHA-256 of the client's fields as canonical JSON:
    every key but `job_id`, `client_ip`, `client_host`, those starting with
    `_`, which the engine and its middleware own, and those holding what
    middleware recorded for them, under `_injected_<key>` or in
    `_auth_claims` (a token's claims copied under their bare names, whose
    `iat` and `exp` change with every token). A file the request uploaded,
    one whose descriptor's id is listed under `_uploads`, counts without that
    id, which the engine gives each upload (D44)."""
    claims = payload.get("_auth_claims")
    if not isinstance(claims, dict):
        claims = {}
    missing = object()

    def from_middleware(k: Any, v: Any) -> bool:
        return (payload.get(f"_injected_{k}", missing) == v
                or claims.get(k, missing) == v)

    uploads = payload.get(UPLOADS)
    ids = {i for i in uploads if isinstance(i, str)} if isinstance(uploads, list) else set()

    def as_sent(v: Any) -> Any:
        # An uploaded file as the client sent it (D44): its descriptor
        # without the id the engine gave it, new with each upload.
        if isinstance(v, dict) and v.get("id") in ids:
            return {k: x for k, x in v.items() if k != "id"}
        if isinstance(v, list):
            return [as_sent(x) for x in v]
        return v

    sent = {
        k: as_sent(v) for k, v in payload.items()
        if not (isinstance(k, str) and k.startswith("_"))
        and k not in ("job_id", "client_ip", "client_host")
        and not from_middleware(k, v)
    }
    return {
        "caller": {
            "auth": payload.get("_injected_auth"),
            "client_id": payload.get("_injected_client_id"),
            "user_id": claims.get("sub"),
        },
        "sha256": hashlib.sha256(_canonical(sent).encode()).hexdigest(),
    }


def same_caller(first: Any, origin: Dict[str, Any]) -> bool:
    """Whether a stored job's origin has the caller of `origin`, compared as
    JSON (a store may give back lists for tuples, and so on)."""
    return isinstance(first, dict) and _canonical(first.get("caller")) == _canonical(origin.get("caller"))


def refusal_message(error_type: str, job_id: str) -> str:
    return _REFUSAL_MESSAGES.get(error_type, _REFUSAL_MESSAGES["JobIdInUse"]).format(job_id)


def without_job_origin(payload: Optional[Dict[str, Any]]) -> Optional[Dict[str, Any]]:
    """A payload as the visualizer shows it: without the job's origin (D32)."""
    if not isinstance(payload, dict) or JOB_ORIGIN not in payload:
        return payload
    return {k: v for k, v in payload.items() if k != JOB_ORIGIN}
