"""D41 on the core: an app's shutdown lets go of its SQLite job store, so
`sqlite3` can open the file in the same process afterwards and
`octopus_core.sqlite_files()` no longer lists it (the tutorial's issue 38).
The app still works if it's started again. Skipped without an `octopus_core`
that can close its store (0.14.0)."""

import asyncio
import os
import sqlite3

import pytest
from starlette.testclient import TestClient

from octopus_live.domain.models.models import ExecutionStatus, WorkflowBlueprint, WorkflowStep
from octopus_live.engine import OctopusLiveEngine

octopus_core = pytest.importorskip("octopus_core")
if not hasattr(octopus_core.Engine, "close_store"):
    pytest.skip("needs octopus_core 0.14.0", allow_module_level=True)


def _engine(db):
    e = OctopusLiveEngine(engine="core", sqlite_path=str(db))
    assert e.engine_backend == "core"
    e.register_activity("ok", lambda p: {"a": 1})
    e.register_blueprint(WorkflowBlueprint(workflow_name="x", steps=[WorkflowStep(id="s1", activity="ok")]))
    return e


def _listed(db) -> bool:
    return any(os.path.samefile(f, db) for f in octopus_core.sqlite_files())


def _jobs(c):
    return {j["job_id"] for j in c.get("/api/jobs").json()}


def test_an_apps_shutdown_lets_go_of_the_store(tmp_path):
    db = tmp_path / "jobs.db"
    e = _engine(db)
    app = e.create_api_app()
    with TestClient(app) as c:
        job_id = asyncio.run(e.execute_sync("x", {})).job_id
        assert job_id in _jobs(c)
        with pytest.raises(octopus_core.JobStoreInUse):
            sqlite3.connect(db)
    # Shut down, though the app and engine are still referenced (FastAPI's
    # caches hold its routes): the file is let go of.
    assert not _listed(db)
    with sqlite3.connect(db) as con:
        assert con.execute("SELECT COUNT(*) FROM execution_states").fetchone()[0] == 1

    # Started again, the app opens the file again and has the job.
    with TestClient(app) as c:
        assert job_id in _jobs(c)
        assert _listed(db)
    assert not _listed(db)


def test_close_lets_go_and_the_engine_still_works(tmp_path):
    db = tmp_path / "jobs.db"
    e = _engine(db)
    first = asyncio.run(e.execute_sync("x", {}))
    assert _listed(db)
    e.close()
    e.close()  # twice is fine
    assert not _listed(db)
    second = asyncio.run(e.execute_sync("x", {}))
    assert second.status == ExecutionStatus.COMPLETED
    got = asyncio.run(e.get_execution_state(first.job_id))
    assert got is not None and got.status == ExecutionStatus.COMPLETED


def test_close_on_the_python_engine_does_nothing(tmp_path):
    e = OctopusLiveEngine(engine="python", sqlite_path=str(tmp_path / "py.db"))
    e.close()
