"""Job IDs (decision D16)."""

import uuid


def new_job_id() -> str:
    """`job_` and a random version 4 UUID. Job IDs are opaque: nothing may
    parse them."""
    return f"job_{uuid.uuid4()}"
