"""The OCTOPUS engine core for Python (phase 2 spike).

`Engine` is the Rust core, loaded from `_native`. Runs release the GIL; each
activity call takes it again, possibly on another thread, so activities must
be thread-safe. `fastapi.create_app` mounts an engine's declared routes on a
FastAPI app.

Treat a returned state as read-only: data the engine shares (a trace's input
and the job's data, for example) is the same dict in each place.

Importing it refuses `sqlite3.connect` on a SQLite file the core has open
(decision D40): see `JobStoreInUse`.
"""

import os
import sys
from typing import Any, Optional
from urllib.parse import unquote

from ._native import (
    CONTRACT_VERSION,
    CORE_VERSION,
    STORES,
    Engine,
    OctopusError,
    activity_time_left,
    sqlite_files,
    visualizer_html,
)

__all__ = [
    "CONTRACT_VERSION",
    "CORE_VERSION",
    "STORES",
    "Engine",
    "JobStoreInUse",
    "OctopusError",
    "activity_time_left",
    "from_yaml",
    "sqlite_files",
    "visualizer_html",
]

# The `_native` contract this package was written against.
EXPECTED_CONTRACT_VERSION = 1
if CONTRACT_VERSION != EXPECTED_CONTRACT_VERSION:
    raise ImportError(
        f"octopus_core._native has contract version {CONTRACT_VERSION}, "
        f"this package needs {EXPECTED_CONTRACT_VERSION}"
    )


class JobStoreInUse(RuntimeError):
    """`sqlite3.connect` named a SQLite file the core has open in this
    process (decision D40, the tutorial's 30).

    The core writes its job store with the SQLite compiled into it. Python's
    `sqlite3` is a second copy of SQLite, which doesn't see the core's locks:
    opening the same file with it can crash the process (a bus error, when
    it resets the shared memory the core is using) or corrupt the file.
    Read jobs through the engine instead, or from another process.
    """


def _same_file_key(path: str) -> str:
    """A path as both sides compare it: resolved, without Windows' long-path prefix."""
    p = os.path.realpath(path)
    if p.startswith("\\\\?\\") and not p.startswith("\\\\?\\UNC"):
        p = p[4:]
    return os.path.normcase(p)


def _named_file(database: Any) -> Optional[str]:
    """The file a `sqlite3.connect` names: a path, or a `file:` URI's path.
    None for an in-memory or temporary database."""
    try:
        name = os.fsdecode(database)
    except TypeError:
        return None
    if name.startswith("file:"):
        # A URI (`uri=True`): `file:path?mode=ro`, `file:///abs/path`.
        rest = name[5:].split("?", 1)[0].split("#", 1)[0]
        if rest.startswith("//"):
            rest = rest[2:]
            rest = rest[rest.find("/"):] if "/" in rest else ""
            if os.name == "nt" and len(rest) > 2 and rest[2] == ":":
                rest = rest[1:]  # file:///C:/x
        name = unquote(rest)
    if name in ("", ":memory:"):
        return None
    return name


def _refuse_the_cores_files(event: str, args: tuple) -> None:
    if event != "sqlite3.connect" or not args:
        return
    name = _named_file(args[0])
    if name is None:
        return
    open_files = sqlite_files()
    if not open_files:
        return
    key = _same_file_key(name)
    if any(_same_file_key(f) == key for f in open_files):
        raise JobStoreInUse(
            f"{name} is a job store the engine's core has open in this process. "
            "Python's sqlite3 would open it with a second copy of SQLite, which "
            "doesn't see the core's locks and can crash the process (bus error) "
            "or corrupt the file. Read jobs through the engine "
            "(get_execution_state, list_execution_states, list_jobs), or run "
            "the SQL from another process."
        )


# Audit hooks can't be removed: add this one once, even if the module is
# reloaded.
if not getattr(sys, "_octopus_core_sqlite_guard", False):
    sys.addaudithook(_refuse_the_cores_files)
    sys._octopus_core_sqlite_guard = True  # type: ignore[attr-defined]


def register_instance(engine: Engine, instance: Any) -> None:
    """Registers each public callable of `instance` as an activity, by name
    (as `octopus_live` does)."""
    for name in dir(instance):
        if name.startswith("_"):
            continue
        attr = getattr(instance, name)
        if callable(attr):
            engine.register_activity(name, attr)


def from_yaml(
    path: str,
    activity_instance: Optional[Any] = None,
    api_key: str = "",
    options: Optional[dict] = None,
) -> Engine:
    """An engine with one blueprint file and, optionally, an object's
    methods as activities."""
    engine = Engine(api_key, options)
    if activity_instance is not None:
        register_instance(engine, activity_instance)
    engine.load_blueprint_file(path)
    return engine
