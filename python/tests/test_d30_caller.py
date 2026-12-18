"""D30: who called, and how. The caller in the audit and in activities, and
`auth: any`, through the routes on both engines; the load checks."""

import base64
import hashlib
import hmac
import importlib.util
import json

import pytest
from starlette.testclient import TestClient

from octopus_live.domain.services.middleware import LiveMiddleware
from octopus_live.engine import OctopusLiveEngine

SECRET = "change-me"

needs_core = pytest.mark.skipif(importlib.util.find_spec("octopus_core") is None,
                                reason="octopus_core is not installed")


@pytest.fixture(params=[pytest.param("core", marks=needs_core), "python"])
def engine(request):
    """Each route test runs on the core and on the Python engine."""
    return request.param


def token(claims):
    def b64(b):
        return base64.urlsafe_b64encode(b).rstrip(b"=").decode()
    head = b64(json.dumps({"alg": "HS256", "typ": "JWT"}).encode())
    body = b64(json.dumps(claims).encode())
    sig = b64(hmac.new(SECRET.encode(), f"{head}.{body}".encode(), hashlib.sha256).digest())
    return f"Bearer {head}.{body}.{sig}"


def blueprint(auth="", audit_config=""):
    """decisions.md, D30 "Either credential", with an audit first."""
    return f"""
workflow_name: checkout
version: "1.0.0"
{auth}
middlewares:
  - name: ResponseAuditMiddleware
    activity: Audit
    async: false
{audit_config}
  - name: BearerAuthAndClaimsMiddleware
    includes: [/api/v1/checkout/*, /api/v1/account/*]
    excludes: [/api/v1/checkout/quote]
    config: {{jwt_secret: {SECRET}}}
  - name: ApiKeyAuthMiddleware
    includes: [/api/v1/checkout/*, /api/v1/partner/*]
    config:
      api_keys: {{partner-acme: k-91be42}}
steps:
  - id: who
    activity: Who
api:
  - route: /api/v1/checkout/orders
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
  - route: /api/v1/checkout/quote
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
  - route: /api/v1/catalog
    method: GET
    steps:
      - id: who
        activity: Who
        is_output: true
"""


class App:
    def __init__(self, tmp_path, yaml, setup=None, engine="core"):
        self.audits = []
        self.inputs = []
        e = OctopusLiveEngine(engine=engine)
        e.register_activity("Audit", lambda p: self.audits.append(dict(p)) or {})

        def who(payload):
            self.inputs.append(dict(payload))
            return {k: payload[k] for k in ("_injected_auth", "_injected_client_id", "client_id", "auth")
                    if k in payload}
        e.register_activity("Who", who)
        if setup:
            setup(e)
        f = tmp_path / "bp.yaml"
        f.write_text(yaml)
        e.load_blueprint_file(str(f))
        self.client = TestClient(e.create_api_app())

    def post(self, path, **headers):
        return self.client.post(path, json={"client_id": "from-body"}, headers=headers)


def test_the_audit_records_the_caller_and_no_customer_tier(tmp_path, engine):
    app = App(tmp_path, blueprint(), engine=engine)
    jwt = token({"sub": "u-1", "customer_tier": "GOLD"})
    res = app.post("/api/v1/checkout/orders", **{"X-API-Key": "k-91be42", "Authorization": jwt})
    assert res.status_code == 200, res.text
    audit = app.audits[-1]
    assert sorted(audit) == ["auth", "client_id", "duration_ms", "job_id", "method", "route",
                             "status_code", "user_id"]
    # Under all, both ran; the API key middleware came last.
    assert audit["auth"] == "api_key"
    assert audit["client_id"] == "partner-acme"
    assert audit["user_id"] == "u-1"
    assert audit["job_id"] == res.headers.get("X-Job-ID")


def test_audit_fields_declare_the_payload(tmp_path, engine):
    app = App(tmp_path, blueprint(
        "auth: any",
        '    config:\n      fields: [route, client_id, "claim:customer_tier", "header:X-Request-ID", "query:channel"]'), engine=engine)
    jwt = token({"sub": "u-1", "customer_tier": "GOLD"})
    app.post("/api/v1/checkout/orders?channel=web", **{"Authorization": jwt, "X-Request-ID": "r-9"})
    assert app.audits[-1] == {"route": "/api/v1/checkout/orders", "client_id": None,
                              "customer_tier": "GOLD", "X-Request-ID": "r-9", "channel": "web"}


def test_auth_any_takes_either_credential(tmp_path, engine):
    app = App(tmp_path, blueprint("auth: any"), engine=engine)
    jwt = {"Authorization": token({"sub": "u-1"})}
    key = {"X-API-Key": "k-91be42"}

    none = app.post("/api/v1/checkout/orders")
    assert none.status_code == 401
    assert ("Authentication required: send an Authorization bearer token or an X-API-Key header"
            in none.text)

    by_key = app.post("/api/v1/checkout/orders", **key)
    assert by_key.status_code == 200, by_key.text
    # Activities get the caller as `_injected_*` only.
    assert by_key.json() == {"_injected_auth": "api_key", "_injected_client_id": "partner-acme",
                             "client_id": "from-body"}

    by_jwt = app.post("/api/v1/checkout/orders", **jwt)
    assert by_jwt.status_code == 200, by_jwt.text
    assert by_jwt.json()["_injected_auth"] == "jwt"
    assert app.audits[-1]["user_id"] == "u-1"

    assert app.post("/api/v1/checkout/orders", **jwt, **key).status_code == 400

    quote = app.post("/api/v1/checkout/quote", **jwt)
    assert quote.status_code == 401
    assert "Authentication required: send an X-API-Key header" in quote.text
    assert app.post("/api/v1/checkout/quote", **key).status_code == 200
    assert app.client.get("/api/v1/catalog").status_code == 200
    assert app.post("/api/v1/checkout/orders", **{"X-API-Key": "nope"}).status_code == 401


def test_execute_gives_activities_the_caller(tmp_path, engine):
    app = App(tmp_path, blueprint("auth: any").replace(
        "    includes: [/api/v1/checkout/*, /api/v1/partner/*]\n", ""), engine=engine)
    res = app.post("/api/v1.0.0/checkout/execute", **{"X-API-Key": "k-91be42"})
    assert res.status_code == 200, res.text
    got = app.inputs[-1]
    assert (got["_injected_auth"], got["_injected_client_id"]) == ("api_key", "partner-acme")
    assert got["client_id"] == "from-body"
    # The answer is the job's data, which never shows injected values.
    assert "_injected_auth" not in res.text


class SessionAuth(LiveMiddleware):
    async def process(self, request, call_next):
        if request.headers.get("Cookie") == "session=s-1":
            request.state.auth = "session"
            request.state.user_id = "u-7"
        return await call_next(request)


def test_a_middleware_registered_as_auth_takes_part(tmp_path, engine):
    yaml = """
workflow_name: session
version: "1.0.0"
auth: any
middlewares:
  - name: SessionAuth
api:
  - route: /api/v1/me
    method: GET
    steps:
      - id: who
        activity: Who
        is_output: true
"""
    app = App(tmp_path, yaml, lambda e: e.register_middleware(
        "SessionAuth", SessionAuth, auth=True, credential="a session cookie"), engine=engine)
    refused = app.client.get("/api/v1/me")
    assert refused.status_code == 401
    assert "Authentication required: send a session cookie" in refused.text
    ok = app.client.get("/api/v1/me", headers={"Cookie": "session=s-1"})
    assert ok.status_code == 200, ok.text
    assert ok.json()["_injected_auth"] == "session"


@pytest.mark.parametrize("extra, mws, says", [
    ("auth: either\n", "", "auth must be all or any"),
    ("", "  - name: ApiKeyAuthMiddleware\n    config: {api_keys: {a: k1, b: k1}}\n", "same key"),
    ("", "  - name: ApiKeyAuthMiddleware\n    config: {api_keys: {a: ''}}\n", "is empty"),
    ("", "  - name: ResponseAuditMiddleware\n    activity: Audit\n    config: {fields: [job_id, customer_tier]}\n",
     "unknown audit field 'customer_tier'"),
    ("", "  - name: ResponseAuditMiddleware\n    activity: Audit\n    config: {fields: ['header:cookie']}\n",
     "credential"),
    ("", "  - name: ApiKeyAuthMiddleware\n    config: {api_keys: [k], header_name: X-Partner-Key}\n"
         "  - name: ResponseAuditMiddleware\n    activity: Audit\n    fields: ['header:x-partner-key']\n",
     "credential"),
    ("", "  - name: ResponseAuditMiddleware\n    activity: Audit\n    fields: [route, 'claim:route']\n",
     "two audit fields arrive as 'route'"),
])
def test_d30_settings_are_checked_at_load(tmp_path, extra, mws, says):
    e = OctopusLiveEngine(engine="python")
    f = tmp_path / "bp.yaml"
    mws = f"middlewares:\n{mws}" if mws else "middlewares: []\n"
    f.write_text(f"workflow_name: w\nversion: '1'\n{extra}{mws}steps:\n  - id: a\n    activity: A\n")
    with pytest.raises(ValueError, match=says):
        e.load_blueprint_file(str(f))


def test_good_d30_settings_load(tmp_path):
    e = OctopusLiveEngine(engine="python")
    f = tmp_path / "bp.yaml"
    f.write_text(blueprint("auth: ANY", "    fields: [job_id, 'claim:customer_tier', 'header:X-Request-ID']"))
    e.load_blueprint_file(str(f))
    assert e.blueprint_repo.get("checkout").auth == "any"
