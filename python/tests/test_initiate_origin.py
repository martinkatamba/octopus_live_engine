"""A job started by `POST /initiate` records its route, method and client, as
a declared route's job does, from start to finish. Both engines."""

import asyncio
import importlib.util
import threading

import pytest
from starlette.testclient import TestClient

from octopus_live.engine import OctopusLiveEngine

BLUEPRINT = """
workflow_name: origin
version: "1.0.0"
steps:
  - id: step_hello
    activity: Hello
"""

ENGINES = ["python", pytest.param("core", marks=pytest.mark.skipif(
    importlib.util.find_spec("octopus_core") is None, reason="octopus_core is not installed"))]

PATH = "/api/v1.0.0/origin/initiate"


@pytest.mark.parametrize("mode", ENGINES)
def test_initiate_records_route_method_and_client(mode, tmp_path):
    release = threading.Event()

    def hello(payload):
        release.wait(5)
        return {"hello": "world"}

    e = OctopusLiveEngine(engine=mode)
    e.register_activity("Hello", hello)
    bp_file = tmp_path / "origin.yaml"
    bp_file.write_text(BLUEPRINT)
    e.load_blueprint_file(str(bp_file))
    client = TestClient(e.create_api_app())

    res = client.post(PATH, json={})
    assert res.status_code == 202, res.text
    job_id = res.json()["job_id"]

    def stored():
        return asyncio.run(e.get_execution_state(job_id))

    # While the run waits in its activity, and once it has finished.
    st = stored()
    assert (st.route, st.method, st.client_host) == (PATH, "POST", "127.0.0.1")
    release.set()
    for _ in range(150):
        st = stored()
        if st.status.value != "RUNNING":
            break
        asyncio.run(asyncio.sleep(0.02))
    assert st.status.value == "COMPLETED"
    assert (st.route, st.method, st.client_host) == (PATH, "POST", "127.0.0.1")
    # It records the 202 the request was answered with (decision D29).
    assert st.status_code == 202


@pytest.mark.parametrize("mode", ENGINES)
def test_initiate_from_code_records_no_route(mode, tmp_path):
    e = OctopusLiveEngine(engine=mode)
    e.register_activity("Hello", lambda p: {})
    bp_file = tmp_path / "origin.yaml"
    bp_file.write_text(BLUEPRINT)
    e.load_blueprint_file(str(bp_file))

    async def run():
        st = await e.initiate_async("origin", {})
        await asyncio.sleep(0.2)
        return st

    st = asyncio.run(run())
    assert not st.route and not st.method
