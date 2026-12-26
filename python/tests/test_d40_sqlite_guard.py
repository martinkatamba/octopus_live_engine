"""D40 on the core: `sqlite3.connect` on the job store the core has open in
this process is refused with `JobStoreInUse`, not left to crash the process
(the tutorial's issue 30). Another process, another file, and the Python
engine's own store are unaffected. Skipped without an `octopus_core` that
lists its files (0.13.0)."""

import asyncio
import os
import sqlite3
import subprocess
import sys

import pytest

from octopus_live.domain.models.models import ExecutionStatus
from octopus_live.engine import OctopusLiveEngine

octopus_core = pytest.importorskip("octopus_core")
if not hasattr(octopus_core, "sqlite_files"):
    pytest.skip("needs octopus_core 0.13.0", allow_module_level=True)

BLUEPRINT = """
workflow_name: shop
version: "1.0.0"
steps:
  - id: step_one
    activity: One
"""


def _engine(tmp_path, db, engine="core"):
    path = tmp_path / "shop.yaml"
    path.write_text(BLUEPRINT)
    e = OctopusLiveEngine(engine=engine, sqlite_path=str(db))
    assert e.engine_backend == engine
    e.load_blueprint_file(str(path))
    e.register_activity("One", lambda p: {"card": "********"})
    st = asyncio.run(e.execute_sync("shop", {}))
    assert st.status == ExecutionStatus.COMPLETED
    return e


def test_the_cores_store_is_refused_in_process(tmp_path):
    db = tmp_path / "jobs.db"
    e = _engine(tmp_path, db)
    assert any(os.path.samefile(f, db) for f in octopus_core.sqlite_files())

    with pytest.raises(octopus_core.JobStoreInUse, match="another process"):
        sqlite3.connect(db)
    # The same file by another name: relative with `..`, or a URI.
    roundabout = os.path.join(str(tmp_path), "..", tmp_path.name, "jobs.db")
    with pytest.raises(octopus_core.JobStoreInUse):
        sqlite3.connect(roundabout)
    with pytest.raises(octopus_core.JobStoreInUse):
        sqlite3.connect(f"{db.as_uri()}?mode=ro", uri=True)
    # A link to it.
    link = tmp_path / "link.db"
    try:
        link.symlink_to(db)
    except (OSError, NotImplementedError):
        pass  # Windows without the privilege
    else:
        with pytest.raises(octopus_core.JobStoreInUse):
            sqlite3.connect(link)

    # What to do instead: the engine, or another process.
    jobs = asyncio.run(e.list_execution_states("shop"))
    assert len(jobs) == 1 and jobs[0].traces[0].step_id == "step_one"
    count = "import sqlite3, sys; print(sqlite3.connect(sys.argv[1]).execute('SELECT COUNT(*) FROM execution_states').fetchone()[0])"
    out = subprocess.run([sys.executable, "-c", count, str(db)], capture_output=True, text=True, check=True)
    assert out.stdout.strip() == "1"


def test_other_databases_still_open(tmp_path):
    _engine(tmp_path, tmp_path / "jobs.db")
    with sqlite3.connect(tmp_path / "mine.db") as own:
        own.execute("CREATE TABLE t (x)")
    sqlite3.connect(":memory:").close()
    sqlite3.connect("").close()  # a temporary database


def test_the_python_engines_store_is_not_the_cores(tmp_path):
    db = tmp_path / "py.db"
    _engine(tmp_path, db, engine="python")  # writes with Python's own sqlite3
    with sqlite3.connect(db) as con:
        assert con.execute("SELECT COUNT(*) FROM execution_states").fetchone()[0] == 1
