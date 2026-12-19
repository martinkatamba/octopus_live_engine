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


# After D30: API keys from OCTOPUS_API_KEYS, when the blueprint gives none.

def partners_blueprint(config):
    return f"""
workflow_name: partners
version: "1.0.0"
middlewares:
  - name: ApiKeyAuthMiddleware
    {config}
api:
  - route: /api/v1/partner/orders
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
"""


def test_api_keys_come_from_the_environment_when_the_blueprint_gives_none(tmp_path, engine, monkeypatch):
    monkeypatch.setenv("OCTOPUS_API_KEYS", "partner-acme=k-91be42, checkout-web=k-7f3a9c==")
    app = App(tmp_path, partners_blueprint("excludes: [/health]"), engine=engine)
    res = app.post("/api/v1/partner/orders", **{"X-API-Key": "k-7f3a9c=="})
    assert res.status_code == 200, res.text
    assert res.json()["_injected_client_id"] == "checkout-web"
    assert res.json()["_injected_auth"] == "api_key"
    assert app.post("/api/v1/partner/orders", **{"X-API-Key": "k-nope"}).status_code == 401
    assert app.post("/api/v1/partner/orders").status_code == 401

    # Keys in the blueprint win.
    app = App(tmp_path, partners_blueprint("config: {api_keys: {own: k-own}}"), engine=engine)
    assert app.post("/api/v1/partner/orders", **{"X-API-Key": "k-own"}).status_code == 200
    assert app.post("/api/v1/partner/orders", **{"X-API-Key": "k-91be42"}).status_code == 401

    # Unset: no keys, as before.
    monkeypatch.delenv("OCTOPUS_API_KEYS")
    app = App(tmp_path, partners_blueprint("excludes: [/health]"), engine=engine)
    assert app.post("/api/v1/partner/orders", **{"X-API-Key": "k-91be42"}).status_code == 401


def test_a_bad_api_keys_variable_is_refused_at_load(tmp_path, monkeypatch):
    monkeypatch.setenv("OCTOPUS_API_KEYS", "partner-acme=k-91be42,k-7f3a9c")
    with pytest.raises(Exception) as ex:
        App(tmp_path, partners_blueprint("excludes: [/health]"), engine="python")
    assert "OCTOPUS_API_KEYS: entry 2 has no name" in str(ex.value)
    assert "k-7f3a9c" not in str(ex.value) and "k-91be42" not in str(ex.value)
    # Not when the blueprint gives its own keys.
    App(tmp_path, partners_blueprint("config: {api_keys: [k-own]}"), engine="python")


@pytest.mark.parametrize("env,want", [
    ("a=k1,s3cr3t-key", "entry 2 has no name"),
    ("=s3cr3t-key", "entry 1 has no name"),
    ("a=k1, b= ", '"b" is empty'),
    ("a=s3cr3t|key", "\"a\" holds ':' or '|'"),
    ("a=s3cr3t:", '"a" has an empty role'),
    ("a=s3cr3t:x||y", '"a" has an empty role'),
    ("a=s3cr3t:x:y", '"a" has a role holding'),
    ("a=k1,a=s3cr3t-key", '"a" is given twice'),
    ("a=s3cr3t-key,b=s3cr3t-key", '"a" and "b" are the same key'),
])
def test_bad_api_keys_in_the_environment_never_show_a_key(env, want):
    from octopus_live.domain.models.models import parse_api_keys_env
    with pytest.raises(ValueError) as ex:
        parse_api_keys_env(env)
    msg = str(ex.value)
    assert msg.startswith("OCTOPUS_API_KEYS: ") and want in msg, msg
    assert "s3cr3t" not in msg and "k1" not in msg, msg


def test_the_api_keys_variable_is_read_as_name_key_pairs():
    from octopus_live.domain.models.models import parse_api_keys_env
    keys = parse_api_keys_env(" a = k1, b=s3cr3t==,, ")
    assert keys.named == {"a": "k1", "b": "s3cr3t=="} and keys.roles == {} and keys.listed == []
    assert parse_api_keys_env(None).named == {} and parse_api_keys_env("  ").named == {}
