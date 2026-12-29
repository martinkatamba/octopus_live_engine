"""A blueprint's middlewares are found by the names the core accepts, and an
entry's `activity` and `async` reach the middleware, on both engines.

Up to 4.2.0 the Python SDK looked a name up exactly in its own registry, so
the core's other names and aliases (`AuditLogMiddleware`, `ApiKey`,
`rate_limit`, ...) were dropped without a word, and `activity` and `async`
beside the name never reached the middleware: `ResponseAuditMiddleware`
always ran `RecordResponseAuditLog`.
"""

import importlib.util
import logging

import pytest
from starlette.testclient import TestClient

from octopus_live.domain.services.middleware import (
    ApiKeyAuthMiddleware,
    BearerAuthAndClaimsMiddleware,
    CorrelationIdMiddleware,
    IpWhitelistMiddleware,
    LiveMiddleware,
    PayloadValidationMiddleware,
    RateLimitMiddleware,
    RedisCacheMiddleware,
    ResponseAuditMiddleware,
    RoleAuthorizationMiddleware,
)
from octopus_live.engine import OctopusLiveEngine

ENGINES = ["python", pytest.param("core", marks=pytest.mark.skipif(
    importlib.util.find_spec("octopus_core") is None, reason="octopus_core is not installed"))]

# The core's names and aliases for each built-in (its middleware factory, and
# "Built-in middlewares" in docs/blueprint-reference.md).
CORE_NAMES = {
    BearerAuthAndClaimsMiddleware: ["BearerAuthAndClaimsMiddleware", "BearerAuth", "BearerAuthAndClaims",
                                    "JwtAuthMiddleware", "JwtAuth"],
    ApiKeyAuthMiddleware: ["ApiKeyAuthMiddleware", "ApiKeyAuth", "ApiKey"],
    RoleAuthorizationMiddleware: ["RoleAuthorizationMiddleware", "RoleAuthorization", "RbacMiddleware", "Rbac"],
    RateLimitMiddleware: ["RateLimitMiddleware", "RateLimit", "RateLimiter"],
    IpWhitelistMiddleware: ["IpWhitelistMiddleware", "IpWhitelist", "IpFilter", "IpFilterMiddleware"],
    PayloadValidationMiddleware: ["PayloadValidationMiddleware", "PayloadValidation", "ValidationMiddleware",
                                  "Validation", "InputValidationMiddleware", "InputValidation",
                                  "BadRequestMiddleware", "BadRequest"],
    CorrelationIdMiddleware: ["CorrelationIdMiddleware", "CorrelationId", "RequestIdMiddleware", "RequestId"],
    RedisCacheMiddleware: ["RedisCacheMiddleware", "RedisCache", "CacheMiddleware", "Cache"],
    ResponseAuditMiddleware: ["ResponseAuditMiddleware", "ResponseAudit", "AuditLogMiddleware",
                              "AuditMiddleware"],
}


def _blueprint(middlewares: str, name: str = "names") -> str:
    return (
        f"workflow_name: {name}\nversion: \"1.0.0\"\nmiddlewares:\n{middlewares}"
        f"api:\n  - route: /api/v1/{name}/hello\n    method: GET\n    steps:\n"
        "      - id: greet\n        activity: Greet\n"
    )


def _engine(engine, tmp_path, *blueprints):
    e = OctopusLiveEngine(engine=engine)
    calls = []
    e.register_activity("Greet", lambda data: {"msg": "hi"})
    e.register_activity("WriteAuditLog", lambda data: calls.append(("WriteAuditLog", data["route"])) or {})
    e.register_activity("RecordResponseAuditLog",
                        lambda data: calls.append(("RecordResponseAuditLog", data["route"])) or {})
    for i, bp in enumerate(blueprints):
        path = tmp_path / f"bp{i}.yaml"
        path.write_text(bp)
        e.load_blueprint_file(str(path))
    return e, calls


def _declared(e):
    return [m for m in e._resolve_middlewares() if isinstance(m, LiveMiddleware)]


@pytest.mark.parametrize("cls,name", [(cls, n) for cls, names in CORE_NAMES.items() for n in names])
def test_every_core_name_finds_its_middleware(cls, name, tmp_path):
    e, _ = _engine("python", tmp_path, _blueprint(f"  - name: {name}\n"))
    assert [type(m) for m in _declared(e)] == [cls]


@pytest.mark.parametrize("name", ["rate_limit", "RATE-LIMIT", "rateLimit", " RateLimit "])
def test_names_ignore_case_underscores_and_dashes(name, tmp_path):
    e, _ = _engine("python", tmp_path, _blueprint(f"  - name: \"{name}\"\n"))
    assert [type(m) for m in _declared(e)] == [RateLimitMiddleware]


def test_an_unknown_name_is_ignored_with_a_warning(tmp_path, caplog):
    e, _ = _engine("python", tmp_path, _blueprint("  - name: AuditLgMiddleware\n    activity: WriteAuditLog\n"))
    with caplog.at_level(logging.WARNING, logger="octopus_live.engine"):
        assert _declared(e) == []
    assert "AuditLgMiddleware" in caplog.text and "'names'" in caplog.text


def test_a_name_registered_in_code_wins_over_a_builtin_alias(tmp_path):
    class MyAudit(LiveMiddleware):
        pass

    e, _ = _engine("python", tmp_path, _blueprint("  - name: AuditLogMiddleware\n"))
    e.register_middleware("auditLogMiddleware", MyAudit)
    assert [type(m) for m in _declared(e)] == [MyAudit]


def test_two_blueprints_naming_one_middleware_differently_get_one(tmp_path):
    e, _ = _engine("python", tmp_path,
                   _blueprint("  - name: AuditLogMiddleware\n    activity: WriteAuditLog\n", "one"),
                   _blueprint("  - name: ResponseAudit\n    activity: WriteAuditLog\n", "two"))
    assert [type(m) for m in _declared(e)] == [ResponseAuditMiddleware]


def test_a_middleware_set_up_differently_in_two_blueprints_is_two(tmp_path):
    # Middlewares are the app's (D46): each declaration keeps its own settings.
    e, _ = _engine("python", tmp_path,
                   _blueprint("  - name: AuditLogMiddleware\n    activity: WriteAuditLog\n", "one"),
                   _blueprint("  - name: ResponseAudit\n", "two"))
    assert sorted(m.activity_name for m in _declared(e)) == ["RecordResponseAuditLog", "WriteAuditLog"]


def _guarded(name, key, paths):
    return (
        f"workflow_name: {name}\nversion: \"1.0.0\"\nmiddlewares:\n"
        f"  - name: ApiKeyAuthMiddleware\n    valid_keys: [{key}]\n    includes: [\"{paths}\"]\n"
        f"api:\n  - route: /api/{name}\n    method: GET\n    steps:\n"
        "      - id: greet\n        activity: Greet\n"
    )


@pytest.mark.parametrize("engine", ENGINES)
def test_two_blueprints_declaring_one_middleware_each_guard_their_own_paths(engine, tmp_path):
    # Up to 14.1.0 the second entry's paths were merged into the first one's
    # on the Python engine, so `k1` opened the reports too.
    e, _ = _engine(engine, tmp_path, _guarded("orders", "k1", "/api/orders*"),
                   _guarded("reports", "k2", "/api/reports*"))
    with TestClient(e.create_api_app()) as client:
        def get(path, key=None):
            return client.get(path, headers={"X-API-Key": key} if key else {}).status_code
        assert (get("/api/orders"), get("/api/orders", "k1")) == (401, 200)
        assert (get("/api/reports"), get("/api/reports", "k2")) == (401, 200)
        assert get("/api/reports", "k1") == 401


@pytest.mark.parametrize("engine", ENGINES)
def test_a_blueprints_middleware_guards_another_workflows_route(engine, tmp_path):
    shop = _guarded("shop", "k1", "/api/orders*")
    orders = ("workflow_name: orders\nversion: \"1.0.0\"\napi:\n  - route: /api/orders\n    method: GET\n"
              "    steps:\n      - id: greet\n        activity: Greet\n")
    e, _ = _engine(engine, tmp_path, shop, orders)
    with TestClient(e.create_api_app()) as client:
        assert client.get("/api/orders").status_code == 401
        assert client.get("/api/orders", headers={"X-API-Key": "k1"}).status_code == 200


@pytest.mark.parametrize("engine", ENGINES)
def test_a_post_request_entry_keeps_to_its_includes(engine, tmp_path):
    bp = ("workflow_name: shop\nversion: \"1.0.0\"\nmiddlewares:\n"
          "  - type: post-request\n    activity: WriteAuditLog\n    async: false\n    includes: [\"/api/orders*\"]\n"
          "api:\n  - route: /api/orders\n    method: GET\n    steps:\n      - id: greet\n        activity: Greet\n"
          "  - route: /api/catalog\n    method: GET\n    steps:\n      - id: greet\n        activity: Greet\n")
    e, calls = _engine(engine, tmp_path, bp)
    with TestClient(e.create_api_app()) as client:
        assert client.get("/api/orders").status_code == 200
        assert client.get("/api/catalog").status_code == 200
    assert calls == [("WriteAuditLog", "/api/orders")]


@pytest.mark.parametrize("entry,is_async", [
    ("  - name: AuditLogMiddleware\n    activity: WriteAuditLog\n", True),  # the default
    ("  - name: AuditLogMiddleware\n    activity: WriteAuditLog\n    async: false\n", False),
    ("  - name: AuditLogMiddleware\n    activity: WriteAuditLog\n    is_async: false\n", False),
    ("  - name: AuditLogMiddleware\n    config:\n      activity: WriteAuditLog\n      async: false\n", False),
])
def test_an_entrys_activity_and_async_reach_the_audit_middleware(entry, is_async, tmp_path):
    e, _ = _engine("python", tmp_path, _blueprint(entry))
    [audit] = _declared(e)
    assert (audit.activity_name, audit.is_async) == ("WriteAuditLog", is_async)


def test_without_an_activity_the_audit_middleware_keeps_its_default(tmp_path):
    e, _ = _engine("python", tmp_path, _blueprint("  - name: ResponseAuditMiddleware\n"))
    [audit] = _declared(e)
    assert (audit.activity_name, audit.is_async) == ("RecordResponseAuditLog", True)


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("entry", [
    "  - name: AuditLogMiddleware\n    activity: WriteAuditLog\n    async: false\n",
    "  - name: ResponseAuditMiddleware\n    activity: WriteAuditLog\n    async: false\n",
    # A post-request entry with an activity and no built-in name, as on the core.
    "  - type: post-request\n    activity: WriteAuditLog\n    async: false\n",
])
def test_the_audit_runs_the_entrys_activity_after_each_response(engine, entry, tmp_path):
    e, calls = _engine(engine, tmp_path, _blueprint(entry))
    with TestClient(e.create_api_app()) as client:
        assert client.get("/api/v1/names/hello").status_code == 200
    assert calls == [("WriteAuditLog", "/api/v1/names/hello")]


@pytest.mark.parametrize("engine", ENGINES)
def test_an_api_key_alias_with_its_settings_beside_the_name(engine, tmp_path):
    e, _ = _engine(engine, tmp_path, _blueprint("  - name: ApiKey\n    valid_keys: [k-123]\n"))
    with TestClient(e.create_api_app()) as client:
        assert client.get("/api/v1/names/hello").status_code == 401
        assert client.get("/api/v1/names/hello", headers={"X-API-Key": "k-123"}).status_code == 200


@pytest.mark.parametrize("engine", ENGINES)
def test_a_rate_limit_alias_with_its_settings_beside_the_name(engine, tmp_path):
    e, _ = _engine(engine, tmp_path, _blueprint("  - name: rate_limit\n    limit: 1\n    window_seconds: 60\n"))
    with TestClient(e.create_api_app()) as client:
        assert client.get("/api/v1/names/hello").status_code == 200
        assert client.get("/api/v1/names/hello").status_code == 429
