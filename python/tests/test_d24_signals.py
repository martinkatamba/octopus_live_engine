"""D24 on the core: a job waits at `await_signal` until its signal arrives.

The request that reaches the wait answers 202 with where to look the job up;
`GET <prefix>/result/<job_id>` answers 202 while it waits, then its answer;
`POST <prefix>/signal/<job_id>` resumes it inside the request; a webhook
resumes it at `<prefix>/webhook/<name>[/<job_id>]`, checked by the wait's
`verify`. The core checks a wait when the blueprint loads.

The Python engine refuses a blueprint that waits (`test_refused_keys`).
Skipped without an `octopus_core` that has the D24 answers (0.9.0)."""

import asyncio
import hashlib
import hmac
import importlib.util
import json

import pytest
from starlette.testclient import TestClient

from octopus_live.domain.models.models import ExecutionStatus
from octopus_live.engine import OctopusLiveEngine


def _core_with_d24() -> bool:
    if importlib.util.find_spec("octopus_core") is None:
        return False
    import octopus_core

    return hasattr(octopus_core.Engine, "call_signal")


pytestmark = pytest.mark.skipif(not _core_with_d24(), reason="needs octopus_core 0.9.0 or newer (D24)")

KEY = "d24-key"

EXPENSES = """
workflow_name: expenses
version: "1.0.0"
steps:
  - id: step_request
    activity: RequestExpense
  - id: step_wait
    await_signal: manager_approval
  - id: step_pay
    activity: PayExpense
api:
  - route: /api/v1/expenses
    method: POST
    status_code: 201
    steps:
      - id: step_request
        activity: RequestExpense
        is_output: true
      - id: step_wait
        await_signal: manager_approval
      - id: step_pay
        activity: PayExpense
        is_output: true
"""

ORDERS = """
workflow_name: orders
version: "1.0.0"
steps:
  - id: step_order
    activity: PlaceOrder
  - id: step_wait_payment
    await_signal:
      name: payment_result
      source: webhook
      events: [payment.succeeded]
      event_field: type
      correlate:
        body: data.order_id
        job_field: order_id
      verify:
        hmac_sha256: {header: X-Signature, secret_env: D24_TEST_SECRET}
    timeout_seconds: 60
  - id: step_ship
    activity: ShipOrder
"""

SECRET = "d24-test-secret"


def _engine(tmp_path, blueprint, name):
    path = tmp_path / f"{name}.yaml"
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

    e.register_activity("RequestExpense", activity("RequestExpense", {"requested": True}))
    e.register_activity("PayExpense", activity("PayExpense", {"paid": True}))
    e.register_activity("PlaceOrder", activity("PlaceOrder", {"placed": True}))
    e.register_activity("ShipOrder", activity("ShipOrder", {"shipped": True}))
    return e, calls


def _settled(e, job_id):
    for _ in range(250):
        st = asyncio.run(e.get_execution_state(job_id))
        if st is not None and st.status != ExecutionStatus.AWAITING_SIGNAL:
            return st
        asyncio.run(asyncio.sleep(0.02))
    return st


def test_a_person_signal_over_http(tmp_path):
    e, calls = _engine(tmp_path, EXPENSES, "expenses")
    client = TestClient(e.create_api_app(api_key=KEY))
    h = {"X-API-Key": KEY}

    r = client.post("/api/v1.0.0/expenses/execute", json={"amount": 120}, headers=h)
    assert r.status_code == 202
    job = r.headers["X-Job-ID"]
    assert r.headers["X-Execution-Status"] == "AWAITING_SIGNAL"
    assert r.headers["Location"].endswith(f"/api/v1.0.0/expenses/result/{job}")
    body = r.json()
    assert body["job_id"] == job
    assert body["status"] == "AWAITING_SIGNAL"
    assert body["waiting_for"] == "manager_approval"
    assert body["expires_at"] is None
    assert body["status_url"] == f"/api/v1.0.0/expenses/result/{job}"
    # The steps' output so far, as the core answers /execute.
    assert body["output"]["requested"] is True
    assert "/signal/" not in r.text
    assert calls == {"RequestExpense": 1}

    r = client.get(f"/api/v1.0.0/expenses/result/{job}", headers=h)
    assert r.status_code == 202
    assert r.json()["waiting_for"] == "manager_approval"

    # No key: 401, and the job keeps waiting.
    r = client.post(f"/api/v1.0.0/expenses/signal/{job}?signal=manager_approval", json={})
    assert r.status_code == 401
    # The wrong signal: 409, and the job keeps waiting.
    r = client.post(f"/api/v1.0.0/expenses/signal/{job}?signal=wrong", json={}, headers=h)
    assert r.status_code == 409
    assert "PayExpense" not in calls
    # A body that isn't a JSON object: 400.
    r = client.post(f"/api/v1.0.0/expenses/signal/{job}", content=b"[1]", headers=h)
    assert r.status_code == 400
    assert r.json()["error"] == "MalformedJsonException"

    # The name from the body's `signal`.
    r = client.post(f"/api/v1.0.0/expenses/signal/{job}", json={"signal": "manager_approval", "approved": True}, headers=h)
    assert r.status_code == 200
    assert r.json()["status"] == "COMPLETED"
    assert calls["PayExpense"] == 1
    st = asyncio.run(e.get_execution_state(job))
    assert st.status == ExecutionStatus.COMPLETED
    assert st.data["signal"]["name"] == "manager_approval"
    assert st.data["signal"]["data"]["approved"] is True
    assert st.data["signal"]["timed_out"] is False

    # Its answer: the job's output (without `is_output`, the first step's).
    r = client.get(f"/api/v1.0.0/expenses/result/{job}", headers=h)
    assert (r.status_code, r.json()) == (200, {"requested": True})
    # The wait is over: 404 NoSuspension.
    r = client.post(f"/api/v1.0.0/expenses/signal/{job}?signal=manager_approval", json={}, headers=h)
    assert r.status_code == 404
    r = client.get("/api/v1.0.0/expenses/result/no-such-job", headers=h)
    assert r.status_code == 404


def test_a_declared_route_answers_202_with_its_output_so_far(tmp_path):
    e, _ = _engine(tmp_path, EXPENSES, "expenses")
    client = TestClient(e.create_api_app(api_key=KEY))
    r = client.post("/api/v1/expenses", json={"amount": 80}, headers={"X-API-Key": KEY})
    assert r.status_code == 202
    body = r.json()
    assert body["status"] == "AWAITING_SIGNAL"
    assert body["output"] == {"requested": True}
    job = r.headers["X-Job-ID"]
    assert r.headers["Location"].endswith(f"/result/{job}")
    assert asyncio.run(e.get_execution_state(job)).status_code == 202


def test_a_signal_from_code(tmp_path):
    e, calls = _engine(tmp_path, EXPENSES, "expenses")
    st = asyncio.run(e.execute_sync("expenses", {"job_id": "exp-1", "amount": 5}))
    assert st.status == ExecutionStatus.AWAITING_SIGNAL
    st = asyncio.run(e.signal("exp-1", "manager_approval", {"approved": True}, {"sub": "boss"}))
    assert st.status == ExecutionStatus.COMPLETED
    assert st.data["signal"]["by"] == {"sub": "boss"}
    assert calls["PayExpense"] == 1
    with pytest.raises(ValueError, match="awaiting a signal"):
        asyncio.run(e.signal("exp-1", "manager_approval"))


def test_a_webhook_on_the_shared_url(tmp_path, monkeypatch):
    monkeypatch.setenv("D24_TEST_SECRET", SECRET)
    e, calls = _engine(tmp_path, ORDERS, "orders")
    client = TestClient(e.create_api_app(api_key=KEY))
    st = asyncio.run(e.execute_sync("orders", {"order_id": "ord-1"}))
    assert st.status == ExecutionStatus.AWAITING_SIGNAL
    url = "/api/v1.0.0/orders/webhook/payment_result"

    def signed(payload):
        raw = json.dumps(payload).encode()
        sig = hmac.new(SECRET.encode(), raw, hashlib.sha256).hexdigest()
        return raw, {"X-Signature": f"sha256={sig}", "Content-Type": "application/json"}

    paid = {"type": "payment.succeeded", "data": {"order_id": "ord-1"}}
    raw, headers = signed(paid)
    # A wrong signature: 401, and nothing is kept.
    r = client.post(url, content=raw, headers={**headers, "X-Signature": "sha256=00"})
    assert r.status_code == 401
    # An event not in `events`: 200 {ignored: true}.
    raw2, headers2 = signed({"type": "payment.refunded", "data": {"order_id": "ord-1"}})
    r = client.post(url, content=raw2, headers=headers2)
    assert (r.status_code, r.json()) == (200, {"ignored": True})
    assert "ShipOrder" not in calls

    r = client.post(url, content=raw, headers=headers)
    assert r.status_code == 202
    assert r.json() == {"job_id": st.job_id, "status": "accepted"}
    done = _settled(e, st.job_id)
    assert done.status == ExecutionStatus.COMPLETED
    assert done.data["signal"]["by"] == {"source": "webhook", "name": "payment_result"}
    assert calls["ShipOrder"] == 1
    # A second delivery: 200, and nothing runs.
    r = client.post(url, content=raw, headers=headers)
    assert (r.status_code, r.json()) == (200, {"status": "already_received"})
    assert calls["ShipOrder"] == 1
    # The job's webhook URLs stay out of what clients see.
    r = client.get(f"/api/v1.0.0/orders/result/{st.job_id}", headers={"X-API-Key": KEY})
    assert r.status_code == 200
    assert "_signal_paths" not in r.json()



def test_a_jobs_own_webhook_url_for_no_job_answers_404(tmp_path, monkeypatch):
    """The tutorial's 35: it used to answer 202 and keep the signal, so a
    callback URL built wrong failed silently."""
    monkeypatch.setenv("D24_TEST_SECRET", SECRET)
    e, calls = _engine(tmp_path, ORDERS, "orders")
    client = TestClient(e.create_api_app(api_key=KEY))
    st = asyncio.run(e.execute_sync("orders", {"order_id": "ord-2"}))
    raw = json.dumps({"type": "payment.succeeded", "data": {"order_id": "ord-2"}}).encode()
    headers = {"X-Signature": "sha256=" + hmac.new(SECRET.encode(), raw, hashlib.sha256).hexdigest(),
               "Content-Type": "application/json"}
    r = client.post("/api/v1.0.0/orders/webhook/payment_result/job_00000000-0000-0000-0000-000000000000",
                    content=raw, headers=headers)
    assert r.status_code == 404
    assert r.json()["error"] == "NotFound"
    r = client.post(f"/api/v1.0.0/orders/webhook/payment_result/{st.job_id}", content=raw, headers=headers)
    assert (r.status_code, r.json()) == (202, {"job_id": st.job_id, "status": "accepted"})
    assert _settled(e, st.job_id).status == ExecutionStatus.COMPLETED


@pytest.mark.parametrize(
    "step, message",
    [
        ("await_signal: manager_approval\n    condition:\n      rule: \"amount > 100\"", "condition"),
        ("await_signal:\n      name: manager_approval\n      sorce: human", "sorce"),
        ("await_signal:\n      name: payment_result\n      source: webhook", "verify"),
    ],
)
def test_the_core_checks_a_wait_when_it_loads(tmp_path, step, message):
    path = tmp_path / "bad.yaml"
    path.write_text(f"workflow_name: bad\nsteps:\n  - id: step_wait\n    {step}\n  - id: step_pay\n    activity: Pay\n")
    e = OctopusLiveEngine(engine="core")
    with pytest.raises(ValueError, match=message):
        e.load_blueprint_file(str(path))
    assert e.blueprint_repo.get("bad") is None


def test_a_folder_on_the_core_loads_a_blueprint_that_waits(tmp_path):
    (tmp_path / "expenses.yaml").write_text(EXPENSES)
    e = OctopusLiveEngine(config_dir=str(tmp_path), engine="core")
    assert e.blueprint_repo.get("expenses") is not None
    e = OctopusLiveEngine.from_yaml(str(tmp_path / "expenses.yaml"), engine="core")
    assert e.blueprint_repo.get("expenses") is not None
