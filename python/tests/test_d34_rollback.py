"""D34: what a rollback answers, on both engines. A `compensate` step's
`status_code` (400-599) is its answer's code, with its `reason` shown (the
tutorial's issue 11); a compensation that fails marks the job
`compensation_failed`, in its answer and the job list (issue 12)."""

import importlib.util

import pytest
from starlette.testclient import TestClient

from octopus_live.engine import OctopusLiveEngine

needs_core = pytest.mark.skipif(importlib.util.find_spec("octopus_core") is None,
                                reason="octopus_core is not installed")

BLUEPRINT = """
workflow_name: shop
version: "1.0.0"
compensation_mode: sync
api:
  - route: /api/v1/orders
    method: POST
    steps:
      - id: reserve
        activity: Reserve
        compensation: Release
      - id: reject
        compensate: true
        reason: "Order rejected by the fraud check"
        status_code: 422
  - route: /api/v1/charges
    method: POST
    steps:
      - id: reserve
        activity: Reserve
        compensation: Release
      - id: charge
        activity: Charge
"""


@pytest.fixture(params=[pytest.param("core", marks=needs_core), "python"])
def engine(request):
    return request.param


def app(engine, tmp_path, release):
    e = OctopusLiveEngine(engine=engine)
    e.register_activity("Reserve", lambda p: {"held": True})
    e.register_activity("Release", release)

    def charge(p):
        raise RuntimeError("card declined")
    e.register_activity("Charge", charge)
    (tmp_path / "bp.yaml").write_text(BLUEPRINT)
    e.load_blueprint_file(str(tmp_path / "bp.yaml"))
    return TestClient(e.create_api_app(), raise_server_exceptions=False)


def listed(client, job_id):
    jobs = client.get("/api/jobs").json()
    jobs = jobs if isinstance(jobs, list) else jobs.get("jobs", [])
    return next(j for j in jobs if j["job_id"] == job_id)


def test_a_compensate_steps_status_code_is_its_answer(engine, tmp_path):
    client = app(engine, tmp_path, lambda p: {"released": True})
    res = client.post("/api/v1/orders", json={})
    assert res.status_code == 422, res.text
    body = res.json()
    assert body["error"] == "Compensated"
    assert body["detail"] == "Order rejected by the fraud check"
    assert body["status"] == "ROLLED_BACK"
    assert "compensation_failed" not in body
    job = listed(client, res.headers["x-job-id"])
    assert job["status"] == "ROLLED_BACK" and job["status_code"] == 422
    assert job["compensation_failed"] is False


def test_a_failed_compensation_marks_the_job(engine, tmp_path):
    def release(p):
        raise RuntimeError("the stock service is down")
    client = app(engine, tmp_path, release)
    res = client.post("/api/v1/charges", json={})
    assert res.status_code == 500
    assert res.json()["status"] == "ROLLED_BACK"
    assert res.json()["compensation_failed"] is True
    assert listed(client, res.headers["x-job-id"])["compensation_failed"] is True


@pytest.mark.parametrize("code", [200, 302, 600])
def test_a_compensate_steps_status_code_must_be_a_failure(engine, tmp_path, code):
    e = OctopusLiveEngine(engine=engine)
    (tmp_path / "bp.yaml").write_text(BLUEPRINT.replace("status_code: 422", f"status_code: {code}"))
    with pytest.raises(Exception, match="400 to 599"):
        e.load_blueprint_file(str(tmp_path / "bp.yaml"))
