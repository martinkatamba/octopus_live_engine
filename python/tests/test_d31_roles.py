"""D31: roles for API keys, keys from an activity, and no roles a client
sets itself, through the routes on both engines; the load checks."""

import base64
import hashlib
import hmac
import importlib.util
import json

import pytest
from starlette.testclient import TestClient

from octopus_live.engine import OctopusLiveEngine

needs_core = pytest.mark.skipif(importlib.util.find_spec("octopus_core") is None,
                                reason="octopus_core is not installed")

SECRET = "change-me"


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


def blueprint(keys="", activity="", roles_header=""):
    """Partners call with API keys; `/admin` routes need the admin role. The
    open route has no auth middleware."""
    return f"""
workflow_name: partners
version: "1.0.0"
middlewares:
  - name: ResponseAuditMiddleware
    activity: Audit
    async: false
    config: {{fields: [route, client_id, roles]}}
  - name: ApiKeyAuthMiddleware
    includes: [/api/v1/partner/*]
{activity}
    config:
      header_name: X-API-Key
{keys}
  - name: RoleAuthorizationMiddleware
    includes: [/api/v1/partner/admin, /api/v1/open/admin]
    config:
      required_roles: [admin]
{roles_header}
api:
  - route: /api/v1/partner/orders
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
  - route: /api/v1/partner/admin
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
  - route: /api/v1/open/admin
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
"""


STATIC_KEYS = """      api_keys:
        back-office: {key: k-2c71d0, roles: [admin]}
        web: k-7f3a9c"""


class KeyExpired(Exception):
    pass


class App:
    def __init__(self, tmp_path, yaml, engine, verify=None):
        self.audits = []
        self.lookups = []
        e = OctopusLiveEngine(engine=engine)
        e.register_activity("Audit", lambda p: self.audits.append(dict(p)) or {})
        e.register_activity("Who", lambda p: {k: p.get(k) for k in
                                              ("_injected_auth", "_injected_client_id", "_injected_roles")})
        if verify is not None:
            def lookup(payload):
                self.lookups.append(dict(payload))
                return verify(payload)
            e.register_activity("VerifyApiKey", lookup)
        f = tmp_path / "bp.yaml"
        f.write_text(yaml)
        e.load_blueprint_file(str(f))
        self.client = TestClient(e.create_api_app())

    def post(self, path, **headers):
        return self.client.post(path, json={"roles": "from-body"}, headers=headers)


def test_a_named_keys_roles_pass_the_role_check(tmp_path, engine):
    app = App(tmp_path, blueprint(STATIC_KEYS), engine)
    res = app.post("/api/v1/partner/admin", **{"X-API-Key": "k-2c71d0"})
    assert res.status_code == 200, res.text
    assert res.json() == {"_injected_auth": "api_key", "_injected_client_id": "back-office",
                          "_injected_roles": ["admin"]}
    assert app.audits[-1]["roles"] == ["admin"]
    # A key without roles is refused, whatever header it sends (the bypass D31 closes).
    res = app.post("/api/v1/partner/admin", **{"X-API-Key": "k-7f3a9c", "X-User-Roles": "admin"})
    assert res.status_code == 403, res.text
    assert app.post("/api/v1/partner/orders", **{"X-API-Key": "k-7f3a9c"}).json()["_injected_roles"] == []


def test_the_roles_header_counts_only_when_named_and_nobody_authenticated(tmp_path, engine):
    app = App(tmp_path, blueprint(STATIC_KEYS), engine)
    assert app.post("/api/v1/open/admin", **{"X-User-Roles": "admin"}).status_code == 403
    named = blueprint(STATIC_KEYS, roles_header="      roles_header: X-User-Roles")
    app = App(tmp_path, named, engine)
    assert app.post("/api/v1/open/admin", **{"X-User-Roles": "admin"}).status_code == 200
    # Never for a caller someone authenticated.
    res = app.post("/api/v1/partner/admin", **{"X-API-Key": "k-7f3a9c", "X-User-Roles": "admin"})
    assert res.status_code == 403


def test_roles_from_the_environment(tmp_path, engine, monkeypatch):
    monkeypatch.setenv("OCTOPUS_API_KEYS", "back-office=k-2c71d0:admin|ops, web=k-7f3a9c")
    app = App(tmp_path, blueprint(), engine)
    res = app.post("/api/v1/partner/admin", **{"X-API-Key": "k-2c71d0"})
    assert res.status_code == 200, res.text
    assert res.json()["_injected_roles"] == ["admin", "ops"]
    assert app.post("/api/v1/partner/admin", **{"X-API-Key": "k-7f3a9c"}).status_code == 403


def test_a_tokens_roles_reach_activities(tmp_path, engine):
    yaml = blueprint(STATIC_KEYS).replace(
        "  - name: ApiKeyAuthMiddleware",
        f"  - name: BearerAuthAndClaimsMiddleware\n    includes: [/api/v1/open/*]\n"
        f"    config: {{jwt_secret: {SECRET}}}\n  - name: ApiKeyAuthMiddleware")
    app = App(tmp_path, yaml, engine)
    res = app.post("/api/v1/open/admin", Authorization=token({"sub": "u-1", "roles": ["admin"]}))
    assert res.status_code == 200, res.text
    assert res.json()["_injected_roles"] == ["admin"]
    assert app.post("/api/v1/open/admin", Authorization=token({"sub": "u-1"})).status_code == 403


def partner_acme(payload):
    if payload["key_sha256"] == hashlib.sha256(b"k-91be42").hexdigest():
        return {"client_id": "partner-acme", "roles": ["admin"]}
    return None


LOOKUP = "    activity: VerifyApiKey"


def test_a_lookup_activity_finds_keys_no_static_key_matches(tmp_path, engine):
    app = App(tmp_path, blueprint(STATIC_KEYS, LOOKUP), engine, verify=partner_acme)
    res = app.post("/api/v1/partner/admin", **{"X-API-Key": "k-91be42"})
    assert res.status_code == 200, res.text
    assert res.json() == {"_injected_auth": "api_key", "_injected_client_id": "partner-acme",
                          "_injected_roles": ["admin"]}
    got = app.lookups[0]
    assert sorted(got) == ["header", "key_sha256", "method", "route"]
    assert got["header"] == "X-API-Key" and got["route"] == "/api/v1/partner/admin" and got["method"] == "POST"
    assert "k-91be42" not in json.dumps(got)
    # Static keys first, without asking the activity.
    assert app.post("/api/v1/partner/orders", **{"X-API-Key": "k-7f3a9c"}).status_code == 200
    assert len(app.lookups) == 1
    # An unknown key is a wrong key; without a cache, each asks again.
    res = app.post("/api/v1/partner/orders", **{"X-API-Key": "k-nope"})
    assert res.status_code == 401 and res.json()["error"] == "InvalidApiKeyException"
    app.post("/api/v1/partner/orders", **{"X-API-Key": "k-91be42"})
    assert len(app.lookups) == 3


def test_found_callers_are_cached_and_unknown_keys_never_are(tmp_path, engine):
    yaml = blueprint("      cache_seconds: 60", LOOKUP)
    app = App(tmp_path, yaml, engine, verify=partner_acme)
    for _ in range(3):
        assert app.post("/api/v1/partner/orders", **{"X-API-Key": "k-91be42"}).status_code == 200
    assert len(app.lookups) == 1
    for _ in range(2):
        assert app.post("/api/v1/partner/orders", **{"X-API-Key": "k-nope"}).status_code == 401
    assert len(app.lookups) == 3


def test_a_failing_or_missing_lookup_activity_answers_503(tmp_path, engine):
    def down(payload):
        raise RuntimeError("database down")
    app = App(tmp_path, blueprint("", LOOKUP), engine, verify=down)
    res = app.post("/api/v1/partner/orders", **{"X-API-Key": "k-1"})
    assert res.status_code == 503 and res.json()["error"] == "ApiKeyLookupFailed"

    app = App(tmp_path, blueprint("", LOOKUP), engine, verify=lambda p: {"roles": ["admin"]})
    assert app.post("/api/v1/partner/orders", **{"X-API-Key": "k-1"}).status_code == 503

    app = App(tmp_path, blueprint("", LOOKUP), engine)
    res = app.post("/api/v1/partner/orders", **{"X-API-Key": "k-1"})
    assert res.status_code == 503 and res.json()["error"] == "ApiKeyLookupFailed"


def test_the_lookup_activitys_own_error_can_be_mapped(tmp_path, engine):
    def expired(payload):
        raise KeyExpired("key expired")
    mapped = LOOKUP + ("\n    exceptions:\n      - exception: KeyExpired\n        code: 401\n"
                       "        message: This key has expired; ask for a new one")
    app = App(tmp_path, blueprint("", mapped), engine, verify=expired)
    res = app.post("/api/v1/partner/orders", **{"X-API-Key": "k-1"})
    assert res.status_code == 401, res.text
    assert res.json()["error"] == "KeyExpired"
    assert res.json()["detail"] == "This key has expired; ask for a new one"


@pytest.mark.parametrize("keys,want", [
    ("      api_keys:\n        a: {key: s3cr3t, roles: admin}", "must be a list of names"),
    ("      api_keys:\n        a: {key: s3cr3t, roles: [\"\"]}", "has an empty role"),
    ("      api_keys:\n        a: {key: s3cr3t, roles: [\"a:b\"]}", "has a role holding"),
    ("      api_keys:\n        a: {key: s3cr3t, role: admin}", "give only key and roles"),
    ("      cache_seconds: -1", "cache_seconds"),
    ("      cache_seconds: 1.5", "cache_seconds"),
])
def test_bad_d31_settings_are_refused_at_load(tmp_path, engine, keys, want):
    with pytest.raises(Exception) as ex:
        App(tmp_path, blueprint(keys, LOOKUP), engine)
    assert want in str(ex.value)
    assert "s3cr3t" not in str(ex.value)
