"""What trusted middleware sets wins over the request, on every route and both
engines, as in Go, Rust and the core: a client can't replace an injected value,
send `_injected_*` or `_auth_claims`, or choose its own address. Injected
values are given as `_injected_<key>` only (D33): a name the body can send
stays what the client sent."""

import importlib.util
import threading

import pytest
from starlette.testclient import TestClient

from octopus_live.domain.services.middleware import LiveMiddleware
from octopus_live.engine import OctopusLiveEngine

BLUEPRINT = """
workflow_name: inj
version: "1.0.0"
steps:
  - id: see
    activity: See
api:
  - route: /api/v1.0.0/inj/declared
    method: POST
    steps:
      - id: see
        activity: See
        is_output: true
"""

ENGINES = ["python", pytest.param("core", marks=pytest.mark.skipif(
    importlib.util.find_spec("octopus_core") is None, reason="octopus_core is not installed"))]

ROUTES = ["/api/v1.0.0/inj/execute", "/api/v1.0.0/inj/initiate", "/api/v1.0.0/inj/declared"]

FORGED = {
    "user_id": "mallory",
    "tenant_id": "other-tenant",
    "_injected_role": "admin",
    "_injected_user_id": "mallory",
    "_auth_claims": {"role": "admin"},
    "client_ip": "6.6.6.6",
    "client_host": "6.6.6.6",
}
SPOOFED_HEADERS = {"X-Forwarded-For": "7.7.7.7", "X-Real-IP": "7.7.7.7"}


class InjectAlice(LiveMiddleware):
    """Stands in for an auth middleware: the token says alice of tenant t1."""

    async def process(self, request, call_next):
        request.state.workflow_injections = {"user_id": "alice"}
        request.state.auth_claims = {"sub": "alice", "tenant_id": "t1"}
        return await call_next(request)


def _client(mode, tmp_path, with_middleware):
    seen = []
    ran = threading.Event()

    def see(payload):
        seen.append(dict(payload))
        ran.set()
        return {}

    e = OctopusLiveEngine(engine=mode)
    e.register_activity("See", see)
    if with_middleware:
        e.use(InjectAlice())
    bp_file = tmp_path / "inj.yaml"
    bp_file.write_text(BLUEPRINT)
    e.load_blueprint_file(str(bp_file))
    client = TestClient(e.create_api_app())

    def send(route):
        seen.clear()
        ran.clear()
        res = client.post(route, json=dict(FORGED), headers=SPOOFED_HEADERS)
        # /initiate answers 202 Accepted (decision D29).
        assert res.status_code == (202 if route.endswith("/initiate") else 200), res.text
        assert ran.wait(5), f"{route}: the activity never ran"
        return seen[0]

    return send


@pytest.mark.parametrize("mode", ENGINES)
@pytest.mark.parametrize("route", ROUTES)
def test_middleware_values_win(mode, route, tmp_path):
    got = _client(mode, tmp_path, with_middleware=True)(route)
    assert got["_injected_user_id"] == "alice"
    # D33: the body's own keys stay the body's; no claim is copied under its
    # bare name.
    assert got["user_id"] == "mallory"
    assert got["tenant_id"] == "other-tenant"
    assert "sub" not in got
    assert got["_auth_claims"] == {"sub": "alice", "tenant_id": "t1"}
    assert "_injected_role" not in got
    assert (got["client_ip"], got["client_host"]) == ("127.0.0.1", "127.0.0.1")


@pytest.mark.parametrize("mode", ENGINES)
@pytest.mark.parametrize("route", ROUTES)
def test_reserved_keys_are_dropped_without_middleware(mode, route, tmp_path):
    got = _client(mode, tmp_path, with_middleware=False)(route)
    assert got["user_id"] == "mallory"  # nothing injected: the request's own value
    assert not [k for k in got if k.startswith("_injected_")]
    assert "_auth_claims" not in got
    assert (got["client_ip"], got["client_host"]) == ("127.0.0.1", "127.0.0.1")


@pytest.mark.parametrize("mode", ENGINES)
def test_forwarded_headers_count_from_a_trusted_proxy(mode, tmp_path):
    seen = []
    e = OctopusLiveEngine(engine=mode, trusted_proxies=["127.0.0.1"])
    e.register_activity("See", lambda p: seen.append(dict(p)) or {})
    bp_file = tmp_path / "inj.yaml"
    bp_file.write_text(BLUEPRINT)
    e.load_blueprint_file(str(bp_file))
    client = TestClient(e.create_api_app())
    res = client.post("/api/v1.0.0/inj/execute", json={}, headers={"X-Forwarded-For": "203.0.113.9"})
    assert res.status_code == 200, res.text
    assert seen[0]["client_ip"] == "203.0.113.9"


ANSWER_BLUEPRINT = """
workflow_name: inj
version: "1.0.0"
steps:
  - id: see
    activity: See
api:
  - route: /api/v1.0.0/inj/declared
    method: POST
    steps:
      - id: see
        activity: See
"""


@pytest.mark.parametrize("mode", ENGINES)
@pytest.mark.parametrize("path", [
    "/api/v1.0.0/inj/execute",
    "/api/v1.0.0/inj/execute?raw=1",
    "/api/v1.0.0/inj/declared",
    "/api/v1.0.0/inj/declared?raw=1",
])
def test_answers_leave_injected_values_out(mode, path, tmp_path):
    """D27: the token's claims and the injected copies stay on the server."""
    e = OctopusLiveEngine(engine=mode)
    e.register_activity("See", lambda p: {"seen": True})
    e.use(InjectAlice())
    bp_file = tmp_path / "inj.yaml"
    bp_file.write_text(ANSWER_BLUEPRINT)
    e.load_blueprint_file(str(bp_file))
    res = TestClient(e.create_api_app()).post(path, json={"x": 1})
    assert res.status_code == 200, res.text
    body = res.json()
    data = body["data"] if "raw=1" in path else body
    assert data["seen"] is True
    # D33: nothing middleware set is in the data under a bare name either, so
    # the answer never names the caller.
    assert "user_id" not in data
    assert "alice" not in res.text
    assert not [k for k in data if k.startswith("_injected_")], data
    assert "_auth_claims" not in data
    assert "_injected_" not in res.text and "_auth_claims" not in res.text
