"""A request a middleware refuses is a job of its own (D48): `job-mw-...`,
with the guard's error and code, listed with the other jobs, its ID in the
answer and in the audit listed first. Python's engine always did this; on
the core it's the core's job, recorded once."""

import asyncio
import importlib.util

import pytest
from starlette.testclient import TestClient

from octopus_live.engine import OctopusLiveEngine

needs_core = pytest.mark.skipif(importlib.util.find_spec("octopus_core") is None, reason="needs octopus_core")

BLUEPRINT = """
workflow_name: shop
version: "1.0.0"
middlewares:
  - name: ResponseAuditMiddleware
    activity: Audit
  - name: ApiKeyAuthMiddleware
    includes: [/api/orders*]
    config:
      api_keys: [k1]
api:
  - route: /api/orders
    method: POST
    steps:
      - id: order
        activity: Order
        is_output: true
"""


@pytest.mark.parametrize("mode", ["python", pytest.param("core", marks=needs_core)])
def test_a_refusal_is_a_job_of_its_own(tmp_path, mode):
    audits = []
    engine = OctopusLiveEngine(engine=mode)
    engine.register_activity("Order", lambda p: {"ok": True})
    engine.register_activity("Audit", lambda p: audits.append(p) or {})
    bp = tmp_path / "shop.yaml"
    bp.write_text(BLUEPRINT)
    engine.load_blueprint_file(str(bp))
    client = TestClient(engine.create_api_app())

    refused = client.post("/api/orders", json={}, headers={"X-API-Key": "wrong"})
    assert refused.status_code == 401, refused.text
    job_id = refused.headers.get("X-Job-ID", "")
    assert job_id.startswith("job-mw-"), job_id
    assert audits and audits[-1].get("job_id") == job_id, audits

    jobs = client.get("/api/v1.0.0/shop/jobs")
    assert jobs.status_code == 200, jobs.text
    listed = [j for j in jobs.json() if j["job_id"] == job_id]
    assert len(listed) == 1, jobs.text
    assert listed[0]["status"] == "FAILED"
    assert listed[0]["status_code"] == 401
    assert listed[0]["route"] == "/api/orders"
    job = asyncio.run(engine.get_execution_state(job_id))
    assert job.error_code == 401
    assert [t.step_id for t in job.traces][:1] == ["ingress_guards"]

    # Recorded once: the refusal is the only job so far.
    states = asyncio.run(engine.list_execution_states("shop"))
    assert [s.job_id for s in states] == [job_id]

    again = client.post("/api/orders", json={})
    assert again.headers.get("X-Job-ID") not in (None, job_id)
    ok = client.post("/api/orders", json={}, headers={"X-API-Key": "k1"})
    assert ok.status_code == 200, ok.text
    assert not ok.headers.get("X-Job-ID", "").startswith("job-mw-")
