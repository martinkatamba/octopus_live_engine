"""D35: an error that an `exceptions` entry naming its type maps to a 4xx
code isn't retried, as an error carrying its own 4xx status isn't (the
tutorial's 8: a declined card was charged `max_attempts` times). Also: a loop
step's items run under the step's `retry_policy` in Python's own engine, as
in the core, and the timeline shows each step's attempts (the tutorial's 10).
Both engines."""

import importlib.util

import pytest
from starlette.testclient import TestClient

from octopus_live.engine import OctopusLiveEngine

needs_core = pytest.mark.skipif(importlib.util.find_spec("octopus_core") is None,
                                reason="octopus_core is not installed")


class CardDeclined(Exception):
    pass


BLUEPRINT = """
workflow_name: pay
version: "1.0.0"
api:
  - route: /api/v1/pay
    method: POST
    steps:
      - id: charge
        activity: Charge
        retry_policy:
          max_attempts: 3
          initial_interval_ms: 1
        exceptions:
          - exception: CardDeclined
            {code}
            message: "The card was declined"
  - route: /api/v1/batch
    method: POST
    steps:
      - id: each
        activity: Flaky
        loop:
          items: lines
        retry_policy:
          max_attempts: 2
          initial_interval_ms: 1
"""


@pytest.fixture(params=[pytest.param("core", marks=needs_core), "python"])
def engine(request):
    return request.param


def client(engine, tmp_path, code_line, calls):
    e = OctopusLiveEngine(engine=engine, tooling="open")

    def charge(p):
        calls["Charge"] = calls.get("Charge", 0) + 1
        raise CardDeclined("card ending 4242 declined")

    def flaky(p):
        # Each item fails once, then works.
        key = f"Flaky{p['_index']}"
        calls[key] = calls.get(key, 0) + 1
        if calls[key] == 1:
            raise RuntimeError("try again")
        return {"done": p["_index"]}

    e.register_activity("Charge", charge)
    e.register_activity("Flaky", flaky)
    (tmp_path / "bp.yaml").write_text(BLUEPRINT.format(code=code_line))
    e.load_blueprint_file(str(tmp_path / "bp.yaml"))
    return TestClient(e.create_api_app(), raise_server_exceptions=False)


def test_an_error_an_entry_maps_to_4xx_is_not_retried(engine, tmp_path):
    calls = {}
    c = client(engine, tmp_path, "code: 402", calls)
    r = c.post("/api/v1/pay", json={})
    assert r.status_code == 402, r.text
    assert calls["Charge"] == 1

    # The timeline shows the attempts the trace records (the tutorial's 10).
    t = c.get(f"/api/v1.0.0/pay/timeline/{r.headers['X-Job-ID']}")
    assert t.status_code == 200, t.text
    charge = [s for s in t.json()["steps"] if s["step_id"] == "charge"][0]
    assert charge["attempts"] == 1


@pytest.mark.parametrize("code_line", ["code: 503", ""])
def test_an_entry_without_a_4xx_code_leaves_retries_alone(engine, tmp_path, code_line):
    calls = {}
    c = client(engine, tmp_path, code_line, calls)
    r = c.post("/api/v1/pay", json={})
    assert calls["Charge"] == 3
    t = c.get(f"/api/v1.0.0/pay/timeline/{r.headers['X-Job-ID']}")
    charge = [s for s in t.json()["steps"] if s["step_id"] == "charge"][0]
    assert charge["attempts"] == 3


def test_loop_items_run_under_the_retry_policy(engine, tmp_path):
    calls = {}
    c = client(engine, tmp_path, "code: 402", calls)
    r = c.post("/api/v1/batch", json={"lines": ["a", "b"]})
    assert r.status_code == 200, r.text
    assert calls == {"Flaky0": 2, "Flaky1": 2}
