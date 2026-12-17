"""A step's `exceptions` map only that step's errors, on both engines.

Up to 4.1.0 the Python engine looked through every step in the blueprint,
the other routes' included, so an error on one route answered with another
route's mapping (or another step's): with route A mapping `boom` to 418 and
route B mapping nothing, an error on B answered A's 418 and message. The
core looks only at the failing step's own entries, then the middlewares'
and the global handler.
"""

import importlib.util

import pytest
from starlette.testclient import TestClient

from octopus_live.engine import OctopusLiveEngine

ENGINES = ["python", pytest.param("core", marks=pytest.mark.skipif(
    importlib.util.find_spec("octopus_core") is None, reason="octopus_core is not installed"))]

BLUEPRINT = """\
workflow_name: two_routes
version: "1.0.0"
api:
  - route: /api/v1/a
    method: POST
    steps:
      - id: step_a
        activity: Boom
        exceptions:
          - exception: boom
            code: 418
            message: "Route A's teapot"
  - route: /api/v1/b
    method: POST
    steps:
      - id: step_b
        activity: Boom
  - route: /api/v1/c
    method: POST
    steps:
      - id: step_maps
        activity: Fine
        exceptions:
          - exception: boom
            code: 418
            message: "Another step's teapot"
      - id: step_fails
        activity: Boom
  - route: /api/v1/d
    method: POST
    steps:
      - id: step_gate
        condition:
          field: go
          operator: equals
          value: true
          then_steps:
            - id: step_nested
              activity: Boom
              exceptions:
                - exception: boom
                  code: 409
                  message: "The nested step's conflict"
"""


def _client(engine, tmp_path):
    e = OctopusLiveEngine(engine=engine)

    def boom(data):
        raise RuntimeError("boom")

    e.register_activity("Boom", boom)
    e.register_activity("Fine", lambda data: {"fine": True})
    path = tmp_path / "two_routes.yaml"
    path.write_text(BLUEPRINT)
    e.load_blueprint_file(str(path))
    return TestClient(e.create_api_app(), raise_server_exceptions=False)


@pytest.mark.parametrize("engine", ENGINES)
def test_a_route_answers_with_its_own_mapping(engine, tmp_path):
    client = _client(engine, tmp_path)
    res = client.post("/api/v1/a", json={})
    assert res.status_code == 418
    assert "Route A's teapot" in res.text


@pytest.mark.parametrize("engine", ENGINES)
def test_another_routes_mapping_doesnt_apply(engine, tmp_path):
    client = _client(engine, tmp_path)
    res = client.post("/api/v1/b", json={})
    assert res.status_code == 500
    assert "teapot" not in res.text


@pytest.mark.parametrize("engine", ENGINES)
def test_another_steps_mapping_doesnt_apply(engine, tmp_path):
    client = _client(engine, tmp_path)
    res = client.post("/api/v1/c", json={})
    assert res.status_code == 500
    assert "teapot" not in res.text


@pytest.mark.parametrize("engine", ENGINES)
def test_a_step_in_a_branch_uses_its_own_mapping(engine, tmp_path):
    client = _client(engine, tmp_path)
    res = client.post("/api/v1/d", json={"go": True})
    assert res.status_code == 409
    assert "The nested step's conflict" in res.text
