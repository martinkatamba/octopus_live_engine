"""A declared route's body that isn't a JSON object is a 400 before any job, as
on Go, Rust and .NET (the .NET tutorial's D6).

Up to 14.1.0 a route without `input_model` took such a body as no fields and
ran the job, which then failed on the missing data.
"""

import importlib.util

import pytest
from starlette.testclient import TestClient

from octopus_live.engine import OctopusLiveEngine

ENGINES = ["python", pytest.param("core", marks=pytest.mark.skipif(
    importlib.util.find_spec("octopus_core") is None, reason="octopus_core is not installed"))]

BLUEPRINT = """workflow_name: cart
version: "1.0.0"
api:
  - route: /api/v1/cart/quote
    method: POST
    steps:
      - id: step_quote
        activity: Quote
        is_output: true
"""


@pytest.fixture
def client_and_calls(request, tmp_path):
    e = OctopusLiveEngine(engine=request.param)
    calls = []
    e.register_activity("Quote", lambda data: calls.append(data.get("sku")) or {"ok": True})
    path = tmp_path / "cart.yaml"
    path.write_text(BLUEPRINT)
    e.load_blueprint_file(str(path))
    with TestClient(e.create_api_app()) as client:
        yield client, calls


@pytest.mark.parametrize("client_and_calls", ENGINES, indirect=True)
@pytest.mark.parametrize("body", ["{oops", "[1, 2]", "42"])
def test_a_body_that_isnt_a_json_object_is_a_400(client_and_calls, body):
    client, calls = client_and_calls
    r = client.post("/api/v1/cart/quote", content=body, headers={"Content-Type": "application/json"})
    assert r.status_code == 400
    assert r.json() == {"error": "MalformedJsonException", "detail": "Malformed JSON syntax in request body.",
                        "status_code": 400}
    assert calls == []


@pytest.mark.parametrize("client_and_calls", ENGINES, indirect=True)
def test_an_empty_or_null_body_is_no_fields(client_and_calls):
    client, calls = client_and_calls
    assert client.post("/api/v1/cart/quote", content="").status_code == 200
    assert client.post("/api/v1/cart/quote", content="null", headers={"Content-Type": "application/json"}).status_code == 200
    assert client.post("/api/v1/cart/quote", json={"sku": "MUG-01"}).status_code == 200
    assert calls == [None, None, "MUG-01"]


@pytest.mark.parametrize("client_and_calls", ENGINES, indirect=True)
def test_a_body_of_another_content_type_is_left_to_the_middlewares(client_and_calls):
    client, calls = client_and_calls
    r = client.post("/api/v1/cart/quote", content="sku=MUG-01",
                    headers={"Content-Type": "application/x-www-form-urlencoded"})
    assert r.status_code == 200
    assert calls == [None]
