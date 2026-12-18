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
