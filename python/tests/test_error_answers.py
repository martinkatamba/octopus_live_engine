"""What a failed job answers, on both engines: the body the reference
documents (`error`, `detail`, `status_code`, plus `job_id` and `status`, as
the core answers; up to 9.0.0 it was `{"detail"}`, the tutorial's issue 2),
with the headers of the `exceptions` entry or global handler that mapped
the failure (issue 1). A catch-all, such as the global handler, records the
error's own type and gives it to its activity, not `*` (issue 4)."""

import importlib.util

import pytest
from starlette.testclient import TestClient

from octopus_live.engine import OctopusLiveEngine

needs_core = pytest.mark.skipif(importlib.util.find_spec("octopus_core") is None,
                                reason="octopus_core is not installed")

BLUEPRINT = """
workflow_name: shop
version: "1.0.0"
error_handling:
  global_handler:
    activity: Report
    code: 503
    message: "Try again later"
    headers: {Retry-After: "30"}
api:
  - route: /api/v1/orders
    method: POST
    steps:
      - id: reserve
        activity: Reserve
        is_output: true
        exceptions:
          - exception: KeyError
            code: 404
            message: "No such item"
            headers: {X-Reason: unknown-item}
"""


@pytest.fixture(params=[pytest.param("core", marks=needs_core), "python"])
def shop(request, tmp_path):
    reports = []

    def reserve(p):
        if p.get("sku") == "missing":
            raise KeyError("missing")
        return {"n": 1 / 0}

    e = OctopusLiveEngine(engine=request.param)
    e.register_activity("Reserve", reserve)
    e.register_activity("Report", lambda p: reports.append(p) or {})
    (tmp_path / "bp.yaml").write_text(BLUEPRINT)
    e.load_blueprint_file(str(tmp_path / "bp.yaml"))
    return TestClient(e.create_api_app(), raise_server_exceptions=False), reports


def test_a_mapped_error_answers_with_the_entrys_headers_and_the_documented_body(shop):
    client, _ = shop
    res = client.post("/api/v1/orders", json={"sku": "missing"})
    assert res.status_code == 404
    assert res.headers["x-reason"] == "unknown-item"
    body = res.json()
    assert body["error"] == "KeyError"
    assert body["detail"] == "No such item"
    assert body["status_code"] == 404
    assert body["job_id"] == res.headers["x-job-id"]
    assert body["status"] == "FAILED"


def test_the_global_handler_sends_its_headers_and_names_the_errors_type(shop):
    client, reports = shop
    res = client.post("/api/v1/orders", json={"sku": "INK-04"})
    assert res.status_code == 503
    assert res.headers["retry-after"] == "30"
    assert "x-reason" not in res.headers
    body = res.json()
    assert body["error"] == "ZeroDivisionError" and body["detail"] == "Try again later"
    assert reports and reports[-1]["error_type"] == "ZeroDivisionError"
    assert reports[-1]["exception"] == "ZeroDivisionError"
