"""D29: a `settle` step's `status_code` is what a declared route answers, a
`204` goes out with no body, and the job lists report the code each job was
answered with and the step that settled it.

The route answers need the core (the Python engine follows on its own); the
job list and the stores are checked for both."""

import asyncio
import importlib.util

import pytest
from starlette.testclient import TestClient

from octopus_live.adapters.outbound.sqlite_store import SqliteStateStore
from octopus_live.domain.models.models import (
    SETTLE_ACTIVITY,
    ExecutionState,
    ExecutionStatus,
    StepExecutionTrace,
)
from octopus_live.engine import OctopusLiveEngine


def _core_with_d29() -> bool:
    if importlib.util.find_spec("octopus_core") is None:
        return False
    import octopus_core

    return hasattr(octopus_core.Engine, "list_jobs")


needs_core = pytest.mark.skipif(not _core_with_d29(), reason="needs octopus_core 0.6.0 or newer (D29)")

BLUEPRINT = """
workflow_name: orders
version: "1.0.0"
api:
  - route: /api/v1/orders
    method: POST
    status_code: 201
    steps:
      - id: check_total
        condition:
          field: total
          operator: less_than_or_equal
          value: 0
          then_steps:
            - id: mark
              activity: Mark
              is_output: true
            - id: finish_zero_order
              settle: true
              status_code: 200
      - id: charge
        activity: Charge
        is_output: true
  - route: /api/v1/orders/cancel
    method: POST
    steps:
      - id: cancel
        activity: Mark
      - id: cancelled
        settle: true
        status_code: 204
  - route: /api/v1/orders/fail
    method: POST
    steps:
      - id: explode
        activity: Explode
"""


def _explode(payload):
    raise RuntimeError("boom")


def _client(tmp_path, store=None):
    kwargs = {"state_store": store} if store is not None else {}
    e = OctopusLiveEngine(engine="core", **kwargs)
    e.register_activity("Mark", lambda p: {"marked": True})
    e.register_activity("Charge", lambda p: {"charged": True})
    e.register_activity("Explode", _explode)
    bp_file = tmp_path / "orders.yaml"
    bp_file.write_text(BLUEPRINT)
    e.load_blueprint_file(str(bp_file))
    return TestClient(e.create_api_app())


def _listed(client, job_id):
    """The job's item in every job list; they must agree."""
    found = []
    for path in ("/api/jobs", "/api/visualizer/jobs", "/api/v1.0.0/orders/jobs"):
        res = client.get(path)
        assert res.status_code == 200, res.text
        found.append(next(i for i in res.json() if i["job_id"] == job_id))
    assert found[0] == found[1] == found[2]
    return found[0]


@needs_core
@pytest.mark.parametrize("python_store", [False, True])
def test_a_settled_order_answers_with_the_settle_code_and_is_listed_so(tmp_path, python_store):
    store = SqliteStateStore(str(tmp_path / "jobs.sqlite")) if python_store else None
    client = _client(tmp_path, store)

    res = client.post("/api/v1/orders", json={"total": 0})
    assert res.status_code == 200, res.text
    assert res.json()["marked"] is True
    item = _listed(client, res.headers["X-Job-ID"])
    assert item["status_code"] == 200
    assert item["status"] == "COMPLETED"
    assert item["settled_by"] == "finish_zero_order"

    # A placed order: the route's 201, listed as 201 rather than 200.
    res = client.post("/api/v1/orders", json={"total": 10})
    assert res.status_code == 201, res.text
    item = _listed(client, res.headers["X-Job-ID"])
    assert item["status_code"] == 201
    assert item["settled_by"] is None

    # ?raw=1 answers with the same code.
    assert client.post("/api/v1/orders?raw=1", json={"total": 0}).status_code == 200


@needs_core
def test_a_204_settle_answers_with_no_body(tmp_path):
    client = _client(tmp_path)
    res = client.post("/api/v1/orders/cancel", json={})
    assert res.status_code == 204
    assert res.content == b""
    assert "content-type" not in res.headers
    assert res.headers.get("content-length") in (None, "0")
    assert res.headers["X-Job-ID"]
    item = _listed(client, res.headers["X-Job-ID"])
    assert item["status_code"] == 204
    assert item["settled_by"] == "cancelled"


@needs_core
def test_a_failed_job_is_listed_with_the_code_it_was_answered_with(tmp_path):
    client = _client(tmp_path)
    res = client.post("/api/v1/orders/fail", json={})
    assert res.status_code == 500, res.text
    item = _listed(client, res.headers["X-Job-ID"])
    assert item["status_code"] == 500
    assert item["status"] == "FAILED"


@needs_core
def test_a_settle_code_outside_200_to_299_is_refused_at_load(tmp_path):
    e = OctopusLiveEngine(engine="core")
    bp_file = tmp_path / "bad.yaml"
    bp_file.write_text(
        """
workflow_name: bad_settle
version: "1.0.0"
api:
  - route: /api/v1/bad
    method: POST
    steps:
      - id: stop
        settle: true
        status_code: 404
"""
    )
    with pytest.raises(Exception) as err:
        e.load_blueprint_file(str(bp_file))
        # Registered with the core when first used, if not as it loads.
        asyncio.run(e.execute_sync("bad_settle", {}))
    assert "200 to 299" in str(err.value) and "stop" in str(err.value)


@pytest.mark.parametrize("mode", ["python", pytest.param("core", marks=needs_core)])
def test_a_settled_job_is_completed_and_names_its_settle_step(tmp_path, mode):
    """Both engines settle a job, and the job list names the step."""
    e = OctopusLiveEngine(engine=mode)
    e.register_activity("Mark", lambda p: {"marked": True})
    e.register_activity("Charge", lambda p: {"charged": True})
    e.register_activity("Explode", _explode)
    bp_file = tmp_path / "orders.yaml"
    bp_file.write_text(BLUEPRINT)
    e.load_blueprint_file(str(bp_file))
    client = TestClient(e.create_api_app())

    res = client.post("/api/v1/orders", json={"total": 0})
    # The Python engine answers with the route's code until it takes up D29's
    # settle codes (core/to-be-done.md); the core answers with the step's.
    assert res.status_code == (200 if mode == "core" else 201), res.text
    st = asyncio.run(e.get_execution_state(res.headers["X-Job-ID"]))
    assert st.status == ExecutionStatus.COMPLETED
    assert st.traces[-1].activity_name == SETTLE_ACTIVITY
    item = _listed(client, res.headers["X-Job-ID"])
    assert (item["status"], item["settled_by"]) == ("COMPLETED", "finish_zero_order")


def test_the_python_job_list_reports_the_recorded_code_and_the_settle_step():
    """The list worked out in Python (the Python engine, or an older core)."""
    e = OctopusLiveEngine(engine="python")
    settled = ExecutionState(
        job_id="job-settled",
        workflow_name="orders",
        status=ExecutionStatus.COMPLETED,
        status_code=204,
        traces=[
            StepExecutionTrace(step_id="cancel", activity_name="Mark"),
            StepExecutionTrace(step_id="cancelled", activity_name=SETTLE_ACTIVITY),
        ],
    )
    # Stored before D29: no code recorded, so the old rule.
    old = ExecutionState(job_id="job-old", workflow_name="orders", status=ExecutionStatus.COMPLETED)
    asyncio.run(e.state_store.save_state(settled))
    asyncio.run(e.state_store.save_state(old))
    client = TestClient(e.create_api_app())

    items = {i["job_id"]: i for i in client.get("/api/jobs").json()}
    assert (items["job-settled"]["status_code"], items["job-settled"]["settled_by"]) == (204, "cancelled")
    assert (items["job-old"]["status_code"], items["job-old"]["settled_by"]) == (200, None)


@pytest.mark.parametrize("kind", ["sqlite", "duckdb"])
def test_the_python_stores_keep_the_code(tmp_path, kind):
    if kind == "duckdb":
        pytest.importorskip("duckdb")
        from octopus_live.adapters.outbound.duckdb_store import DuckDbStateStore

        store = DuckDbStateStore(str(tmp_path / "jobs.duckdb"))
    else:
        store = SqliteStateStore(str(tmp_path / "jobs.sqlite"))
    asyncio.run(store.save_state(ExecutionState(job_id="j1", workflow_name="wf", status_code=202)))
    asyncio.run(store.save_state(ExecutionState(job_id="j2", workflow_name="wf")))
    assert asyncio.run(store.get_state("j1")).status_code == 202
    assert asyncio.run(store.get_state("j2")).status_code is None
