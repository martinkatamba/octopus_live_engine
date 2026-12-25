"""D38 on the core: with `sqlite_path`, a job paused at a wait keeps its wait
in the store, so an engine started later on the same file takes the signal
(the tutorial's issue 32). Skipped without an `octopus_core` that keeps
waits (0.12.0)."""

import asyncio
import importlib.util
import subprocess
import sys

import pytest
from starlette.testclient import TestClient

from octopus_live.domain.models.models import ExecutionStatus
from octopus_live.engine import OctopusLiveEngine

KEY = "d38-key"

REFUNDS = """
workflow_name: refunds
version: "1.0.0"
steps:
  - id: step_request
    activity: RequestRefund
  - id: step_wait
    await_signal: decision
    timeout_seconds: 600
  - id: step_pay
    activity: PayRefund
"""


def _engine(tmp_path, db):
    path = tmp_path / "refunds.yaml"
    path.write_text(REFUNDS)
    e = OctopusLiveEngine(engine="core", sqlite_path=str(db))
    assert e.engine_backend == "core"
    e.load_blueprint_file(str(path))
    calls = []
    e.register_activity("RequestRefund", lambda p: calls.append("RequestRefund") or {"requested": True})
    e.register_activity("PayRefund", lambda p: calls.append("PayRefund") or {"refunded": True})
    return e, calls


def _keeps_waits(db) -> bool:
    # From another process: two copies of SQLite in one process don't see
    # each other's locks (the reference's "Reading the store yourself").
    probe = (
        "import sqlite3, sys; con = sqlite3.connect(sys.argv[1]); "
        "print(con.execute(\"SELECT count(*) FROM sqlite_master WHERE name = 'octopus_waits'\").fetchone()[0])"
    )
    out = subprocess.run([sys.executable, "-c", probe, str(db)], capture_output=True, text=True, check=True)
    return out.stdout.strip() == "1"


@pytest.fixture(autouse=True)
def _needs_core(tmp_path):
    if importlib.util.find_spec("octopus_core") is None:
        pytest.skip("needs octopus_core")
    _engine(tmp_path, tmp_path / "probe.sqlite")
    if not _keeps_waits(tmp_path / "probe.sqlite"):
        pytest.skip("needs octopus_core 0.12.0 or newer (D38)")


def test_a_restart_keeps_the_wait_with_sqlite(tmp_path):
    db = tmp_path / "jobs.sqlite"
    first, first_calls = _engine(tmp_path, db)
    h = {"X-API-Key": KEY}
    r = TestClient(first.create_api_app(api_key=KEY)).post("/api/v1.0.0/refunds/execute", json={}, headers=h)
    assert r.status_code == 202
    job = r.headers["X-Job-ID"]
    assert first_calls == ["RequestRefund"]

    # "After a restart": a new engine on the same file takes the signal.
    second, second_calls = _engine(tmp_path, db)
    client = TestClient(second.create_api_app(api_key=KEY))
    r = client.post(f"/api/v1.0.0/refunds/signal/{job}?signal=decision", json={"approved": True}, headers=h)
    assert r.status_code == 200, r.text
    assert r.json()["status"] == "COMPLETED"
    assert second_calls == ["PayRefund"]
    st = asyncio.run(second.get_execution_state(job))
    assert st.status == ExecutionStatus.COMPLETED
    assert st.data["signal"]["data"]["approved"] is True

    # Taken once: the first engine has nothing left to resume.
    with pytest.raises(ValueError, match="no workflow is awaiting"):
        asyncio.run(first.signal(job, "decision", {}))
    assert first_calls == ["RequestRefund"]
