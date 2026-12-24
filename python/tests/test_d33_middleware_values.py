"""D33: what middleware gives activities, on both engines. A token's claims
and the caller reach activities under `_injected_*` only, so a body can't pass
for the token; a refusal's activity never gets the request's credentials."""

import base64
import hashlib
import hmac
import importlib.util
import json
import threading

import pytest
from starlette.testclient import TestClient

from octopus_live.engine import OctopusLiveEngine

SECRET = "d33-secret"

needs_core = pytest.mark.skipif(importlib.util.find_spec("octopus_core") is None,
                                reason="octopus_core is not installed")


@pytest.fixture(params=[pytest.param("core", marks=needs_core), "python"])
def engine(request):
    return request.param


def token(claims):
    def b64(b):
        return base64.urlsafe_b64encode(b).rstrip(b"=").decode()
    head = b64(json.dumps({"alg": "HS256", "typ": "JWT"}).encode())
    body = b64(json.dumps(claims).encode())
    sig = b64(hmac.new(SECRET.encode(), f"{head}.{body}".encode(), hashlib.sha256).digest())
    return f"Bearer {head}.{body}.{sig}"


CALLERS = f"""
workflow_name: shop
version: "1.0.0"
auth: any
middlewares:
  - name: BearerAuthAndClaimsMiddleware
    config: {{jwt_secret: {SECRET}}}
  - name: ApiKeyAuthMiddleware
    config:
      api_keys: {{partner-acme: k-91be42}}
api:
  - route: /api/v1/orders
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
"""


def test_a_tokens_claims_reach_activities_under_injected_names_only(engine, tmp_path):
    seen = []
    e = OctopusLiveEngine(engine=engine)
    e.register_activity("Who", lambda p: seen.append(dict(p)) or {"ok": True})
    (tmp_path / "bp.yaml").write_text(CALLERS)
    e.load_blueprint_file(str(tmp_path / "bp.yaml"))
    client = TestClient(e.create_api_app())
    body = {"user_id": "mallory", "sub": "forged", "roles": ["admin"]}

    res = client.post("/api/v1/orders", json=body, headers={
        "Authorization": token({"sub": "ada", "customer_tier": "gold", "exp": 4102444800})})
    assert res.status_code == 200, res.text
    got = seen[-1]
    assert got["_injected_sub"] == "ada"
    assert got["_injected_customer_tier"] == "gold"
    assert got["_injected_user_id"] == "ada"
    assert got["_injected_auth"] == "jwt"
    # The body's, never the token's; and no claim under its own name.
    assert got["sub"] == "forged"
    assert got["user_id"] == "mallory"
    assert got["roles"] == ["admin"]
    assert "customer_tier" not in got and "exp" not in got

    res = client.post("/api/v1/orders", json=body, headers={"X-API-Key": "k-91be42"})
    assert res.status_code == 200, res.text
    got = seen[-1]
    assert got["_injected_client_id"] == "partner-acme"
    assert "_injected_user_id" not in got
    assert (got["user_id"], got["sub"], got["roles"]) == ("mallory", "forged", ["admin"])


REFUSAL = f"""
workflow_name: guarded
version: "1.0.0"
middlewares:
  - name: BearerAuthAndClaimsMiddleware
    config: {{jwt_secret: {SECRET}}}
    exceptions:
      - exception: UserNotAuthenticated
        code: 401
        activity: Flag
api:
  - route: /api/v1/guarded
    method: POST
    steps:
      - id: ok
        activity: Ok
        is_output: true
"""


def test_a_refusals_activity_never_gets_the_credentials(engine, tmp_path):
    got = []
    ran = threading.Event()

    def flag(p):
        got.append(dict(p))
        ran.set()
        return {}

    e = OctopusLiveEngine(engine=engine)
    e.register_activity("Flag", flag)
    e.register_activity("Ok", lambda p: {"ok": True})
    (tmp_path / "bp.yaml").write_text(REFUSAL)
    e.load_blueprint_file(str(tmp_path / "bp.yaml"))
    client = TestClient(e.create_api_app())

    res = client.post("/api/v1/guarded?api_key=q-secret", json={"password": "b-secret"}, headers={
        "Authorization": "Bearer not-a-token", "X-API-Key": "h-secret", "Cookie": "session=c-secret"})
    assert res.status_code == 401, res.text
    assert ran.wait(5), "the refusal's activity never ran"
    seen = got[0]
    for key in ("headers", "query_params", "data"):
        assert key not in seen, f"the refusal's activity got {key}"
    text = json.dumps(seen, default=str)
    for secret in ("not-a-token", "h-secret", "c-secret", "q-secret", "b-secret"):
        assert secret not in text, f"the refusal's activity got {secret}: {text}"
    assert seen["exception"] == "UserNotAuthenticated"
    assert (seen["path"], seen["route"], seen["method"]) == ("/api/v1/guarded", "/api/v1/guarded", "POST")
    assert seen["status_code"] == 401
    assert seen["client_ip"] == seen["client_host"] == "127.0.0.1"
