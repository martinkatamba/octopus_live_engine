"""The tutorial's 20: a store set in code wins over the blueprint's
`persistence:` block, as the reference says. On the core, a blueprint that
named a SQLite file replaced the store the constructor set, so every job went
to the blueprint's file and the code's stayed empty."""

import asyncio
import importlib.util

import pytest

from octopus_live.engine import OctopusLiveEngine

needs_core = pytest.mark.skipif(importlib.util.find_spec("octopus_core") is None,
                                reason="octopus_core is not installed")


@pytest.mark.parametrize("engine", [pytest.param("core", marks=needs_core), "python"])
@pytest.mark.parametrize("how", ["sqlite_path", "persistence"])
def test_a_store_set_in_code_wins_over_the_blueprints(engine, how, tmp_path):
    blueprint_file = tmp_path / "from_blueprint.sqlite"
    code_file = tmp_path / "from_code.sqlite"
    (tmp_path / "bp.yaml").write_text(f"""
workflow_name: kept
version: "1.0.0"
persistence:
  store: sqlite
  sqlite_path: '{blueprint_file.as_posix()}'  # forward slashes, single-quoted: no YAML escapes on Windows
steps:
  - id: a
    activity: A
""")
    if how == "sqlite_path":
        e = OctopusLiveEngine(engine=engine, sqlite_path=str(code_file))
    else:
        e = OctopusLiveEngine(engine=engine, persistence={"store": "sqlite", "path": str(code_file),
                                                          "sqlite_path": str(code_file)})
    e.register_activity("A", lambda p: {"a": True})
    e.load_blueprint_file(str(tmp_path / "bp.yaml"))
    state = asyncio.run(e.execute_sync("kept", {}))

    assert not blueprint_file.exists(), "the blueprint's store was opened"
    # A second engine on the code's file finds the job. (Not sqlite3 here:
    # with the core, two SQLite libraries in one process don't share locks,
    # the tutorial's 30.)
    reader = OctopusLiveEngine(engine=engine, sqlite_path=str(code_file))
    found = asyncio.run(reader.get_execution_state(state.job_id))
    assert found is not None and found.job_id == state.job_id
