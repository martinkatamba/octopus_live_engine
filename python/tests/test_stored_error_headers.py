"""An `exceptions` entry's `headers` are kept with the job (the .NET
tutorial's D26): a job answered from the store, or a repeated job ID replayed
from it, sends them too. The core's SQL stores dropped them, and so did
Python's own."""

import asyncio
import importlib.util

import pytest
from starlette.testclient import TestClient

from octopus_live.adapters.outbound.relational_store import RelationalSqlStateStore, SqliteDialect
from octopus_live.adapters.outbound.sqlite_store import SqliteStateStore
from octopus_live.domain.models.models import ExecutionState, ExecutionStatus
from octopus_live.engine import OctopusLiveEngine

needs_core = pytest.mark.skipif(importlib.util.find_spec("octopus_core") is None, reason="needs octopus_core")

BLUEPRINT = """
workflow_name: shop
version: "1.0.0"
api:
  - route: /api/v1/catalog/{sku}
    method: GET
    steps:
      - id: find
        activity: FindProduct
        exceptions:
          - {exception: UnknownProductError, code: 404, headers: {X-Shop-Hint: see-the-catalog}}
"""


class UnknownProductError(Exception):
    pass


def _find(payload):
    raise UnknownProductError(f"No product {payload.get('sku')}")


def _job(job_id, headers):
    return ExecutionState(
        job_id=job_id,
        workflow_name="shop",
        status=ExecutionStatus.FAILED,
        error_code=404,
        error_headers=headers,
    )


@pytest.mark.parametrize("open_store", [
    lambda path: SqliteStateStore(path),
    lambda path: RelationalSqlStateStore(db_type="sqlite", db_path=path, dialect=SqliteDialect()),
], ids=["sqlite_store", "relational_store"])
def test_a_stores_job_keeps_its_entrys_headers(tmp_path, open_store):
    path = str(tmp_path / "jobs.sqlite")
    asyncio.run(open_store(path).save_state(_job("job-404", {"X-Shop-Hint": "see-the-catalog"})))
    asyncio.run(open_store(path).save_state(_job("job-500", {})))
    # Another store on the file: what it reads is the database's.
    again = open_store(path)
    assert asyncio.run(again.get_state("job-404")).error_headers == {"X-Shop-Hint": "see-the-catalog"}
    assert asyncio.run(again.get_state("job-500")).error_headers == {}


def _client(tmp_path, mode):
    path = str(tmp_path / "jobs.sqlite")
    kwargs = {"sqlite_path": path} if mode == "core" else {"state_store": SqliteStateStore(path)}
    engine = OctopusLiveEngine(engine=mode, **kwargs)
    engine.register_activity("FindProduct", _find)
    bp = tmp_path / "shop.yaml"
    bp.write_text(BLUEPRINT)
    engine.load_blueprint_file(str(bp))
    return TestClient(engine.create_api_app())


@pytest.mark.parametrize("mode", ["python", pytest.param("core", marks=needs_core)])
def test_with_the_jobs_in_sqlite_an_entry_sends_its_headers(tmp_path, mode):
    client = _client(tmp_path, mode)
    first = client.get("/api/v1/catalog/NOPE-01", headers={"X-Job-ID": "job-nope"})
    assert first.status_code == 404, first.text
    assert first.headers.get("X-Shop-Hint") == "see-the-catalog"
    # The same request again is answered from the stored job (D32), headers too.
    again = client.get("/api/v1/catalog/NOPE-01", headers={"X-Job-ID": "job-nope"})
    assert again.status_code == 404, again.text
    assert again.headers.get("X-Shop-Hint") == "see-the-catalog"
