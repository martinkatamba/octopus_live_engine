"""The tutorial's 26, 28, 29 and 31, on both engines:

- 26: the engine's own auth check's refusals (no credential, or two) are
  stored and listed like any middleware's;

- 28: a `post-request` hook listed before `ResponseAuditMiddleware` no longer
  swallows it (entries were matched by class, and a hook is built as one);
- 29: the visualizer's rate-limit label says the blueprint's limit, not a
  fixed "60 req/min";
- 31: the OpenAPI document lists the bearer scheme and the API key scheme
  when both middlewares are there, as alternatives under `auth: any`."""

import base64
import hashlib
import hmac
import importlib.util
import json

import pytest
from starlette.testclient import TestClient

from octopus_live.engine import OctopusLiveEngine

ENGINES = ["python", pytest.param("core", marks=pytest.mark.skipif(
    importlib.util.find_spec("octopus_core") is None, reason="octopus_core is not installed"))]


def _engine(engine, tmp_path, blueprint, **kwargs):
    e = OctopusLiveEngine(engine=engine, **kwargs)
    calls = []
    e.register_activity("Greet", lambda data: {"msg": "hi"})
    e.register_activity("NotifySlack", lambda data: calls.append("NotifySlack") or {})
    e.register_activity("WriteAuditLog", lambda data: calls.append("WriteAuditLog") or {})
    (tmp_path / "bp.yaml").write_text(blueprint)
    e.load_blueprint_file(str(tmp_path / "bp.yaml"))
    return e, calls


def _blueprint(middlewares: str, top: str = "") -> str:
    return (
        f"workflow_name: hosts\nversion: \"1.0.0\"\n{top}middlewares:\n{middlewares}"
        "api:\n  - route: /api/v1/hosts/hello\n    method: GET\n    steps:\n"
        "      - id: greet\n        activity: Greet\n"
    )


@pytest.mark.parametrize("engine", ENGINES)
def test_a_hook_listed_before_the_audit_does_not_swallow_it(engine, tmp_path):
    e, calls = _engine(engine, tmp_path, _blueprint(
        "  - name: notify_slack\n    type: post-request\n    activity: NotifySlack\n    async: false\n"
        "  - name: ResponseAuditMiddleware\n    activity: WriteAuditLog\n    async: false\n"))
    with TestClient(e.create_api_app()) as client:
        assert client.get("/api/v1/hosts/hello").status_code == 200
    assert sorted(calls) == ["NotifySlack", "WriteAuditLog"]


@pytest.mark.parametrize("engine", ENGINES)
def test_the_rate_limit_label_says_the_blueprints_limit(engine, tmp_path):
    e, _ = _engine(engine, tmp_path, _blueprint(
        "  - name: RateLimitMiddleware\n    limit: 5\n    window_seconds: 30\n"
        "    exceptions:\n      - exception: RateLimitExceeded\n        code: 429\n"
        "        activity: NotifySlack\n"))
    diagram = json.dumps(e.compile_x6_diagram("hosts", route="/api/v1/hosts/hello", method="GET"),
                         ensure_ascii=False)
    assert "Quota: 5 req/30s" in diagram
    assert "60 req/min" not in diagram


@pytest.mark.parametrize("engine", ENGINES)
def test_the_api_docs_list_both_credentials_under_auth_any(engine, tmp_path):
    e, _ = _engine(engine, tmp_path, _blueprint(
        "  - name: BearerAuthAndClaimsMiddleware\n    jwt_secret: s3cret-s3cret-s3cret-s3cret-s3cret\n"
        "  - name: ApiKeyAuthMiddleware\n    api_keys: {partner: k-123}\n",
        top="auth: any\n"))
    doc = e.create_api_app().openapi()
    assert set(doc["components"]["securitySchemes"]) == {"HTTPBearer", "ApiKeyAuth"}
    op = doc["paths"]["/api/v1/hosts/hello"]["get"]
    assert op["security"] == [{"HTTPBearer": []}, {"ApiKeyAuth": []}]


def _token(secret, claims):
    def b64(b):
        return base64.urlsafe_b64encode(b).rstrip(b"=").decode()
    head = b64(json.dumps({"alg": "HS256", "typ": "JWT"}).encode())
    body = b64(json.dumps(claims).encode())
    sig = b64(hmac.new(secret.encode(), f"{head}.{body}".encode(), hashlib.sha256).digest())
    return f"Bearer {head}.{body}.{sig}"


@pytest.mark.parametrize("engine", ENGINES)
def test_the_auth_checks_refusals_are_listed(engine, tmp_path):
    secret = "s3cret-s3cret-s3cret-s3cret-s3cret"
    e, _ = _engine(engine, tmp_path, _blueprint(
        f"  - name: BearerAuthAndClaimsMiddleware\n    jwt_secret: {secret}\n"
        "  - name: ApiKeyAuthMiddleware\n    api_keys: {partner: k-123}\n",
        top="auth: any\n"))
    with TestClient(e.create_api_app()) as client:
        none = client.get("/api/v1/hosts/hello")
        assert none.status_code == 401, none.text
        both = client.get("/api/v1/hosts/hello", headers={
            "Authorization": _token(secret, {"sub": "u-1"}), "X-API-Key": "k-123"})
        assert both.status_code == 400, both.text
        # /api/jobs is behind the same auth, so the jobs are read in code.
        for res, error in ((none, "UserNotAuthenticated"), (both, "BadRequestException")):
            job = client.portal.call(e.get_execution_state, res.headers["X-Job-ID"])
            assert job is not None, error
            assert job.status.value == "FAILED"
            assert job.error_type == error
        listed = {j.job_id for j in client.portal.call(e.list_execution_states)}
        assert {none.headers["X-Job-ID"], both.headers["X-Job-ID"]} <= listed


def test_refusals_in_the_same_millisecond_are_two_jobs(tmp_path, monkeypatch):
    """Python's engine named a refused request's job by the millisecond, so
    two refusals in the same one (Windows' clock moves in ~15 ms steps)
    shared a job, and the second wasn't recorded."""
    import time as real_time

    from octopus_live.domain.services import middleware

    class Frozen:
        def __getattr__(self, name):
            return getattr(real_time, name)

        def time(self):
            return 1_800_000_000.0

    monkeypatch.setattr(middleware, "time", Frozen())
    e, _ = _engine("python", tmp_path, _blueprint(
        "  - name: ApiKeyAuthMiddleware\n    api_keys: {partner: k-123}\n"))
    with TestClient(e.create_api_app()) as client:
        first = client.get("/api/v1/hosts/hello")
        second = client.get("/api/v1/hosts/hello", headers={"X-API-Key": "wrong"})
        assert first.status_code == second.status_code == 401, (first.text, second.text)
        ids = [r.headers["X-Job-ID"] for r in (first, second)]
        assert ids[0] != ids[1]
        assert all(i.startswith("job-mw-") for i in ids)  # the visualizer reads the prefix
        for job_id in ids:
            assert client.portal.call(e.get_execution_state, job_id) is not None
