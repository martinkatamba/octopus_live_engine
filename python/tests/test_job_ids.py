"""Job IDs over HTTP (decision D16): a job started without a `job_id` gets
`job_` and a version 4 UUID. Both engines."""

import asyncio
import importlib.util
import re

import pytest
from starlette.testclient import TestClient

from octopus_live.domain.services.job_ids import new_job_id
from octopus_live.engine import OctopusLiveEngine

D16 = re.compile(r"^job_[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$")

BLUEPRINT = """
workflow_name: ids
version: "1.0.0"
steps:
  - id: step_hello
    activity: Hello
api:
  - route: /api/ids/hello
    method: POST
    steps:
      - id: step_hello
        activity: Hello
        is_output: true
"""

ENGINES = ["python", pytest.param("core", marks=pytest.mark.skipif(
    importlib.util.find_spec("octopus_core") is None, reason="octopus_core is not installed"))]


def test_new_job_id_is_d16():
    ids = {new_job_id() for _ in range(50)}
    assert len(ids) == 50
    assert all(D16.match(i) for i in ids)


@pytest.mark.parametrize("mode", ENGINES)
def test_http_jobs_without_a_job_id_get_d16_ids(mode, tmp_path):
    e = OctopusLiveEngine(engine=mode)
    e.register_activity("Hello", lambda p: {"hello": "world"})
    bp_file = tmp_path / "ids.yaml"
    bp_file.write_text(BLUEPRINT)
    e.load_blueprint_file(str(bp_file))
    client = TestClient(e.create_api_app())

    # A declared route.
    res = client.post("/api/ids/hello", json={})
    assert res.status_code == 200
    route_id = res.headers["X-Job-ID"]
    assert D16.match(route_id), route_id

    # /initiate.
    res = client.post("/api/v1.0.0/ids/initiate", json={})
    assert res.status_code == 202
    initiated = res.json()["job_id"]
    assert D16.match(initiated), initiated
    assert res.headers["X-Job-ID"] == initiated

    # The IDs are the stored jobs'.
    for job_id in (route_id, initiated):
        state = None
        for _ in range(50):
            state = asyncio.run(e.get_execution_state(job_id))
            if state is not None:
                break
            asyncio.run(asyncio.sleep(0.02))
        assert state is not None, job_id

    # A job_id the client sends is still used.
    res = client.post("/api/ids/hello", json={"job_id": "client-job-1"})
    assert res.headers["X-Job-ID"] == "client-job-1"


ORDERS = """
workflow_name: orders
version: "1.0.0"
steps:
  - id: step_place
    activity: Place
api:
  - route: /api/orders
    method: POST
    steps:
      - id: step_place
        activity: Place
        is_output: true
  - route: /api/orders/{order}
    method: PUT
    steps:
      - id: step_place
        activity: Place
        is_output: true
  - route: /api/refunds
    method: POST
    steps:
      - id: step_place
        activity: Place
        is_output: true
"""

CORE = [pytest.param("core", marks=pytest.mark.skipif(
    importlib.util.find_spec("octopus_core") is None, reason="octopus_core is not installed"))]


def place(p):
    if p.get("item") == "boom":
        raise RuntimeError("out of stock")
    return {"placed": p.get("item")}


def orders_app(mode, tmp_path):
    e = OctopusLiveEngine(engine=mode)
    e.register_activity("Place", place)
    bp_file = tmp_path / "orders.yaml"
    bp_file.write_text(ORDERS)
    e.load_blueprint_file(str(bp_file))
    return e, TestClient(e.create_api_app(), raise_server_exceptions=False)


@pytest.mark.parametrize("mode", ENGINES)
def test_tracing_headers_and_the_query_never_name_a_job(mode, tmp_path):
    """Decision D32: a job ID comes from X-Job-ID or the body's job_id only."""
    _, client = orders_app(mode, tmp_path)

    for header in ("X-Request-ID", "X-Correlation-ID"):
        res = client.post("/api/orders", json={"item": "tea"}, headers={header: "trace-1"})
        assert res.status_code == 200, res.text
        assert D16.match(res.headers["X-Job-ID"]), header

    res = client.post("/api/orders?job_id=query-1", json={"item": "tea"})
    assert res.status_code == 200, res.text
    assert D16.match(res.headers["X-Job-ID"])

    res = client.post("/api/v1.0.0/orders/execute", json={"item": "tea"}, headers={"X-Request-ID": "trace-2"})
    assert D16.match(res.headers["X-Job-ID"])

    res = client.post("/api/v1.0.0/orders/initiate", json={"item": "tea"}, headers={"X-Correlation-ID": "trace-3"})
    assert res.status_code == 202
    assert D16.match(res.headers["X-Job-ID"])

    res = client.put("/api/orders/o-1", json={"item": "tea", "job_id": "body-1"})
    assert res.headers["X-Job-ID"] == "body-1"


@pytest.mark.parametrize("mode", CORE)
def test_a_repeated_job_id_replays_only_the_same_request(mode, tmp_path):
    """Decision D32: the same caller's same request replays; anything else is
    refused with nothing of the job, and the stored job is never overwritten."""
    e, client = orders_app(mode, tmp_path)
    jid = {"X-Job-ID": "order-7"}

    first = client.post("/api/orders", json={"item": "tea"}, headers=jid)
    assert first.status_code == 200
    stored = asyncio.run(e.get_execution_state("order-7"))

    again = client.post("/api/orders", json={"item": "tea"}, headers=jid)
    assert again.status_code == 200
    assert again.json() == first.json()

    changed = client.post("/api/orders", json={"item": "coffee"}, headers=jid)
    assert changed.status_code == 422, changed.text
    body = changed.json()
    assert body["error"] == "JobIdReused" and body["status"] is None and body["job_id"] == "order-7"
    assert "tea" not in changed.text
    assert "X-Execution-Status" not in changed.headers

    other = client.post("/api/refunds", json={"item": "tea"}, headers=jid)
    assert other.status_code == 409 and other.json()["error"] == "JobIdInUse"

    executed = client.post("/api/v1.0.0/orders/execute", json={"item": "tea"}, headers=jid)
    assert executed.status_code == 409 and executed.json()["error"] == "JobIdInUse"

    initiated = client.post("/api/v1.0.0/orders/initiate", json={"item": "tea"}, headers=jid)
    assert initiated.status_code == 409, initiated.text
    assert initiated.json()["error"] == "JobIdInUse" and "tea" not in initiated.text
    assert initiated.headers["X-Job-ID"] == "order-7"

    after = asyncio.run(e.get_execution_state("order-7"))
    assert after.status == stored.status and after.route == "/api/orders"
    assert after.finished_at == stored.finished_at and after.data == stored.data


@pytest.mark.parametrize("mode", CORE)
def test_a_failed_job_replays_its_failure(mode, tmp_path):
    """Decision D32: a failed job's repeat answers its failure again."""
    e, client = orders_app(mode, tmp_path)
    jid = {"X-Job-ID": "order-boom"}

    first = client.post("/api/orders", json={"item": "boom"}, headers=jid)
    assert first.status_code == 500
    stored = asyncio.run(e.get_execution_state("order-boom"))

    again = client.post("/api/orders", json={"item": "boom"}, headers=jid)
    assert again.status_code == 500
    assert again.json() == first.json()
    after = asyncio.run(e.get_execution_state("order-boom"))
    assert after.finished_at == stored.finished_at and after.error_type == stored.error_type


@pytest.mark.parametrize("mode", ENGINES)
def test_a_refused_request_leaves_the_named_job_alone(mode, tmp_path):
    """Decision D32: a middleware registered in code stores a failed job when
    it refuses a request, never over the job that X-Job-ID names."""
    from octopus_live.domain.services.middleware import LiveMiddleware, OctopusMiddlewareException

    class KeyGate(LiveMiddleware):
        def __init__(self, excludes=None, exceptions=None, activity_executor=None):
            super().__init__(excludes=excludes, exceptions=exceptions, activity_executor=activity_executor)

        async def process(self, request, call_next):
            if request.headers.get("X-API-Key") != "k-1":
                raise OctopusMiddlewareException("no key")
            return await call_next(request)

    e = OctopusLiveEngine(engine=mode)
    e.register_activity("Place", place)
    bp_file = tmp_path / "orders.yaml"
    bp_file.write_text(ORDERS + "\nmiddlewares:\n  - name: KeyGate\n")
    e.load_blueprint_file(str(bp_file))
    e.register_middleware("KeyGate", KeyGate)
    client = TestClient(e.create_api_app(), raise_server_exceptions=False)

    first = client.post("/api/orders", json={"item": "tea"}, headers={"X-Job-ID": "order-9", "X-API-Key": "k-1"})
    assert first.status_code == 200, first.text
    refused = client.post("/api/orders", json={"item": "tea"}, headers={"X-Job-ID": "order-9"})
    assert refused.status_code >= 400

    after = asyncio.run(e.get_execution_state("order-9"))
    assert after.status.value == "COMPLETED"
