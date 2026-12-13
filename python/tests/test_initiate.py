"""`initiate_async` from code: the run uses the job ID it returns, and the
job is returned and stored masked (decision D5). Both engines."""

import asyncio
import importlib.util

import pytest

from octopus_live.engine import OctopusLiveEngine

BLUEPRINT = """
workflow_name: initiate
version: "1.0.0"
masking:
  fields: [password]
steps:
  - id: step_hello
    activity: Hello
"""

ENGINES = ["python", pytest.param("core", marks=pytest.mark.skipif(
    importlib.util.find_spec("octopus_core") is None, reason="octopus_core is not installed"))]


@pytest.mark.parametrize("mode", ENGINES)
def test_initiate_without_a_job_id_runs_the_returned_job(mode, tmp_path):
    e = OctopusLiveEngine(engine=mode)
    e.register_activity("Hello", lambda p: {"hello": p.get("name")})
    bp_file = tmp_path / "initiate.yaml"
    bp_file.write_text(BLUEPRINT)
    e.load_blueprint_file(str(bp_file))

    async def run():
        started = await e.initiate_async("initiate", {"name": "Ada", "password": "pw1"})
        stored_at_start = await e.get_execution_state(started.job_id)
        final = None
        for _ in range(100):
            final = await e.get_execution_state(started.job_id)
            if final is not None and final.status.value != "RUNNING":
                break
            await asyncio.sleep(0.02)
        jobs = await e.list_execution_states("initiate")
        return started, stored_at_start, final, jobs

    started, stored_at_start, final, jobs = asyncio.run(run())

    assert started.job_id.startswith("job_")
    assert started.data["job_id"] == started.job_id
    assert started.data.get("password") != "pw1"
    assert stored_at_start is not None and stored_at_start.data.get("password") != "pw1"

    assert final is not None and final.status.value == "COMPLETED"
    assert final.data["hello"] == "Ada"
    assert final.data.get("password") != "pw1"
    # One job: the run didn't start a second one under an ID of its own.
    assert [j.job_id for j in jobs] == [started.job_id]
