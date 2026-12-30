"""On a declared route, `?raw=1` answers with the job's data and step traces
only for a caller the tooling rule lets in (D47). Anyone else gets the
route's normal answer, as without `?raw`: before, any caller could read what
the route's output hides (the .NET tutorial's D27)."""

import importlib.util

import pytest
from starlette.testclient import TestClient

from octopus_live.engine import OctopusLiveEngine

needs_core = pytest.mark.skipif(importlib.util.find_spec("octopus_core") is None, reason="needs octopus_core")
modes = pytest.mark.parametrize("mode", ["python", pytest.param("core", marks=needs_core)])

BLUEPRINT = """
workflow_name: orders
version: "1.0.0"
api:
  - route: /api/orders
    method: POST
    steps:
      - id: reserve
        activity: Reserve
      - id: confirm
        activity: Confirm
        is_output: true
"""

REMOTE = ("203.0.113.5", 4000)
LOCAL = ("127.0.0.1", 4000)


def _client(tmp_path, mode, client, api_key=None, **engine_kwargs):
    engine = OctopusLiveEngine(engine=mode, **engine_kwargs)
    engine.register_activity("Reserve", lambda p: {"reservation_id": "res-1", "stock_left": 7})
    engine.register_activity("Confirm", lambda p: {"order_id": "o-1"})
    bp = tmp_path / "orders.yaml"
    bp.write_text(BLUEPRINT)
    engine.load_blueprint_file(str(bp))
    return TestClient(engine.create_api_app(api_key=api_key), client=client)


def _is_raw(client, headers=None):
    r = client.post("/api/orders?raw=1", json={}, headers=headers or {})
    assert r.status_code == 200, r.text
    body = r.json()
    if "traces" in body:
        return True
    assert body == {"order_id": "o-1"}, body
    assert "stock_left" not in r.text and "res-1" not in r.text
    return False


@modes
def test_a_caller_the_tooling_rule_refuses_gets_the_normal_answer(tmp_path, mode):
    assert not _is_raw(_client(tmp_path, mode, REMOTE))


@modes
def test_a_caller_the_tooling_rule_lets_in_gets_the_raw_answer(tmp_path, mode):
    assert _is_raw(_client(tmp_path, mode, LOCAL))
    assert _is_raw(_client(tmp_path, mode, REMOTE, api_key="k"), {"X-API-Key": "k"})
    assert _is_raw(_client(tmp_path, mode, REMOTE, tooling="open"))


@modes
def test_with_the_tooling_disabled_no_one_gets_the_raw_answer(tmp_path, mode):
    assert not _is_raw(_client(tmp_path, mode, LOCAL, tooling="disabled"))


@modes
def test_a_tooling_authorizer_decides_the_raw_answer(tmp_path, mode):
    assert _is_raw(_client(tmp_path, mode, REMOTE, tooling_authorizer=lambda request: True))
    assert not _is_raw(_client(tmp_path, mode, LOCAL, tooling_authorizer=lambda request: False))
