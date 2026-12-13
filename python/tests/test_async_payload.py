"""What a background (`async: true`) step gets: only its `input` fields
(plus `job_id`), else all the data except masked fields, which are masked
deeper in the data (D25). Both engines."""

import asyncio
import threading

import pytest

from octopus_live.engine import OctopusLiveEngine

BLUEPRINT = """
workflow_name: async_payload
version: "1.0.0"
masking:
  fields: [password]
steps:
  - id: step_echo
    activity: Echo
  - id: step_all
    activity: CaptureAll
    async: true
  - id: step_input
    activity: CaptureInput
    async: true
    input: [name, password, profile]
"""

ENGINES = ["python", pytest.param("core", marks=pytest.mark.skipif(
    not __import__("importlib").util.find_spec("octopus_core"), reason="octopus_core is not installed"))]


def _engine(mode, tmp_path):
    seen = {}
    done = threading.Event()

    def capture(name):
        def fn(payload):
            seen[name] = dict(payload)
            if len(seen) == 2:
                done.set()
            return {}
        return fn

    e = OctopusLiveEngine(engine=mode)
    e.register_activity("Echo", lambda p: {"echoed": p.get("name")})
    e.register_activity("CaptureAll", capture("all"))
    e.register_activity("CaptureInput", capture("input"))
    bp_file = tmp_path / "async_payload.yaml"
    bp_file.write_text(BLUEPRINT)
    e.load_blueprint_file(str(bp_file))
    return e, seen, done


def test_input_is_read_from_the_blueprint(tmp_path):
    e, _, _ = _engine("python", tmp_path)
    steps = {s.id: s for s in e.get_blueprint("async_payload").steps}
    assert steps["step_input"].input == ["name", "password", "profile"]
    assert steps["step_all"].input == []


@pytest.mark.parametrize("mode", ENGINES)
def test_background_steps_get_input_or_unmasked_data(mode, tmp_path):
    e, seen, done = _engine(mode, tmp_path)

    async def run():
        state = await e.execute_sync("async_payload", {
            "job_id": f"job_async_payload_{mode}",
            "name": "Ada",
            "password": "pw1",
            "_injected_password": "pw2",
            "city": "Kampala",
            "profile": {"password": "s3cret", "city": "Kampala"},
        })
        for _ in range(100):
            if done.is_set():
                break
            await asyncio.sleep(0.02)
        return state

    state = asyncio.run(run())
    assert done.is_set(), seen

    # Without input: all the data except the masked fields.
    assert seen["all"]["name"] == "Ada"
    assert seen["all"]["city"] == "Kampala"
    assert seen["all"]["job_id"] == f"job_async_payload_{mode}"
    assert "password" not in seen["all"]
    assert "_injected_password" not in seen["all"]
    assert seen["all"]["profile"] == {"password": "********", "city": "Kampala"}

    # With input: only those fields plus job_id. A masked field listed in
    # input is sent: listing it is the opt-in.
    assert seen["input"] == {
        "name": "Ada",
        "password": "pw1",
        "profile": {"password": "s3cret", "city": "Kampala"},
        "job_id": f"job_async_payload_{mode}",
    }

    # The traces record what was sent, masked.
    traces = {t.step_id: t for t in state.traces}
    assert "city" not in traces["step_input"].input_payload
    assert traces["step_input"].input_payload.get("password") != "pw1"
    assert "password" not in traces["step_all"].input_payload
