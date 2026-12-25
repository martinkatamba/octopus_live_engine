"""D37 on the core: a person's wait can declare `fields`, and a signal whose
data doesn't fit answers 422 SignalDataInvalid while the job keeps waiting
(the tutorial's issue 33). Roles are checked first, so a caller the wait
refuses never sees the fields. Skipped without an `octopus_core` that knows
`fields` (0.12.0)."""

import asyncio
import importlib.util

import pytest
from starlette.testclient import TestClient

from octopus_live.domain.models.models import ExecutionStatus
from octopus_live.engine import OctopusLiveEngine

KEY = "d37-key"

REFUNDS = """
workflow_name: refunds
version: "1.0.0"
steps:
  - id: step_request
    activity: RequestRefund
  - id: step_wait
    await_signal:
      name: decision
      fields:
        approved: boolean
        note: string?
        level: {type: string, required: false, enum: [low, high]}
  - id: step_pay
    activity: PayRefund
"""


def _core_with_d37() -> bool:
    if importlib.util.find_spec("octopus_core") is None:
        return False
    import os
    import tempfile

    import octopus_core

    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, "refunds.yaml")
        with open(path, "w") as f:
            f.write(REFUNDS)
        try:
            octopus_core.Engine("probe").load_blueprint_file(path)
        except Exception:
            return False
    return True


def _engine(tmp_path, blueprint=REFUNDS):
    path = tmp_path / "refunds.yaml"
    path.write_text(blueprint)
    e = OctopusLiveEngine(engine="core")
    assert e.engine_backend == "core"
    e.load_blueprint_file(str(path))
    calls = {}

    def activity(act, out):
        def run(payload):
            calls[act] = calls.get(act, 0) + 1
            return dict(out)
        return run

    e.register_activity("RequestRefund", activity("RequestRefund", {"requested": True}))
    e.register_activity("PayRefund", activity("PayRefund", {"refunded": True}))
    return e, calls


@pytest.fixture(autouse=True)
def _needs_core():
    if not _core_with_d37():
        pytest.skip("needs octopus_core 0.12.0 or newer (D37)")


def test_a_signal_that_doesnt_fit_answers_422_and_the_job_keeps_waiting(tmp_path):
    e, calls = _engine(tmp_path)
    client = TestClient(e.create_api_app(api_key=KEY))
    h = {"X-API-Key": KEY}

    r = client.post("/api/v1.0.0/refunds/execute", json={"order": "A-1"}, headers=h)
    assert r.status_code == 202
    job = r.headers["X-Job-ID"]
    url = f"/api/v1.0.0/refunds/signal/{job}?signal=decision"

    # A misspelling: the field that is required is missing, and the one
    # sent isn't a field.
    r = client.post(url, json={"aproved": True}, headers=h)
    assert r.status_code == 422
    body = r.json()
    assert body["error"] == "SignalDataInvalid"
    assert body["job_id"] == job and body["status"] == "AWAITING_SIGNAL"
    assert r.headers["X-Job-ID"] == job
    assert "approved is missing" in body["detail"]
    assert "aproved is not a field" in body["detail"]

    # The wrong type, and a value outside `enum`.
    r = client.post(url, json={"approved": "yes", "level": "medium"}, headers=h)
    assert r.status_code == 422
    assert "approved must be a boolean" in r.json()["detail"]
    assert "level must be one of" in r.json()["detail"]
    assert "PayRefund" not in calls

    # From code: the same refusal, and still waiting.
    with pytest.raises(ValueError, match="SignalDataInvalid"):
        asyncio.run(e.signal(job, "decision", {"approved": 1}))
    st = asyncio.run(e.get_execution_state(job))
    assert st.status == ExecutionStatus.AWAITING_SIGNAL

    # Data that fits resumes the job; the body's `signal` isn't data.
    r = client.post(f"/api/v1.0.0/refunds/signal/{job}",
                    json={"signal": "decision", "approved": True, "note": "ok"}, headers=h)
    assert r.status_code == 200
    assert r.json()["status"] == "COMPLETED"
    assert calls["PayRefund"] == 1
    st = asyncio.run(e.get_execution_state(job))
    assert st.data["signal"]["data"]["approved"] is True


def test_roles_are_checked_before_the_fields(tmp_path):
    e, calls = _engine(tmp_path, REFUNDS.replace("      name: decision\n",
                                                 "      name: decision\n      roles: [refund_manager]\n"))
    client = TestClient(e.create_api_app(api_key=KEY))
    h = {"X-API-Key": KEY}
    job = client.post("/api/v1.0.0/refunds/execute", json={}, headers=h).headers["X-Job-ID"]
    # The engine key alone isn't a refund manager: 403, never 422.
    r = client.post(f"/api/v1.0.0/refunds/signal/{job}?signal=decision", json={"aproved": True}, headers=h)
    assert r.status_code == 403
    assert "approved" not in r.text


def test_fields_on_a_webhook_wait_are_refused_at_load(tmp_path):
    bad = """
workflow_name: paid
version: "1.0.0"
steps:
  - id: step_wait
    await_signal:
      name: payment
      source: webhook
      verify: {api_key: {header: X-Key, secret_env: PAID_SECRET}}
      fields: {amount: number}
"""
    path = tmp_path / "paid.yaml"
    path.write_text(bad)
    e = OctopusLiveEngine(engine="core")
    with pytest.raises(Exception, match="fields"):
        e.load_blueprint_file(str(path))
