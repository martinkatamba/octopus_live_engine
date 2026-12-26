"""D42 on the core: an app that shuts down right after a request lets go of
its SQLite job store for good. Closing waits for the work the request left
running in the background (an async step, a post-request activity), so its
writes land first and don't open the file again (the rest of the tutorial's
issue 38). Skipped without an `octopus_core` whose `close_store` waits
(0.15.0)."""

import asyncio
import os
import sqlite3
import time
from contextlib import closing

import pytest
from starlette.testclient import TestClient

from octopus_live.engine import OctopusLiveEngine

octopus_core = pytest.importorskip("octopus_core")
if "wait" not in (getattr(octopus_core.Engine, "close_store", None).__text_signature__ or ""):
    pytest.skip("needs octopus_core 0.15.0", allow_module_level=True)

STEP = """workflow_name: orders
api:
  - route: /orders
    method: POST
    steps:
      - {id: place, activity: place, is_output: true}
      - {id: receipt, activity: SLOW, async: true}
"""

MIDDLEWARE = """workflow_name: orders
middlewares:
  - {name: ResponseAuditMiddleware, type: post-request, activity: SLOW}
api:
  - route: /orders
    method: POST
    steps:
      - {id: place, activity: place, is_output: true}
"""


def _slow(p):
    time.sleep(0.3)
    return {"sent": True}


async def _slow_async(p):
    await asyncio.sleep(0.3)  # on the app's loop: closing mustn't block it
    return {"sent": True}


def _engine(tmp_path, yaml, slow):
    db = tmp_path / "jobs.db"
    e = OctopusLiveEngine(engine="core", sqlite_path=str(db))
    assert e.engine_backend == "core"
    e.register_activity("place", lambda p: {"order": 1})
    e.register_activity("slow", slow)
    bp = tmp_path / "orders.yaml"
    bp.write_text(yaml.replace("SLOW", "slow"))
    e.load_blueprint_file(str(bp))
    return e, db


def _listed(db) -> bool:
    return any(os.path.samefile(f, db) for f in octopus_core.sqlite_files())


@pytest.mark.parametrize(
    "yaml,slow",
    [(STEP, _slow), (STEP, _slow_async), (MIDDLEWARE, _slow)],
    ids=["async-step", "async-step-coroutine", "post-request-activity"],
)
def test_a_shutdown_right_after_a_request_lets_go_for_good(tmp_path, yaml, slow):
    e, db = _engine(tmp_path, yaml, slow)
    with TestClient(e.create_api_app()) as c:
        r = c.post("/orders", json={})
        assert r.status_code == 200, r.text
        job_id = r.headers["X-Job-ID"]
    # The background work is still running when the client shuts the app
    # down: shutdown waits for it, then closes.
    assert not _listed(db)
    time.sleep(0.6)
    assert not _listed(db), "a late write opened the file again"
    with closing(sqlite3.connect(db)) as con:
        assert con.execute("SELECT COUNT(*) FROM execution_states").fetchone()[0] == 1
    if yaml is STEP:
        # The receipt's outcome was written before the store closed.
        state = asyncio.run(e.get_execution_state(job_id))
        receipt = [t.status for t in state.traces if t.step_id == "receipt"]
        assert receipt == ["ASYNC_COMPLETED"]


def _slower(p):
    time.sleep(1.0)
    return {"sent": True}


def test_close_waits_no_longer_than_asked(tmp_path):
    e, db = _engine(tmp_path, STEP, _slower)
    with TestClient(e.create_api_app()) as c:
        assert c.post("/orders", json={}).status_code == 200
        started = time.monotonic()
        assert e.close(wait=0.05) is False  # the receipt is still being sent
        # Well before the receipt's second is up. Not much more than the
        # wait: closing the file itself can take a few hundred ms on a
        # Windows runner (#206: 0.375 s).
        assert time.monotonic() - started < 0.75
        time.sleep(1.2)
        assert _listed(db)  # its write opened the file again
        assert e.close() is True
        assert not _listed(db)
    assert not _listed(db)


def test_close_on_the_python_engine_returns_true(tmp_path):
    e = OctopusLiveEngine(engine="python", sqlite_path=str(tmp_path / "py.db"))
    assert e.close() is True
