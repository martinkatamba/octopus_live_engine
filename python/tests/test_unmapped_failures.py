"""What a client is told when something no `exceptions` entry maps goes
wrong, on both engines. An unmapped error answers 500 whatever its message
says (the tutorial's issue 21). An answer that doesn't fit the route's
`output_model` fails the job that ran, which records the 500 the client got
(issue 22), and the client never sees the data that failed, with or without
a middleware (issue 25)."""

import importlib.util

import pytest
from pydantic import BaseModel
from starlette.testclient import TestClient

from octopus_live.engine import OctopusLiveEngine

needs_core = pytest.mark.skipif(importlib.util.find_spec("octopus_core") is None,
                                reason="octopus_core is not installed")


@pytest.fixture(params=[pytest.param("core", marks=needs_core), "python"])
def engine(request):
    return request.param


def app(engine, tmp_path, blueprint, activity, models=None):
    e = OctopusLiveEngine(engine=engine)
    for name, cls in (models or {}).items():
        e.register_model(name, cls)
    e.register_activity("Act", activity)
    (tmp_path / "bp.yaml").write_text(blueprint)
    e.load_blueprint_file(str(tmp_path / "bp.yaml"))
    return TestClient(e.create_api_app(), raise_server_exceptions=False)


def job(client, job_id):
    jobs = client.get("/api/jobs").json()
    jobs = jobs if isinstance(jobs, list) else jobs.get("jobs", [])
    return next(j for j in jobs if j["job_id"] == job_id)


PLAIN = """
workflow_name: shop
version: "1.0.0"
api:
  - route: /api/v1/cart/quote
    method: POST
    steps:
      - id: act
        activity: Act
        is_output: true
"""


@pytest.mark.parametrize("message", [
    "invalid literal for int() with base 10: 'lots'",   # was 400
    "database credentials expired",                     # was 401
    "access denied to /var/data",                       # was 403
    "config file does not exist",                       # was 404
    "upstream rate limit hit",                          # was 429
])
def test_an_unmapped_error_answers_500_whatever_its_message_says(engine, tmp_path, message):
    def act(p):
        raise ValueError(message)
    client = app(engine, tmp_path, PLAIN, act)
    res = client.post("/api/v1/cart/quote", json={})
    assert res.status_code == 500, res.text
    assert job(client, res.headers["x-job-id"])["status_code"] == 500


class Line(BaseModel):
    sku: str
    name: str


class Quote(BaseModel):
    lines: list[Line]


TYPED = """
workflow_name: shop
version: "1.0.0"
{middlewares}
api:
  - route: /api/v1/cart/quote
    method: POST
    output_model: Quote
    steps:
      - id: act
        activity: Act
        is_output: true
"""


@pytest.mark.parametrize("middlewares", ["", "middlewares:\n  - name: CorrelationIdMiddleware"],
                         ids=["no-middleware", "a-middleware"])
def test_an_answer_that_doesnt_fit_the_output_model_fails_the_job(engine, tmp_path, middlewares):
    client = app(engine, tmp_path, TYPED.format(middlewares=middlewares),
                 lambda p: {"lines": [{"sku": "MUG-01", "card": "4111111111111111"}]},
                 models={"Quote": Quote})
    res = client.post("/api/v1/cart/quote", json={})
    assert res.status_code == 500
    # Nothing of the data, nor the validation errors that quote it.
    assert "4111" not in res.text and "MUG-01" not in res.text and "validation" not in res.text.lower()
    # The ID is the job that ran, not a middleware's, and it records the 500.
    job_id = res.headers["x-job-id"]
    assert not job_id.startswith("job-mw-")
    assert res.headers["x-execution-status"] == "FAILED"
    recorded = job(client, job_id)
    assert recorded["status"] == "FAILED" and recorded["status_code"] == 500
    assert client.get(f"/api/v1.0.0/shop/status/{job_id}").json()["status"] == "FAILED"


def test_an_answer_that_fits_the_output_model_is_unchanged(engine, tmp_path):
    client = app(engine, tmp_path, TYPED.format(middlewares=""),
                 lambda p: {"lines": [{"sku": "MUG-01", "name": "Mug"}]}, models={"Quote": Quote})
    res = client.post("/api/v1/cart/quote", json={})
    assert res.status_code == 200, res.text
    assert res.json() == {"lines": [{"sku": "MUG-01", "name": "Mug"}]}
    assert job(client, res.headers["x-job-id"])["status"] == "COMPLETED"
