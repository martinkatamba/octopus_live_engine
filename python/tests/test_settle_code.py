"""D29: a `settle` step's `status_code` is what a declared route answers, a
`204` goes out with no body, and the job lists report the code each job was
answered with and the step that settled it.

Both engines; the core's tests are skipped with an `octopus_core` older than
0.6.0."""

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
ENGINES = ["python", pytest.param("core", marks=needs_core)]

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


def _client(tmp_path, store=None, mode="core"):
    kwargs = {"state_store": store} if store is not None else {}
    e = OctopusLiveEngine(engine=mode, **kwargs)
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


@pytest.mark.parametrize("mode,python_store", [
    ("python", False),
    pytest.param("core", False, marks=needs_core),
    pytest.param("core", True, marks=needs_core),
])
def test_a_settled_order_answers_with_the_settle_code_and_is_listed_so(tmp_path, mode, python_store):
    store = SqliteStateStore(str(tmp_path / "jobs.sqlite")) if python_store else None
    client = _client(tmp_path, store, mode)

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

    # A repeated job id answers with the code the first request got.
    first = client.post("/api/v1/orders", json={"total": 0, "job_id": "job-repeat"})
    again = client.post("/api/v1/orders", json={"total": 0, "job_id": "job-repeat"})
    assert (first.status_code, again.status_code) == (200, 200), again.text


@pytest.mark.parametrize("mode", ENGINES)
def test_a_204_settle_answers_with_no_body(tmp_path, mode):
    client = _client(tmp_path, mode=mode)
    res = client.post("/api/v1/orders/cancel", json={})
    assert res.status_code == 204
    assert res.content == b""
    assert "content-type" not in res.headers
    assert res.headers.get("content-length") in (None, "0")
    assert res.headers["X-Job-ID"]
    item = _listed(client, res.headers["X-Job-ID"])
    assert item["status_code"] == 204
    assert item["settled_by"] == "cancelled"


@pytest.mark.parametrize("mode", ENGINES)
def test_a_failed_job_is_listed_with_the_code_it_was_answered_with(tmp_path, mode):
    client = _client(tmp_path, mode=mode)
    res = client.post("/api/v1/orders/fail", json={})
    assert res.status_code == 500, res.text
    item = _listed(client, res.headers["X-Job-ID"])
    assert item["status_code"] == 500
    assert item["status"] == "FAILED"


@pytest.mark.parametrize("mode", ENGINES)
def test_a_settle_code_outside_200_to_299_is_refused_at_load(tmp_path, mode):
    e = OctopusLiveEngine(engine=mode)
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
    assert res.status_code == 200, res.text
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


@pytest.mark.parametrize("mode", ENGINES)
@pytest.mark.parametrize("step,want", [
    ("      - id: stop\n        activity: Mark\n        status_code: 201\n", "only for a settle, terminate or compensate step"),
    ("      - id: stop\n        settle: true\n        condition:\n          field: total\n"
     "          operator: equals\n          value: 0\n", "can't have condition"),
])
def test_settle_codes_and_settle_conditions_are_checked_at_load(tmp_path, mode, step, want):
    e = OctopusLiveEngine(engine=mode)
    bp_file = tmp_path / "bad.yaml"
    bp_file.write_text(
        'workflow_name: bad\nversion: "1.0.0"\napi:\n  - route: /api/v1/bad\n    method: POST\n    steps:\n' + step
    )
    with pytest.raises(Exception) as err:
        e.load_blueprint_file(str(bp_file))
        asyncio.run(e.execute_sync("bad", {}))
    assert want in str(err.value) and "stop" in str(err.value)


@pytest.mark.parametrize("mode", ENGINES)
def test_initiate_answers_202_and_the_job_records_it(tmp_path, mode):
    client = _client(tmp_path, mode=mode)
    res = client.post("/api/v1.0.0/orders/initiate", json={"total": 10})
    assert res.status_code == 202, res.text
    job_id = res.json()["job_id"]
    for _ in range(150):
        item = next((i for i in client.get("/api/jobs").json() if i["job_id"] == job_id), None)
        if item and item["status"] == "COMPLETED":
            break
        asyncio.run(asyncio.sleep(0.02))
    assert item["status"] == "COMPLETED" and item["status_code"] == 202
