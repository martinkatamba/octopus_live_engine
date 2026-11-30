# Done

What is finished, newest first. The plan is in [plan.md](plan.md); open work is
in [to-be-done.md](to-be-done.md).

## 2026-11-30: the Go, .NET and Java stores add missing columns

A database created before `client_host`, `duration_ms`, `error_code` and
`error_type` failed every save in the Go, .NET and Java relational stores
(the core's and Python's have added them since 2026-11-26). Each store now
does what the core does when it opens a database: for each added column it
runs `SELECT <column> FROM <table> WHERE 1 = 0`, and when that fails, an
`ALTER TABLE` in the dialect's SQL. The dialect interfaces are unchanged,
so a dialect someone wrote still compiles. Each column gets its own 30 s
limit: in Go the whole setup shared one 5 s deadline, and under load MySQL's
`ALTER`s ran past it.

Each SDK has a new test that runs when `OCTOPUS_TEST_POSTGRES_DSN`,
`OCTOPUS_TEST_MYSQL_DSN` or `OCTOPUS_TEST_SQLSERVER_DSN` is set: it creates
a database, builds the old tables, saves a job with the added fields
through the store, reads it back and lists it through a second store, and
drops the database. They pass in all three SDKs against Postgres 17,
MySQL 8.4 and SQL Server 2022, and fail on all nine without the change.

The tests found that SQL Server didn't work in these stores at all:

- **Go and .NET sent `?` placeholders**, which `go-mssqldb`'s `sqlserver`
  driver and Microsoft's SqlClient don't accept, so every save and read
  failed ("Incorrect syntax near '?'"). Their SQL Server dialects now use
  `@p1`, `@p2`, ...; .NET names the parameters only on a SqlClient command.
- **.NET and Java split the table setup at its semicolons**, which breaks
  SQL Server's `IF NOT EXISTS ... BEGIN ... END` block, so its tables were
  never created. It now runs as one batch.
- **Listing bound the workflow name to `TOP (?)`**, which comes first in
  SQL Server's query but second in the store's arguments. Go and .NET now
  name `@p2` for the limit; Java ends the query with
  `OFFSET 0 ROWS FETCH NEXT ? ROWS ONLY`.

Two SQL Server gaps stay open, in to-be-done: Go refuses SQL Server's
default self-signed certificate (Go 1.23 rejects its negative serial
number; the tests ran with `GODEBUG=x509negativeserial=1`), and Java's
`createDataSource` can't read ADO strings.

Other suites: Go's tests pass, .NET 51/51 (the new test included), Java
15/15.

## 2026-11-30: SQL Server calls time out

The SQL Server store's tiberius calls were awaited without a limit, so a
long lock wait or a hung server could block a save for as long as it lasted.
Only the connect had a timeout. The store now works as the Postgres store
does, with SQL Server's own tools:

- **The client gives up after 35 s.** Each round trip (`BEGIN`, each
  statement, `COMMIT`, each query) is awaited with a timeout. When it
  fires, the call fails with "the SQL Server didn't answer within 35s" and
  the pool drops the connection, which closes its socket; the next call
  opens a new one. A timed-out transaction isn't sent `ROLLBACK`: closing
  the connection rolls it back on the server.
- **Lock waits fail after 30 s on the server.** SQL Server has no session
  limit on a statement's run time, but each new connection runs
  `SET LOCK_TIMEOUT 30000` (`QUERY_TIMEOUT`), so a statement that waits
  that long for a lock fails with error 1222 and the connection stays
  usable. A lock wait is the usual reason a save stalls.

A statement that is still running when the client gives up may run until
the server notices the closed socket. Tested:

- `a_round_trip_past_the_limit_is_given_up_on` (a core test that runs when
  `OCTOPUS_TEST_SQLSERVER_DSN` is set), against SQL Server 2022 with a 1 s
  limit: a connection reports `@@LOCK_TIMEOUT` 30000, a 3 s `WAITFOR` fails
  within the limit, the next call reconnects, and a transaction that times
  out leaves nothing behind; the round-trip test passes too;
- by hand, SQL Server frozen with `docker pause` in the middle of a call: it
  failed after 35.0 s, and the next call, after `docker unpause`,
  reconnected.

## 2026-11-30: Python's after-the-run Temporal replication stays dropped

The to-be-done item asked whether the core needs an equivalent of the
Python engine's `temporal_replicator.py`. D13 decided it on 2026-10-29
(confirmed 2026-10-31): it doesn't. With `mode: hybrid` the core sends async
steps to Temporal while the job runs, and the `persistence:` store keeps the
job. The Python SDK on the core never creates the replicator; only
`engine="python"` still uses it, until that engine is deleted (phase 7).

The replicator would also be wrong to copy: it starts a Temporal workflow
for a finished job that runs its async activities again, so their side
effects happen twice. One difference stays, for the Python engine only: a
blueprint middleware's audit activity went to Temporal there; on the core
it runs in-process.

## 2026-11-30: a repeated `job_id` answers the first run's data

Sending a completed job's `job_id` again replays the first run (D6): the
steps don't run again. But the replay cache kept only the job's output and
replaced its data with `{"job_id": ...}`, and `/execute` answers with the
data, so a client retrying a request got 200 and an empty result. Declared
routes, which answer the output, were fine, and the stored job was never
touched. The core, Go and the Python engine all did this (Rust and .NET run
on the core); it dates from the Rust engine.

The replay copy now keeps the data and drops only the traces, in the core
(`replay_copy`), Go (`replayCopy`) and the Python engine. The answer is
masked as before (D5): the cache holds the real values, and the engine
masks what it returns.

- **Conformance:** case 021 checked only the status and that the activity
  ran once. Both runs must now return the first run's `receipt`. It failed
  on the core, Go and Python before the fix; all five runners pass 38/38
  after it.
- **Core test:** `a_repeated_job_id_answers_the_first_runs_data_masked`
  (the second answer equals the first, the masked field stays masked, the
  activity runs once).
- **By hand:** the Python SDK on a binding built from this core, the same
  `X-Job-ID` twice on `/execute`: both answers are identical.
- Core 60 and C ABI 16 tests, clippy, Go's tests, and the Python SDK's 97
  (3 skipped) on both engines pass.

## 2026-11-30: the docs' SDK table, for the core

The SDK-differences table in `octopus_workflow_docs` predated the core: its
.NET column described .NET's own engine (dropped in 2.0.0), its Python
column the Python engine, and it had no Rust column. It now has Python,
.NET, Rust, Go and Java, and says that the first three run on the core, so
they differ only in their HTTP layers. Each cell for the three was checked
against the code, the conformance decisions, or a run on the Python SDK:

- the same for all three, as the core decides: retries and timeouts, a
  false condition, loops, condition traces, masking (D5), and `exceptions`
  matching base types (D14; Rust activities write `[Type,Base:0] message`);
- the HTTP layers differ: signals (Rust only), `input_model` (Python's
  Pydantic only), client job IDs (Rust only with `allow_client_job_ids`),
  a failed `/execute` (Python 200, .NET and Rust the mapped code),
  `allowed_initiator_roles` (Python checks `X-User-Roles` on `/execute`;
  .NET and Rust refuse it at load, as the core does), Temporal (Python
  through `mode: hybrid`), and DuckDB (Python only, on its own engine).

The page's other SDK lines changed with it: the SDK list, the diagram,
`retry_policy` and `await_signal` in the step table, job IDs (Python's and
.NET's routes make `job_<ms>_<hex>`), live events, the conformance
sentence, and Python's `mode: hybrid`, which on the core sends async steps
to Temporal instead of replicating runs. The run on the Python SDK found
that a repeated `job_id` makes `/execute` answer only the `job_id`; it is
in to-be-done.

## 2026-11-30: Postgres calls time out

The Postgres store had a connect timeout but nothing after it: the sync
`postgres` crate has no query timeout, and its TCP keepalives start after
two hours idle, so a slow statement, a lock wait, a dead network or a hung
server could block a save for as long as it lasted. MySQL already had 30 s
read and write timeouts.

The store now runs on `tokio-postgres`, the async driver the sync crate
wraps, on its own two-thread runtime, as the SQL Server store does:

- **The client gives up after 35 s.** Each round trip (prepare, query,
  `BEGIN`/`COMMIT`) is awaited with a timeout. When it fires, the save fails
  with "the Postgres server didn't answer within 35s", and the connection's
  driver is stopped, which closes its socket; the pool opens a new
  connection for the next call. This holds whatever the DSN says, and
  covers a server process that hangs while its host still answers TCP.
- **The server cancels after 30 s.** Each new connection runs
  `SET statement_timeout = 30000` (`QUERY_TIMEOUT`), so a statement that
  runs, or waits for a lock, longer than that fails with SQLSTATE 57014 and
  the connection stays usable. It is a `SET`, not the startup `options`,
  which PgBouncer refuses by default. A DSN whose `options` set
  `statement_timeout` keeps its value.
- **TCP notices a dead peer sooner.** Unless the DSN sets them, keepalive
  probes start after 15 s idle, 5 s apart, 3 of them, and on Linux
  `tcp_user_timeout` is 30 s.

A connection that failed for any other reason still sends `ROLLBACK` and
ends its session normally; only a timed-out one is cut off. Tested:

- a unit test with a fake server that logs in and then never answers: the
  call fails at the limit (300 ms in the test), the socket is closed, and
  the next call reconnects;
- `postgres_statement_timeout` against Postgres 17: a connection reports
  `30s`, a DSN's own 500 ms is kept, and a longer statement is cancelled
  with 57014 without losing the connection; the round-trip test passes too;
- by hand, Postgres 17 frozen with `docker pause` in the middle of a call:
  it failed after 35.0 s, and the next call, after `docker unpause`,
  reconnected.

## 2026-11-30: CI runs the core's own tests

The core's 58 unit tests ran only on a developer's machine: CI reached the
core through the C ABI's tests, the SDKs' and the conformance suite. The
`ffi` workflow's `check` job now runs `cargo test -p octopus-live-core -p
octopus-live-ffi`, so the core's tests run on Linux, macOS and Windows with
default features, before the C ABI's 16. Tests behind features that are not
defaults (`duckdb`, `temporal`) don't run in this step.

## 2026-11-29: the visualizer shows how a job failed; both rollbacks use the dispatcher

Three gaps found while making the promo videos.

- **The end of a failed job.** A failed, rolled back or cancelled job used
  to show only the dimmed success end ("✅ 200 OK"). It now also gets a red
  end with the job's error code and message ("🛑 402 · The card was
  declined"), linked from the step that failed (or that asked for the
  rollback), with the exception type on the edge. The success end stays,
  dimmed, as the path not taken. When an exception handler's failed end
  already shows how the job ended, no second one is added.
- **The step inspector.** A step that failed shows its error message, and
  a step that failed, ran more than once or has a retry policy shows its
  attempts ("3 of 3", the maximum from `retry_policy.max_attempts`). The step node carries `attempts` and
  `max_attempts`; `error` was there but not shown.
- **Async compensation.** With `compensation_mode: async`, a failed step
  sent its compensations to the async dispatcher (Temporal in hybrid mode),
  but a rollback a step asks for (`rollback`, `compensate`,
  `trigger_compensation`) ran them on a local worker. Both now go through
  `dispatch_compensations`: each compensation is dispatched newest first,
  and with no dispatcher one worker runs them newest first, as the sync
  mode does. Before, the failure path's fallback started one thread per
  compensation, in no order.

Two engine tests cover them: the dispatcher gets `Refund` then `Release`
for both kinds of rollback, and a declined payment's graph has the 402 end
and the step's error and attempts. The core's tests pass (58 and 16), and
so do the 38 conformance cases on the core.

## 2026-11-29: the Python SDK is `octopus-live-wire`

The SDK is published as `octopus-live-wire` from 1.3.0, next to the NuGet
package `OctopusLiveWire`. PyPI can't rename a project, so
`octopus-live-engine` (1.0.0 to 1.2.0) stays, and its 1.3.0
(`python/redirect`) holds no code: it requires `octopus-live-wire>=1.3.0`,
with the `core` and `dev` extras passed on, so `pip install
octopus-live-engine` keeps working and its page says where the SDK went.
The import is still `octopus_live`, and `octopus-core` keeps its name.

`python-wheels` builds both. A new check fails the run when the old name's
requirement doesn't accept the SDK version built. Publishing uploads
`octopus-live-wire` from the new `pypi-wire` environment (main only, with a
reviewer), then the old name from `pypi-sdk`, where a version already on
PyPI only warns. A clean virtualenv that installs
`octopus-live-engine[core]` from this build gets `octopus-live-wire` 1.3.0
and `octopus-core`, and `OctopusLiveEngine()` starts. The SDK's tests pass
(97, 3 skipped).

## 2026-11-29: clippy pinned in CI

The `ffi` workflow's clippy step ran the runner's Rust, so a new release
could fail CI with lints it adds, as 1.100 did on the day the step was
added. It now installs Rust 1.100.0 with clippy and runs that
(`CLIPPY_RUST` in the step); moving to a newer clippy is a change to that
value, with its fixes, in one PR. The rest of CI still builds with the
runner's Rust.

## 2026-11-29: the core's clippy lints, decided

`octopus-core` had 15 clippy warnings from the older code. Fixed:

- `field_reassign_with_default` (4): the blueprint, step and middleware
  parsers and the async dispatcher set their fields in the initializer.
- `type_complexity` (2): `EventSubscription` names `(Receiver<LiveEvent>,
  Box<dyn FnOnce() + Send>)` in `IStateStore::subscribe_events` and
  `IWorkflowEngine::stream_events`. It is an alias, so the bindings' own
  stores need no change.

Allowed where they are, with the reason, because a fix would change the
public API of the published crate:

- `result_large_err` (7), for the crate: a failed run returns its job with
  the error, `(Option<ExecutionState>, String)`, so the host can store and
  answer it. Boxing it would change every binding, to save a copy once per
  run.
- `module_inception` (1): `domain::models::models` is a public path.
- `should_implement_trait` (1): `ExecutionStatus::from_str` is lenient (any
  case; unknown is `Idle`), which `FromStr` isn't meant to be.

The `ffi` workflow's `check` now runs clippy on the core and the C ABI with
`-D warnings` (Linux, default features), so a new lint fails CI. A newer
clippy can add lints, so a toolchain update may need a fix too: the first
run, on Rust 1.100, found two that 1.92 lacks, now fixed. The SHA-256 loop
takes `as_chunks::<64>()` (Rust 1.88+) instead of `chunks_exact(64)`, and the
visualizer's first node is the value of its `if`, not assigned late. The core's
56 tests, the C ABI's 16 and the Rust SDK's pass; the Python binding
compiles.

## 2026-11-29: the SQL Server store, against a live server

`sqlserver_store_round_trip` (`../rust/tests/state_store_integration_test.rs`,
which runs the core's relational store) passes against SQL Server 2022
(`2022-CU14-ubuntu-22.04`) in Docker with 6 GB: every field survives a save,
an upsert replaces the traces, listing is newest first, and a second store
on the same database reads the first one's job. The server used about
590 MB; the old crash was Docker's 2 GB limit. Docker 20.10 can't unpack
`2022-latest` or `2019-latest` ("invalid tar header"); the CU14 tag works.

The first run failed: SQL Server logs "ready for client connections" about
a minute before it finishes recovery and accepts logins, and the run fell
in that gap. That run also showed a hole in the test. `StoreFactory` keeps
jobs in memory when it can't connect, so the round trip passed on memory
and only the shared-instance check failed. The relational tests now
connect with `sql_backend::connect` and fail when the database can't be
reached; `unreachable_database_falls_back_to_memory` still checks the
factory's fallback. The test's header says how to start SQL Server and to
wait for "Recovery is complete".

## 2026-11-29: .NET: the SDK's own engine is dropped

The .NET SDK ran its workflows on the core by default ("auto") since
2026-11-27, and its own engine still failed 21 of the 38 conformance cases.
Rather than make it conform, it is gone: every workflow runs on the core,
and `new OctopusLiveEngine()` throws when the core's library doesn't load.
This is OctopusLiveWire 2.0.0.

Removed: `PipelineManager` and its condition, saga, idempotency and masking
services; `VisualizerService` and the .NET visualizer page (the core draws
the diagrams and serves the page); the Temporal dispatcher and the
`Temporalio` package (the core runs Temporal itself, D13); `SetAsyncDispatcher`;
the `engine:` and `asyncDispatcher:` constructor arguments,
`OCTOPUS_LIVE_ENGINE`, `EngineChoice` and `EngineName`; the public
`MapOctopusLiveEndpoints` (use `MapLiveEndpoints`); and the routes' .NET
access rule and client-IP code, which the core decides. Kept: the .NET
stores (`SetStateStore` takes them), the middleware classes (code-registered
middlewares still run in .NET, and use `InMemoryAsyncActivityDispatcher` for
their `mode: async` activities), and the blueprint models.

CI runs the SDK's tests once per OS, no longer per engine, and the
conformance suite runs .NET once, as `dotnet-core` (38/38), gated like the
others. The SDK passes 48 tests: three were about choosing an engine. The
tests that drew diagrams with the .NET visualizer now draw them on the core.
The four .NET examples build, and the package check passes on a local 2.0.0
pack. Platforms the package carries no library for (musl, win-arm64) now
need `OCTOPUS_CORE_LIB`.

## 2026-11-28: .NET: a failed `/execute` keeps the engine's job

When a run failed, the `/execute` route caught the exception and saved a
new state over the job. That state had no traces, `error_code` 500 instead
of the blueprint's mapped code, and the request payload as its data. On
the core this replaced the job the core had just stored, and the route
answered 500.

Now the catch reads the engine's job and adds what the route knows (route,
method, client, duration) before saving it. It answers with the job's
mapped code and message, and sets `X-Job-ID` and `X-Execution-Status:
FAILED`, as the declared routes do. Only when the engine stored no job does
it build one as before. Python's `/execute` doesn't replace the job either:
it passes the route and method into the run.

`AFailedExecuteKeepsTheEnginesJob` covers it on the core. A step's
`exceptions:` maps `InvalidOperationException` to 409, and the stored job
must keep its traces and 409, with the route and method recorded. Before
the fix, the answer was 500. The .NET engine doesn't reach that catch: its
failed runs come back without an exception and `/execute` answers them
200. That is noted under its 21 failing cases. The SDK passes 51/51 on
both engines.

## 2026-11-28: .NET engine: startup doesn't wait for Temporal

The open item said that on the .NET engine, a `mode: hybrid` blueprint whose
Temporal isn't running stops the server from starting: the auth portal
example hung before `/health` answered. That no longer reproduces on
`main`. With `OCTOPUS_LIVE_ENGINE=dotnet`, and with neither Temporal nor
Redis running, the auth portal answers `/health` 2.9 s after launch.
`dotnet run`'s own overhead made the first launch look like 11 s. A login
answers in 0.5 s, and its async steps run in-process after the failed
connection.

What was left: the embedded worker was started fire-and-forget, but
`StartWorkerAsync` runs on the caller's thread up to its first real wait,
which includes part of Temporal's connect. So `LoadBlueprintFile` waited
for the connection:

| Temporal host | Load before | Load after |
| --- | --- | --- |
| unroutable (`10.255.255.1`) | 3.1 s | 0.3 s |
| refused (nothing listening) | 0.3 s, prints the connection error first | 0.1 s |

The worker now starts with `Task.Run` (`StartWorkerInBackground`). With a
Temporal dev server running it still starts, polls, and takes the async
step.

There's no test for it. The delay depends on the network: a local port that
accepts and never answers doesn't reproduce it (0.8 s either way), so a
timing test would be flaky. Measured with a small app in the scratchpad.
The SDK passes 50/50 on both engines.

## 2026-11-28: .NET: a custom state store on the core

`SetStateStore` now works on the core, as a Python `IStateStore` does.
Before, the core refused it, and on "auto" it moved the engine to .NET.
The core keeps its jobs in the host's store and reads them back from it.

- **C ABI:** `octopus_set_host_state_store` takes an `OctopusStateStore`,
  a struct of `save`, `get`, `list` and an optional `publish` callback.
  States travel as JSON in `octopus_get_state`'s shape; a null store goes
  back to memory. Live events also go to this process's subscribers, as in
  Python's bridge. Adding a function doesn't break the contract, so
  `CONTRACT_VERSION` stays 1. An older library makes `SetStateStore` throw
  `NotSupportedException`.
- **Core:** `Engine::set_host_state_store` keeps a host's store when a
  blueprint's `persistence:` names one; its Temporal settings still apply.
  Python does the same by dropping the store from `persistence:` itself.
  `use_in_memory_state_store` goes back.
- **.NET:** the engine remembers the store, so it survives a new core (the
  API key changing before start) and a move to .NET (a custom dispatcher
  on "auto"). On both engines a blueprint's `persistence:` store no longer
  replaces it. `StateStore` stays the core's view of the jobs. The custom
  async dispatcher is still .NET-only.
- **`ExecutionStatus.AWAITING_SIGNAL`:** new in .NET. The core's status
  for a job waiting on a signal used to read as `IDLE`; through a host
  store it would have been saved back that way.

As with the core's own stores, a run doesn't fail when saving does.

Tests:
- core: `a_host_store_stays_when_a_blueprint_names_one`;
- ffi: `the_hosts_state_store_keeps_the_jobs`;
- .NET: `ACustomStoreKeepsTheCoresJobs`,
  `AJobWaitingForASignalKeepsItsStatusInACustomStore`,
  `ACustomStoreOutlivesANewApiKey`, and the dispatcher's two "auto"
  tests, which replace the store's.

The SDK passes 50/50 on both engines, and the .NET runner's conformance on
the core is 38/38.

## 2026-11-28: .NET: middlewares' `after` on failed routes

A declared route that fails (an activity throws, or a middleware exception
ends the run) now runs the middlewares' `after` too, as Python does. Before,
only a successful answer did, so the response audit never recorded a failure.
The hooks get the failure's status and an empty body: the audit records the
status, and the cache (the core's and the .NET engine's) keeps only 200s.
Both engines go through the same route code, so the change applies to both.
A refusal by a middleware's `before` still ends the request without `after`,
as in Python.

`TheAuditRecordsAFailedRouteToo` covers it, on whichever engine the CI
matrix picks; without the fix the audit list is empty. The SDK's tests pass
48/48 on both engines.

## 2026-11-28: The .NET SDK's NuGet package

`OctopusLiveWire`, with the core's library for linux-x64, linux-arm64,
osx-x64, osx-arm64 and win-x64 in `runtimes/<rid>/native`, where the SDK
already looked first. On those platforms `new OctopusLiveEngine()` runs on
the core; elsewhere on the .NET engine. The namespace and assembly stay
`Octopus.LiveEngine`: the ID isn't, because Octopus Deploy owns the
reserved `Octopus.` prefix on nuget.org (every `Octopus.*` package there is
theirs and verified).

- `dotnet pack` takes the libraries from `OctopusNativeDir` (a folder laid
  out as `runtimes/<rid>/native`); with `OctopusRequireNative=true` it
  fails when a platform is missing.
- The package carries `README.md` (new, for the package page), `LICENSE`
  and the library's `THIRD_PARTY_LICENSES.txt` (344 crates, with
  `temporal`), which the `ffi` workflow now checks and ships.
- The `ffi` workflow also runs on SDK changes. It strips the libraries'
  symbols (35 MB to 25 MB for osx-x64), packs, and runs
  `dotnet/PackageCheck` on each platform: the README's example from the
  installed package, as a plain build and published for that platform, which
  must run on the core. Run by hand with `publish`, it pushes to nuget.org by
  trusted publishing (`NuGet/login`), once the version is new there.

Checked locally with the libraries from `main`'s `ffi` run: the package
lists the five libraries at the right paths, and on osx-x64 the check runs
on the core from a fresh app with its own NuGet cache, both ways; with
`OCTOPUS_LIVE_ENGINE=dotnet` it fails, as it should. Without one platform,
the pack fails and names the missing ones.

Published as 1.0.0 the same day, by a manual `ffi` run on `main` (#22's
merge commit) with `publish`, after the check passed on all five platforms.
Publishing goes through nuget.org trusted publishing: a policy for this
repository, `ffi.yml`, the `nuget` environment and the `OctopusLiveWire`
package. The `nuget` environment deploys from `main` only, needs a
reviewer's approval, and holds the NUGET_USER secret. The package was
listed about five minutes after the push. Installed from nuget.org into a
fresh app with an empty package cache, the README's example runs on the core
on osx-x64 (`hello ada`, visualizer 200). Stripping made the package
53 MB, down from 59.5 MB; it was already compressed, so the gain is smaller
than for the libraries alone.

## 2026-11-27: .NET: the core is the default

`new OctopusLiveEngine()` now runs on the core when its library loads, as
the Python SDK does: `EngineChoice.Default` is "auto". `engine: "dotnet"`
or `OCTOPUS_LIVE_ENGINE=dotnet` keeps the .NET engine; an empty
`OCTOPUS_LIVE_ENGINE` counts as unset.

So that code written for the .NET engine keeps working:

- On "auto", `SetStateStore` and `SetAsyncDispatcher` move the instance to
  the .NET engine (the blueprints' `persistence:` blocks are applied
  there) instead of throwing, and say so on stderr. On "core", or once the
  engine has started (a workflow ran, the routes were mounted or the
  visualizer drew), they still throw.
- Setting `ApiKey` before the engine starts makes a new core with that key;
  after, it throws as before.

The core's Temporal worker was never started from .NET, so a `mode:
hybrid` async step dispatched to Temporal waited forever (seen with the
release library and `temporal server start-dev`: the step stayed
`ASYNC_DISPATCHED`). `MountRoutes` and `MapLiveEndpoints` now start it, as
the .NET engine starts its own; a Temporal that can't be reached only logs.
`StartWorkerAsync` and `StopWorkerAsync` start and stop it.

Started, the worker still took no activity tasks: it registers what
`list_activities` gives, and a host with its own registry (.NET's
resolver) registers no names. The core's `start_embedded_worker` now also
registers the activities its blueprints name, in branches and endpoints
too, that the resolver can run. New core test.

The `dotnet` workflow's matrix is now `default` (the core, which
`CoreEngineTests` checks the default picked) and `dotnet`. .NET tests
47/47 on the default, `dotnet` and `core`; the four .NET example browser
suites 24/24 on the default. The auth portal reads `TRUSTED_PROXIES`:
`verify_dotnet.py` sets the client's IP with `X-Forwarded-For`, which the
core believes only from a trusted proxy.

## 2026-11-27: A conformance runner for .NET

`core/conformance/runners/dotnet` runs every case on the .NET SDK, once on
its own engine (`dotnet`) and once on the core through the C ABI
(`dotnet-core`, which checks the binding too). `run.sh` and the
`conformance` workflow run it; the workflow now also runs on `dotnet/**`
changes.

- Typed failures are .NET exception classes named `error_type`, deriving
  from the `error_bases` (made with `Reflection.Emit`).
- A failed run throws in .NET (the activity's own exception) after the
  engine stored the job, so the runner reads the run's state from the
  store. The engine logs to stdout; the runner keeps stdout for its JSON.
- New public `OctopusLiveEngine.CompileX6DiagramAsync`, the graph
  `GET .../diagram/x6` answers, on either engine (as Python's
  `compile_x6_diagram`).

The SDK on the core passed 35/38 at first. The three failures were real:

- 006, 007: a trace's `attempts` was lost. .NET's `StepExecutionTrace` had
  no such field, so reading the core's state dropped it. It now has
  `Attempts` (1 by default), read and written by `CoreJson`.
- 036: a loop's `failures`, its results' `_error` and its trace's
  `error_message` kept the host's `[Type,Base:code]` prefix. The core
  stripped it from steps but not from loop items. The core's own runner
  never sends a prefix for an untyped failure, so only a host that always
  sends one (.NET) showed it. Fixed in the core's pipeline; new core test
  (it fails without the fix).

Now: go, rust, python, core and dotnet-core 38/38, gated in CI. The .NET
engine passes 17/38 and is reported only (`check.py --report-only`): the
core is replacing it. .NET tests 43/43 on each engine; core tests pass.

## 2026-11-27: Python: who may use the tooling

The Python SDK served the visualizer, the job history, each job's status,
timeline, stream and diagram, and the API docs to anyone, on both engines
(status, timeline, stream, diagram and per-workflow jobs needed the API key
only when one was set). It now follows the rule Go, Rust and .NET follow
(`octopus-core` `tooling.rs`):

- `OctopusLiveEngine(tooling=...)`: `"local"` (the default: this machine
  only, unless an API key is set, then the key is required from anywhere),
  `"api_key"`, `"open"` or `"disabled"` (404); `tooling_authorizer(request)`
  (sync or async) decides instead when given.
- The client's address for the rule: forwarded headers count only from
  `trusted_proxies`, on both engines (on the core, the core says).
- `/health`, `execute`, `initiate` and declared routes are unchanged.
- The rule is written in Python (`adapters/inbound/tooling_access.py`): the
  SDK gets its API key in `create_api_app`, after the core engine exists.
  Tests check it, and the client-address rule, against the core's own
  `tooling_decision` and `client_ip` for every input.
- New tests: 10 (7 fail without the change). SDK 97 passed, 3 skipped, and
  the examples 26/26, on each engine. README: "Who can see the visualizer".

It changes who can see the tooling, so it goes out as SDK 1.2.0, with
`octopus-core` unchanged (0.1.1 already has these functions). The release
PR bumps the version and relocks `uv.lock`; publishing is a manual
`python-wheels` run with `publish`, from that PR's merge commit.

## 2026-11-27: .NET: engines registering blueprints at once (#15)

On the core, every `OctopusLiveEngine` in a process shares one YamlDotNet
serializer (it writes a blueprint built in code as YAML for the core), but
each engine locked only itself. YamlDotNet's serializer isn't thread-safe:
on #14's CI, two test classes registered at once and it threw "Operations
that change non-concurrent collections must have exclusive access". An app
with two engines could do the same; it came in with #7. The serializer now
has one lock of its own (`CorePipelineManager.ToYaml`). New test: 32 engines
on the core register and run blueprints at the same moment. It doesn't
reliably reproduce the race (9 of 9 passed without the lock), so the lock
is the fix, not the test. .NET tests: 43/43 on each engine.

## 2026-11-27: Released `octopus-core` 0.1.1 and `octopus-live-engine` 1.1.1

Published from `852b321`, the merge of #13. Checked from PyPI in a clean
venv (`pip install octopus-live-engine==1.1.1`, which brings
`octopus-core` 0.1.1) with the order-fulfillment example's tests:

| Database | Core engine (the default) | Python engine |
|---|---|---|
| New | 3/3, 2 jobs saved | 3/3, 2 jobs saved |
| From before the newer columns | 3/3, 2 jobs saved, columns added | 3/3, 2 jobs saved, columns added |

With 1.1.0 the core saved none on the old database. `python/uv.lock` is
relocked to the release, and `python/.venv` updated: SDK tests 87 passed,
3 skipped, on both engines.

## 2026-11-27: `octopus-live-engine` 1.1.0 went out with the old core; 1.1.1 prepared

- The publish run started on `3de21b2`, the commit before the release PR
  (#12) was merged. So PyPI got `octopus-live-engine` 1.1.0 pinned to
  `octopus-core==0.1.0`, and `octopus-core` 0.1.1 wasn't uploaded (the
  run's 0.1.0 wheels were already there, so they were skipped).
- Checked from PyPI in a clean venv (`pip install
  octopus-live-engine==1.1.0`), with the order-fulfillment example's tests:
  3/3 on both engines. With a database from before the newer columns, the
  Python engine adds them and saves the jobs; the core (0.1.0, the default)
  saves none, so the jobs are lost on restart.
- PyPI never takes a version twice, so the SDK goes to **1.1.1**, still
  pinned to `octopus-core==0.1.1`.
- Both publish jobs now check PyPI before uploading. `publish-sdk` fails
  when every SDK file is already there (a run from an old commit, or a
  forgotten bump, used to "succeed" by skipping them); `publish` only warns,
  since an SDK-only release reuses the core's version. Neither would have
  caught the 1.1.0 run itself: from inside a run, an old commit can't be
  told from the intended one.

## 2026-11-26: Release prepared: `octopus-core` 0.1.1, `octopus-live-engine` 1.1.0

- `octopus-core` 0.1.1 (`core/bindings/python`) carries the core's half of
  the old-database fix (below), which 0.1.0 on PyPI lacks.
- `octopus-live-engine` 1.1.0 pins `octopus-core==0.1.1`, in its
  dependencies and in the `core` extra. Against 1.0.0 on PyPI it also
  accepts only the engine's own API key (no built-in keys) and adds
  the old-database fix on the Python engine.
- `publish-sdk` waits for `publish`, so the SDK never reaches PyPI before
  the core version it pins.
- The `conformance` workflow installs the SDK without `octopus-core`: its
  Python runner uses the Python engine, and the pinned core isn't on PyPI
  until the release runs.

Not published yet: that is a manual `python-wheels` run with `publish`.

## 2026-11-26: Python checked end to end; old SQLite databases; CI for the examples

Every Python check, on both engines:

| Check | Core | Python engine |
|---|---:|---:|
| SDK tests | 87 passed, 3 skipped | 87 passed, 3 skipped |
| Conformance (Go, Rust and the core also 38/38) | | 38/38 |
| Example tests | 26/26 | 26/26 |
| Browser suites (order, hybrid, todo, auth portal) | 28/28 | 28/28 |

What it found:
- **Old SQLite databases.** A database created before `client_host`,
  `duration_ms`, `error_code` and `error_type` lacked those columns:
  - on the Python engine every save and read failed ("no such column:
    client_host"), so the visualizer couldn't find a job;
  - the core logged "save failed, serving from memory" and kept jobs in
    memory only, so they were lost on restart.
  Both stores now add the missing columns when they open a database, for
  every dialect (`ADDED_COLUMNS`). The Python store commits the new tables
  first, since a failed probe on Postgres rolls back. New tests in both
  build an old-schema database; the Python one fails without the fix.
  The published `octopus-core` 0.1.0 doesn't have the core's half.
- **Tests that tested the wrong thing:**
  - three browser suites ran their server with the parent repository's
    `.venv`, which falls back to the Python engine (its core build is too
    old), so they never ran on the core. They now take `${PYTHON}`, this
    repository's `python/.venv` by default, with `python/src` on the path;
  - `test_zero_import_store_factory` expected `SqliteStateStore`; the
    factory has always returned `RelationalSqlStateStore`;
  - the cross-border tests needed a server on port 8005; they now start
    one on a free port (or use `CROSS_BORDER_URL`).
- **CI:** `python-wheels` gains an `examples` job (each example's tests,
  then the browser suites in headless Chrome, on both engines, with the
  run's core wheel); publishing waits for it. A new `conformance` workflow
  runs `run.sh --strict` on every engine.

## 2026-11-22: Phase 4, step 2: middlewares, visualizer and tooling access on the core

On the core, `Octopus.LiveEngine` hands three more things to it (D11, D12).
.NET's routes stay its own; declared routes already ran their workflows on
the core, and keep .NET's job IDs, answers and error mapping, as Python's did.

- **C ABI additions** (no contract change):
  - `octopus_middleware_new` / `octopus_blueprint_middleware_new`: one
    built-in middleware on its own, from a config or from a registered
    blueprint's `index`-th entry, as the core read it (so `config:` values
    keep their types; .NET's YAML reader makes them strings). Run with
    `octopus_middleware_run_before/_after`, freed with
    `octopus_middleware_free`; it may outlive the engine. A host that builds
    a stack per blueprint needs this; the engine-wide chain
    (`octopus_middleware_chain`) keeps one link per name.
  - `octopus_client_ip`: the D11 rule, with the engine's `trusted_proxies`.
  - `octopus_compile_endpoint_diagram`: the diagram of one declared
    endpoint (`octopus_compile_diagram` can't name a route).
  - `octopus_visualizer_page`: the page with the host's activity language.
  - A run's state now carries `route_output`, the unmasked output (D5).
    Without it, .NET's declared routes answered with masked values: the
    auth portal's login returned `"access_token": "********"` on the core
    since step 1.
- **Middlewares (D11).** On the core, each built-in a blueprint lists is the
  core's (`CoreMiddleware`): the core checks, applies `exceptions:` and runs
  their activities; .NET applies the decision (headers, request context, or
  the answer that stops the request) and calls `after` once the route has
  answered. A middleware registered in code (`RegisterCustomMiddleware`)
  still runs in .NET, and so does a name the core lacks. .NET gains the
  core's `RoleAuthorizationMiddleware`, `require_json_body` and the rest.
  The client IP is the core's: `X-Forwarded-For` counts only from
  `EngineOptions.TrustedProxies`.
- **Tooling access, on both .NET engines.** `/visualizer`,
  `/api/visualizer/*`, `/api/jobs`, `/docs`, `/openapi.json` and each
  workflow's jobs, status, timeline, stream and diagram follow the core's
  rule (`octopus_tooling_decision`; a C# copy on the .NET engine): local
  callers only, unless the engine has an API key (then the key is required).
  `new EngineOptions { Tooling = ToolingAccess.Open | ApiKey | Disabled,
  ToolingAuthorizer = ..., TrustedProxies = ... }` changes it. This is a
  behaviour change: these routes were open to anyone. `/execute`,
  `/initiate` and the declared routes keep the API key check, on the core
  through `octopus_api_key_allows`. On the core, the API key is set in the
  constructor; setting `ApiKey` later to another value throws.
- **Visualizer (D12).** On the core, `/visualizer` serves the core's page
  (its step inspector says "C# Activity") and the diagrams are the core's.
  On both engines `?domain=` must name a registered workflow: the page
  writes it into its script.
- **Tests:** FFI 15 (was 9). .NET 42 on both engines (was 33), including
  tooling access over HTTP (default, key, open, disabled, authorizer,
  trusted proxies), the core's bearer check with an `exceptions:` override,
  claims reaching the activity, the audit after the answer, the core-only
  role middleware, a code-registered middleware staying in .NET, the
  visualizer and an endpoint diagram.
- **Examples on the core:** the order, todo, hybrid payment and auth portal
  robot suites pass (24/24), in a real browser.

## 2026-11-21: Phase 4, step 1: `Octopus.LiveEngine` on the core

`new OctopusLiveEngine(engine: "core")` (or `OCTOPUS_LIVE_ENGINE=core`) runs
the workflows on the core through the C ABI; "dotnet" stays the default, and
"auto" takes the core when the library loads. Asking for "core" without the
library throws, with the reason.

- **C ABI additions** (no contract change): `octopus_set_activity_resolver`
  (the host's executor answers for any activity, as PyO3's resolver does),
  `octopus_execute_endpoint` (a declared `api:` endpoint by index, route and
  method) and `octopus_save_state` (the routes save route, method and
  duration after a run). Two new FFI tests.
- **The .NET side** (`Octopus.LiveEngine/Core/`):
  - `NativeMethods`: `LibraryImport`, callbacks as unmanaged function
    pointers to `[UnmanagedCallersOnly]` methods, so there are no delegates
    to keep alive. The library comes from `OCTOPUS_CORE_LIB`, else the usual
    probing (a NuGet package's `runtimes/<rid>/native`), else the newest
    build in this repository's `core/target`.
  - `CoreEngine`: a `SafeHandle` frees the engine; the callbacks' handle is
    weak, so an engine nobody disposes is still collected. Activities report
    failures in the core's `[Type,Base,...:code] message` form (D14), and a
    failed run rethrows the activity's own exception, as the .NET engine
    does; else `OctopusWorkflowException` (an `InvalidOperationException`).
  - `CoreJson`: values read back as the routes read request bodies
    (case-insensitive dictionaries, `List<object>`, `long` or `double`).
  - `CorePipelineManager` (`IEndpointWorkflowUseCase`, which
    `PipelineManager` now implements too) and `CoreStateStore`. Blueprints
    go to the core as the YAML they were loaded from; ones built in code are
    written out with YamlDotNet, without anchors (the repository shares one
    step list between `steps` and the first endpoint, and the core's YAML
    has no anchors). Runs go through `Task.Run`, so a synchronization
    context can't deadlock them.
  - On the core, `SetStateStore` and `SetAsyncDispatcher` throw
    `NotSupportedException`; a blueprint's `persistence:` configures the
    core's own store.
  - `/health` reports `backend`: "core" or "dotnet", as Python does.
- **Tests:** the SDK's 24 pass on both engines; `CoreEngineTests` adds 7 on
  the core (engine choice, sync and async activities, the activity's
  exception, values and emoji through an activity, live events, saved
  states, refused stores). They found a C# trap: `ok ? longValue :
  doubleValue` is a double, so every integer read back as a double.
- **HTTP:** the order example on the core answers `/execute`, its declared
  `/api/v1/orders/fulfill`, `/status`, `/timeline` (with the async
  notification step) and `/stream`, and `/health` says `"backend":"core"`.
- **CI:** `.github/workflows/dotnet.yml` builds the C ABI and runs the tests
  on both engines, on Linux and macOS.

## 2026-11-17: The C ABI for phase 4: lean states, faster JSON, CI

Preparing the C ABI for the .NET and Java hosts, which can't share maps the
way the PyO3 binding does.

- **Where the time went** (100-item order through ctypes): 23% parsing the
  returned state, 2.4 MB of it, almost all trace payloads: each trace
  holds the job's data at that step, so a state grows with steps × data.
  34% was the host's own JSON in the activity callbacks; 1 ms the
  activities.
- **`flags` on every function that writes a state** (`octopus_execute`,
  `octopus_initiate_async`, `octopus_signal`, `octopus_get_state`,
  `octopus_list_states`). `OCTOPUS_STATE_NO_TRACE_PAYLOADS` leaves each
  trace's `input_payload` and `output_payload` out; 0 writes the state
  whole. Unknown bits are refused. The stored job is unchanged, so a host
  answers `/execute` lean and reads the payloads with `octopus_get_state`
  for `?raw=true` or a timeline. In the core: `ExecutionState::to_value_with`
  and `StepExecutionTrace::to_value_with`. `CONTRACT_VERSION` is now **1**;
  `octopus_core` (Python) expects 1. Nothing used the C ABI yet.
- **JSON** (`json.rs`): the parser reads bytes instead of a `Vec<char>`,
  copies runs of a string whole and allocates strings without escapes once;
  the writer copies unescaped runs and formats numbers without a temporary
  `String`. The writer's output is unchanged. **Fixed:** `\uD83D\uDE00`
  surrogate pairs were dropped, so any character outside the BMP (emoji,
  for one) was lost when a host escapes non-ASCII, as Python's
  `json.dumps` and .NET's `System.Text.Json` do by default. Pairs are now
  joined; a lone surrogate becomes U+FFFD. `\u` takes exactly four hex
  digits. Tested against `serde_json` (a dev-dependency only) both ways
  on 2,000 generated values.
- **Measured** on a loaded machine (load 15–100, swapping), the main
  branch's library against the new one in one process, in rotating rounds;
  medians in ms, the host parsing the state included:

| Order | before | flags 0 | lean | lean state |
|---|---:|---:|---:|---:|
| 1 item | 1.29 | 1.18 | 1.03 | 2.8 KB (was 6.7 KB) |
| 10 items | 5.3–5.8 | 5.0–5.7 | 3.6–4.2 | 8.4 KB (was 39 KB) |
| 50 items | 68–95 | 63–78 | 43 | 107 KB (was 630 KB) |
| 100 items | 264–317 | 268–326 | 138–163 | 402 KB (was 2.4 MB) |

  Absolute times are inflated several times over by the load; compare
  across a row. On this machine parsing is bound by allocation: the old
  parser, the new one and `serde_json` all took ~200 ms on the 2.4 MB
  state, while writing went from 44 ms to 20 ms. `bench_order` now also
  prints the state's JSON size and write and parse times.
- **CI** (`.github/workflows/ffi.yml`): `check` runs
  `scripts/check-ffi.sh` (header current with cbindgen 0.29.4, C smoke
  test) on Linux and macOS and the crate's tests on all three; `build`
  makes release libraries with every store and Temporal (the new
  `temporal` feature of `octopus-ffi`, as in the wheel) for linux-x64 and
  linux-arm64 (glibc 2.28, manylinux containers), osx-x64, osx-arm64 and
  win-x64, runs the C smoke test against each (not Windows: `memmem`), and
  uploads `runtimes/<rid>/native/`, the header and the licence. Not run in
  CI yet.
- **Tests:** the core's 52 and the FFI's 7 (one new) pass; `check-ffi.sh`
  passes; conformance 38/38 on the core and on `../rust`; `../rust`'s
  tests pass; the binding's 7 and the SDK's 85 (3 skipped) pass on the
  rebuilt binding. Clippy has the same 15 old lints.

## 2026-11-17: Phase 3 wrap-up: the core is a dependency

- **Published:** the manual `python-wheels` run of 2026-11-06 built and
  tested every wheel and published `octopus-core` 0.1.0 (abi3 wheels for
  macOS x86_64/arm64, manylinux and musllinux x86_64/aarch64, Windows x64;
  no sdist) and `octopus-live-engine` 1.0.0 to PyPI.
- **Dependency:** `octopus-live-engine` 1.1.0 depends on
  `octopus-core==0.1.0` on exactly those platforms, through an environment
  marker. Elsewhere it installs without the core and runs the Python engine,
  as before; a plain dependency would make the install fail there. Linux
  with glibc older than 2.28 can't be expressed in a marker, so there pip
  fails to find the core. The `core` extra stays, so
  `pip install "octopus-live-engine[core]"` keeps working.
- **Lifespan:** `create_api_app` starts and stops the embedded worker in a
  `lifespan` handler instead of the deprecated `@app.on_event`. FastAPI
  skips `on_event` hooks on an app with a lifespan, so the handler runs
  the ones callers add to the returned app, in the old order: worker
  start, theirs; worker stop, theirs.
- **Dev setup:** `python/.venv` installs the wheel through `uv sync`; the
  `_octopus_core_dev.pth` is gone. To try core changes, run
  `core/bindings/python/build.sh` and put `core/bindings/python/python`
  first on `PYTHONPATH`, or `maturin develop` into the venv (the next
  `uv sync` puts the wheel back).
- **Tests**, on the installed wheel: the SDK's 85 pass, 3 skipped, on the
  core and on the Python engine; the binding's 7 pass. The Python examples
  pass, except the known failures in `hybrid_payment_api` (1) and
  `cross_border_payment_clearing` (6), listed under phase 3.
- `uv lock` (uv 0.8) rewrote `python/uv.lock` in lockfile revision 2,
  adding upload times; no other versions changed.

## 2026-11-04: The Linux wheel, built and tested locally

The manylinux wheel CI would build, built in Docker on this machine and
tested in clean containers. Nothing was uploaded.

- **Build:** `quay.io/pypa/manylinux_2_28_x86_64`, rustup stable
  (1.99.1), protoc 29.3, `maturin build --release --manylinux 2_28`, as
  in `.github/workflows/python-wheels.yml`. The result is
  `octopus_core-0.1.0-cp310-abi3-manylinux_2_28_x86_64.whl`: 12 MB, with a
  38 MB `_native.abi3.so`. maturin's manylinux check passed.
- **Memory:** compiling `temporalio-protos` with full optimisation and
  thin LTO needs more than 2 GB; rustc was killed at Docker's 2 GB limit,
  even with one build job. With Docker at 6 GB, the build took 30 minutes
  with two jobs (under load). GitHub's runners have enough.
- **Tests:** the wheel and the SDK installed into `python:3.X-slim`
  (glibc 2.41), with the SDK's tests run on the core and on the Python
  engine:

| Python | Core | Python engine |
|---|---|---|
| 3.11 | 85 pass, 3 skipped | 85 pass, 3 skipped |
| 3.12 | 85 pass, 3 skipped | 85 pass, 3 skipped |
| 3.13 | 85 pass, 3 skipped | 85 pass, 3 skipped |
| 3.10 | the wheel imports (the SDK needs 3.11+) | — |

The skipped tests need DuckDB, which the default wheel leaves out.

## 2026-11-01: A step's work runs before its branch (D21)

A step with an activity, a true condition and `then_steps` ran the branch
first and the activity after it on the Python engine, so the branch could
not see the activity's output. The core and Go run the activity first;
that is now the rule (D21, case 038), and the Python engine defers the
`then` branch until the step's activity or loop has run. A false condition
was already the same everywhere: the work is skipped (D1) and the `else`
branch runs.

**Results:** conformance 38/38 on Go, Rust, Python and the core; SDK tests
85 pass, 3 skipped, on each engine; binding tests 7/7; example tests as
before.

## 2026-11-01: Loop and condition traces decided (D19–D20)

The two trace differences that `test_a_large_order_returns_the_same_data_as_the_python_engine`
found are decided (`conformance/decisions.md`), with cases 036 and 037. The
core, Rust, Go and Python pass all 37 cases.

| # | Rule | Case | What changed |
|---|---|---|---|
| D19 | A loop's trace has `iterations`, `results` and `failures`, as lists; `continue_on_error` records each failed item and goes on | 036 | Go (empty lists were `null`), Python engine |
| D20 | A condition trace's input is every field the condition names; its output is `result`, `branch` and `skipped` | 037 | Core, Go, Python engine |

**D19, loop traces.**
- **Go** wrote `null` for a loop with no items or no failures; it writes
  empty lists now, as the core does.
- **The Python engine** had no `continue_on_error`: any failed item failed
  the step. It now records the failure and goes on, as the core and Go do,
  and a loop that fails leaves a `FAILED` trace with the item's input.

**D20, condition traces.**
- **The input** was empty in the core and Go, and in Python held only the
  fields evaluation reached (so `a or b` left out `b` when `a` held). All
  engines now record every field the condition names, by its path as
  written: `ConditionEvaluator::condition_fields` in the core and Go,
  `ConditionEvaluator.condition_fields` in Python.
- **When a trace is written:** the Python engine traced every condition
  with branches, and none for an activity step it skipped. It now follows
  the core: a trace when the condition decides a step with no work of its
  own, or skips one that has.
- **The output:** Python writes the core's `result`, `branch` and
  `skipped`, and the activity name `condition`. It keeps its own detail
  keys (`condition_matched`, `evaluated_rules`, ...) for its visualizer;
  the rule allows extra keys.
- **Masking:** a masked field shows as masked even when it is missing, as
  everywhere else (D5).

`test_a_large_order_returns_the_same_data_as_the_python_engine` no longer
skips condition traces or drops `failures`.

**Results:**

| Suite | Result |
|---|---|
| Conformance | 37/37 on Go, Rust, Python and the core |
| Core tests | 46/46 (clippy: the 15 known lints only) |
| Go tests | pass |
| Rust engine tests | 50/50 (`--no-default-features`) |
| SDK tests | 85 pass, 3 skipped (DuckDB) on each engine |
| Binding tests | 7/7, including the large-order comparison |
| Example tests, robot suites | as before (robot 28/28) |

## 2026-10-31: Engine differences decided (D14–D18)

The six differences phase 3 found between the core and the Python engine
are decided (`conformance/decisions.md`). Each has a conformance case, and
the core, Rust, Go and Python pass all 35 cases.

| # | Rule | Case | What changed |
|---|---|---|---|
| D14 | An `exceptions` entry also matches an error's base type | 031 | Core, Go, Python SDK |
| D15 | Live events carry the core's payloads | 032 | Python engine |
| D16 | New job IDs are `job_<uuid4>`, and opaque | 033 | Python engine |
| D17 | A declared `timeout_seconds` is enforced; there is no default | 034 | Python engine and SDK |
| D18 | With nothing named, the visualizer draws the first declared route | 035 | Core, Go; SDK workaround removed |
| D13 | Hybrid mode's after-the-run replication stays dropped | — | Confirmed, nothing to change |

**D14, exception base classes.**
- **The error form** a host sends grows a type chain:
  `[Type,Base,...:code] message`. The core reads the first name as the
  type and matches an entry against any of them
  (`OctopusMiddlewareError::type_chain`).
- **Python** sends the class's MRO (without `object`), from the SDK's
  `ActivityFailure` and from the binding's own `activity_error`.
- **Go** has no inheritance: `OctopusMiddlewareError` gains a `Cause`
  (with `Unwrap`), and the engine matches any `OctopusMiddlewareError` name
  in the error's `Unwrap` chain.

**D15, live events** (the Python engine moves to the core's and Go's
events):
- `workflow_*` events carry the job's masked state, not a small dict.
- `step_started` (`step_id`, `activity`, `index`, `total_steps`) and
  `step_completed` (the step's trace) replace `step_progress`.

**D16, job IDs:** the Python engine's `live-<12 hex>` and
`live-async-<id>` become `job_<uuid4>`, as in the core and Go.

**D17, timeouts.**
- **The Python engine enforces it now:** a coroutine is cancelled; a plain
  function runs in a worker thread while a timeout is declared, so the
  wait can end (the thread runs on).
- **No hidden default:** `WorkflowStep.timeout_seconds` defaulted to 30,
  so the SDK dropped every 30 before handing a blueprint to the core,
  including one the user declared. The default is now 0 (no limit), and a
  declared value always reaches the core.

**D18, visualizer:** the core and Go draw the first declared route that
has steps when no job, route or method is named. The SDK's workaround for
this is removed.

**Conformance suite:**
- **Runner contract**, for all four runners:
  - an activity can fail with a typed error (`error_type`, `error_bases`);
  - a run can record its live events (`"events": true`);
  - a run can ask for the visualizer graph (`"diagram": true`).
- **New expectations:** `fields_match`, `events`, `diagram_nodes` and
  `diagram_nodes_absent`.

**Results:**

| Suite | Result |
|---|---|
| Conformance | 35/35 on Go, Rust, Python and the core |
| Core tests | 46/46 |
| Go tests | pass |
| SDK tests | 85 pass, 3 skipped (DuckDB) on each engine; 12 new (each decision on both engines, the timeout for a function and a coroutine) |
| Example tests, robot suites, outer examples | as before (robot 28/28) |

## 2026-10-30: No more fallbacks to Python

Everything that used to switch `octopus_live` to the Python engine now runs
on the core. The SDK falls back only when the installed `octopus_core` was
built without the store asked for (`octopus_core.STORES` lists them). The
default wheel leaves DuckDB out (below), so `store: duckdb` is that case.

**TLS for Postgres and MySQL** (`adapters/outbound/db_tls.rs`). Rustls on
`ring`, as SQL Server; no aws-lc in the tree.
- **Postgres** reads libpq's settings, in URL or key=value form:
  - `sslmode`: `disable`; `allow` and `prefer` (the default) use TLS when
    offered, certificate unchecked; `require` (checked as `verify-ca` when
    `sslrootcert` is given); `verify-ca`; `verify-full`;
  - `sslrootcert` (a file, or `system`), else `~/.postgresql/root.crt`,
    else the webpki roots;
  - `sslcert` and `sslkey` for a client certificate.
- **MySQL** reads the mysql client's settings:
  - `ssl-mode`: `DISABLED`; `PREFERRED` connects plain (see to-be-done.md);
    `REQUIRED` (checked as `VERIFY_CA` when `ssl-ca` is given);
    `VERIFY_CA`; `VERIFY_IDENTITY`;
  - also `require_ssl=true` and Go's `tls=true|skip-verify|false`;
  - `ssl-ca`, `ssl-cert`, `ssl-key`.
- **Tested** with a real handshake for every mode, against small fake
  servers that answer whether the connection came in over TLS. The
  certificates come from rcgen; no Docker needed.
- **Python's MySQL store ignores TLS settings:** pymysql is given only the
  host, user and database. On the core they now apply.
- **Postgres errors were unreadable:** every Postgres error read just
  "db error", because tokio-postgres's `to_string` leaves out the server's
  message. They now carry the severity, message and SQLSTATE.

**DuckDB store** (`adapters/outbound/duckdb_store.rs`, feature `duckdb`).
- **Same tables as Python's `DuckDbStateStore`**, so either engine reads
  the other's file. Tested both ways and core-to-core, each writer in its
  own process: a DuckDB file belongs to one process at a time.
- **The core's extra fields** (`client_host`, `duration_ms`, `error_code`,
  `error_type`) go in a side table, `execution_state_details`, that Python
  never reads.
- **Configured as** `store: duckdb` with `path`/`duckdb_path`/`db_path`,
  else `DUCKDB_PATH`, else `data/octopus_traces.duckdb`, as Python.
- **Version pinned** to `~1.10505.0` (DuckDB 1.5.5, as the venv's
  `duckdb`). The crate's version encodes DuckDB's; 1.20000 is DuckDB 2.0,
  whose files 1.5 can't open.
- **Cost:** DuckDB is C++, built from source (`bundled`).
  - **Build time:** a cold build took 74 min (debug) and 70 min (release)
    at load averages of 45–235; later builds reuse it.
  - **Size:** the module grew from 30.4 MB to 72.6 MB (58 MB stripped,
    about 21.6 MB compressed in a wheel).
- **Opt-in, not in the default wheel** (decided 2026-10-31, for the size
  and build time). Neither `octopus-core` nor the Python binding builds it
  by default; `FEATURES=duckdb ./build.sh` (or
  `maturin build --features duckdb`) adds it. Without it, `store: duckdb`
  runs on the Python engine with a warning, as before.

**A Python `IStateStore` object.** The core calls the object for every
save and read (`Engine.set_python_state_store`, `_StoreBridge` in
`core_backend.py`), so the server and the app see the same jobs.
- **Coroutines** run on the server's loop when the core calls from another
  thread; on the loop's own thread, on a private loop in a worker thread.
- **Off the loop:** `initiate_async` and the visualizer's diagram call now
  run in an executor, as they may wait on the store.
- **Events** still go through the core's relay, so `stream_events` works
  whatever the store.

**Customised built-in middlewares** (D11's open part). The core keeps the
built-in's check and calls back into Python only for the part the user
customised (`MiddlewareHooks`, `build_middleware_with_hooks`):

| Middleware | Hooks |
|---|---|
| Bearer | `token_validator`, `claims_mapper` |
| Roles | `role_extractor` |
| Rate limit | `rate_limit_key`, `rate_limit` |
| IP allow-list | `ip_validator`, `ip_allowed` |
| Cache | `cache_key`, `cache_bypass` |

- **What counts as customised:** a callable given in code (validator,
  mapper, key extractor, IP validator), or a subclass that overrides the
  method behind a hook (`_default_validator`, `_resolve_key`,
  `is_ip_allowed`, ...).
- **Errors:** an exception in a hook is re-raised after the core's
  decision, as the same Python exception, so `exceptions:` handlers match
  as before.
- **The request:** hooks take no request argument; the SDK hands them the
  Starlette request through a context variable. Async IP hooks work.
- **Still Python:** a subclass that overrides `process` replaces the
  built-in with its own code, so it runs as any custom middleware does.

**Results** (default = core; `OCTOPUS_LIVE_ENGINE=python`):

| Suite | Result |
|---|---|
| Core tests | 50/50 with `duckdb`, 46/46 without |
| SDK tests | 76/76 on each engine |
| Example tests | core 19 pass, 7 fail; Python 18 pass, 8 fail (as before) |
| Robot suites | 28/28 |
| `checkout-tax-calculator` and `realtime-fraud-preauth` flows | pass, on the core |
| Clippy | the 15 older lints only |
| `octopus-ffi`, `../rust` | build (rust: `cargo check`) |

TLS was not tried against a real server: the Docker databases have no TLS
set up, and were unhealthy under load.

## 2026-10-30: The core is `octopus_live`'s default engine

`OctopusLiveEngine` runs on the core whenever `octopus_core` is installed,
with no setting. Examples and apps need no change.

**Choosing the engine:**
- **Default (`engine="auto"`):** the core if `octopus_core` imports, else
  Python with an INFO log.
- **`engine="core"`:** as before. If the core can't be used, falls back to
  Python with a WARNING.
- **`engine="python"` or `OCTOPUS_LIVE_ENGINE=python`:** the Python engine.
- **Configurations the core can't serve** (a Python store object, DuckDB)
  still run on Python.
- **Not a hard dependency:** `octopus-core` stays an optional extra until
  wheels are on PyPI.

**Every store in the core.** The core is meant to own Octopus's work,
database drivers included; an SDK handles HTTP and passes connection
settings.
- **Binding:** now built with the core's Postgres, MySQL and SQL Server
  stores, as well as SQLite and Redis. Before this, an app configured for
  Postgres or MySQL would have run on the core with jobs kept only in
  memory.
- **MySQL driver:** built without TLS (`minimal-rust`). Its rustls feature
  brought aws-lc, a C library, into every build.
- **TLS-only DSNs:** stay on the Python engine until the core's Postgres and
  MySQL drivers have TLS.
- **Size:** the module is 30.4 MB, from 26.6 MB.
- **Tested against the project's Docker databases:** through
  `octopus_live`'s default engine, a job was written to Postgres 16 and
  to MySQL 8.0, then read back with its trace by a second engine, and its
  row checked in each database. The test rows were deleted afterwards.
- **SQL Server not tested:** its container was crash-looping on this
  machine.

**Comparisons pin the Python engine.** With the core as the default,
everything that compares against "the Python engine" now asks for it by
name:
- the conformance suite's Python runner (otherwise its 30/30 would test the
  core);
- the binding's parity tests and the example-server loader;
- the benchmark's baseline.

**Now the default behaviour:** the differences listed in to-be-done.md,
notably that `X-Forwarded-For` counts only from `trusted_proxies` (D11).

**SQLite:** the two engines read each other's SQLite jobs, so the "schema
difference" listed in to-be-done.md was wrong and is removed. It came from
a Python engine bug:
- **The bug:** on Python 3.12+, its relational store never committed.
  `sqlite3.Connection.autocommit` is truthy there by default (-1, the
  legacy mode), and the store read that as "autocommit on". Jobs stayed
  in an open transaction and were lost when the process exited.
- **Fixed:** commit unless `autocommit is True`.
- **Tested:** both directions; the Python-to-core test fails without the fix.

**Results** (default = core; `OCTOPUS_LIVE_ENGINE=python`):

| Suite | Default (core) | Python |
|---|---:|---:|
| SDK tests | 69/69 | 69/69 |
| Example tests | 19 pass, 7 fail | 18 pass, 8 fail |
| Robot suites | 28/28 | |
| `checkout-tax-calculator` and `realtime-fraud-preauth` flows | pass | |

The example failures are the same as before (a server expected to be
running; `test_zero_import_store_factory`).

## 2026-10-29: Phase 3, step 2: middlewares, visualizer and hybrid mode on the core; wheels

On the core backend, `octopus_live` now hands three more things to the core,
as decided in D11–D13 (`conformance/decisions.md`). The Python classes stay
as the public API.

**Middlewares (D11).** Each built-in Python middleware asks the core to make
its check (`Engine.build_middleware`), then applies the result: headers,
context, or the refusal as the same Python exception.
- **Covered:** Bearer, API key, roles, correlation ID, rate limit, IP
  allow-list, audit, cache, payload validation.
- **Added to the core**, from Python:
  - `RoleAuthorizationMiddleware`: roles from the claims, else the
    `X-User-Roles` header;
  - `require_json_body`;
  - a 10 MB default body limit;
  - `query:<name>` cache keys;
  - `username` and `tenant_id` claims as rate-limit keys.
- **Client IP:** one rule, `octopus_core::net::client_ip`, used by the core
  and the Rust host. `X-Forwarded-For` / `X-Real-IP` count only from
  `trusted_proxies` (a new `OctopusLiveEngine` argument). This is a
  behaviour change: on Python, any client could set its own IP.
- **Stays in Python:** a middleware given its own token validator or claims
  mapper, or a subclass that overrides `process` or the part the core does.

**Visualizer (D12).** On the core, the diagram JSON comes from the core's
`compile_diagram`, and `/visualizer` serves the core's page.
- The core's step nodes gain `is_output`.
- With no route and no job named, the SDK asks for the first declared route,
  as Python showed. The core alone (and Go) would show the top-level steps;
  this difference is listed in to-be-done.md.

**Hybrid mode (D13).**
- **Temporal:** async steps go to Temporal through the core's adapter, using
  the blueprint's `persistence.temporal` or the engine's
  `temporal_host`/`namespace`/`task_queue`.
- **Fallback:** when Temporal is unreachable, async steps run in-process and
  `start_embedded_worker` logs a warning.
- **Store:** jobs live in the core's store.
- **Dropped:** Python's after-the-run replication and its second durable
  store.
- **Constructor stores:** a store set in the constructor (`sqlite_path=`,
  `redis_url=`, `state_store="sqlite"`) now runs on the core
  (`Engine.set_state_store`) instead of falling back to Python.
- **Build:** the binding is built with `sqlite`, `redis` and `temporal` by
  default. `build.sh` finds the vendored `protoc`.

**Wheels.**
- **Packaging:** `pyproject.toml` builds abi3 wheels (`abi3-py310`): one wheel
  per platform for Python 3.10 and later. Git-ignored files and
  `__pycache__` are left out.
- **CI:** `.github/workflows/python-wheels.yml` builds manylinux and musllinux
  (x64 and arm64), macOS x64 and arm64, and Windows x64. It then installs
  each Linux and macOS wheel with the SDK and runs the SDK tests on both
  engines. **It has not run yet.**
- **Local wheel:** a macOS x64 wheel was built with maturin 1.16 (24 min on
  this machine) and installed with the SDK in a fresh 3.11 venv, without
  the dev `.pth`. The SDK tests pass 64/64 on both engines. That wheel was
  built before the `is_output` change.
- **abi3 cost:** against the per-interpreter build on 3.12, 5 interleaved
  rounds, median µs per run: 20 noop steps 303 vs 305; 100 noop steps
  1,474 vs 1,426; 5 steps echoing 100 items 2,235 vs 2,348. Step cost is
  the same. The payload-heavy case is about 5% slower, within this
  machine's noise.

**Results, on Python and on the core:**

| Suite | Python | Core |
|---|---:|---:|
| SDK tests (64, 11 of them in `test_core_backend.py`) | 64/64 | 64/64 |
| Example tests (`examples/python`) | 18 pass, 8 fail | 19 pass, 7 fail |
| Robot suites | 23/28 | **28/28** |
| `checkout-tax-calculator` and `realtime-fraud-preauth` flows | pass | pass |
| Conformance `--strict` | 30/30 (go, rust, python, core) | |

- **Core passes more:** `hybrid_payment_api`'s durable-store test and the
  5 hybrid visualizer robot tests pass on the core only. The robot tests
  failed on Python because its visualizer never showed a hybrid job as
  `COMPLETED`.
- **Still failing on both:** `cross_border_payment_clearing` expects a
  server already running; `test_zero_import_store_factory` expects a
  `SqliteStateStore`.
- **Rust and binding checks:**
  - core 39 tests and Rust host 51/50/53 on each feature set;
  - binding 7;
  - clippy at the same 15 old lints;
  - fmt clean;
  - `check-ffi.sh` passes.

## 2026-10-29: Phase 3, step 1: `octopus_live` on the core

`octopus_live` runs on the core when asked:
`OctopusLiveEngine(engine="core")` or `OCTOPUS_LIVE_ENGINE=core`. The default
is still the Python engine.

**What runs where on the core backend:**
- **The core** runs the steps, keeps the jobs and publishes live events.
- **Still in Python, unchanged:** the FastAPI router, Pydantic models,
  middlewares, visualizer, and hybrid mode's Temporal replication and
  durable store.

**SDK (`python/src/octopus_live/core_backend.py`):**
- **`CorePipelineManager`** replaces `PipelineManager` with the same
  `execute()`. It returns failures as states, never raises. In hybrid mode it
  hands the finished state to the replication manager, as before.
- **`CoreStateStore`** is the `IStateStore` over the core's jobs:
  - `save_state` covers the jobs middlewares record;
  - `subscribe` streams live events until the final event.
- **Blueprints:**
  - **Conversion:** the dataclasses are sent as the YAML-shaped dict the core
    parses (`blueprint_to_raw`). Multi-rule conditions become the step's
    `conditions` group. The dataclass default `timeout_seconds: 30`, which
    Python never enforces, is left out.
  - **Roles:** `allowed_initiator_roles` is left out because the router
    enforces it.
  - **Re-registration:** a blueprint is registered again when the repository
    holds a new object, or after `set_global_exception_handler`.
- **Activities** stay in the engine's `activity_executor`, and the core calls
  back into it for each one:
  - plain functions run on the core's thread;
  - coroutines run on the caller's event loop;
  - the snake_case alias and `{"result": ...}` wrapping are unchanged.
- **Errors:** an activity's exception reaches the core as `[Type:code]
  message` (`ActivityFailure`). The error text, type, code and trace message
  then match the Python engine's, for plain, coded and middleware
  exceptions.
- **Fallback:** a configuration the core can't serve yet stays on Python,
  with a warning. These are a Python store object, DuckDB, or a store set
  in the constructor.
- **Packaging:** `pyproject.toml` has a `core` extra. For development, both
  venvs import `octopus_core` through a `.pth` file.

**Core:**
- `ActivityResolver`: the executor asks the host for any activity that has
  no handler of its own. Exposed as `Engine::set_activity_resolver`.
- `Engine::save_state`.

**Binding:**
- `register_blueprint` takes a dict.
- `set_activity_resolver(call, has)`.
- `execute(..., endpoint_index, route, method)` runs a declared route's
  steps.
- `save_state`.
- `subscribe(job_id)` returns a `Subscription` with `next(timeout)` and
  `close()`.
- A run's state includes `route_output` (D5).
- Activity errors keep a pre-formatted message, and carry an exception's
  `code`/`status_code`.
- `build.sh` copies, then renames, so a running process keeps its loaded
  library.
- Built for Python 3.12 (the SDK venv) and 3.10 (the project venv, which the
  robot suites use).

**Results, on Python and on the core:**

| Suite | Python | Core |
|---|---:|---:|
| SDK tests (53, plus 7 new in `test_core_backend.py`) | 60/60 | 60/60 |
| Example tests (`examples/python`) | 18 pass, 8 fail | the same |
| Robot suites | 23/28 | 23/28, the same tests |
| `checkout-tax-calculator` and `realtime-fraud-preauth` flows | pass | pass |

The failures predate this work and are listed in to-be-done.md (Temporal,
servers expected to be running, the hybrid visualizer).

**New tests:** `tests/test_core_backend.py` compares failure reports with
the Python engine, and checks async activities on the caller's loop, live
events, blueprint conversion, and the fallback. The core has 1 new test,
for the resolver.

## 2026-10-29: Converting payloads at the PyO3 boundary

**Profile:** a 100-item order through PyO3 spent its time like this:

| Share | What |
|---:|---|
| ~42% | converting the returned state, whose traces share most of their data in Rust |
| ~25% | converting each activity's input |
| ~16% | converting each activity's result |

**Changes in `bindings/python`:**
- **Shared maps:** `ToPy` converts each shared map once per call, keyed by
  `ValueMap::as_ptr`, and reuses the dict wherever the map appears. Maps
  nothing else holds are converted directly. A returned state is therefore
  read-only in spirit: changing one place may change another.
- **Exact types first:** `from_py` checks for the exact built-in types
  before the subclass and `model_dump` fallbacks.
- **Tried and dropped:** interned key strings, which were slower (45–50 ms
  against 40–44 ms).

**Changes in `octopus-core`:** `ValueMap::is_shared` and `ValueMap::as_ptr`
were added.

**New test:** `test_a_large_order_returns_the_same_data_as_the_python_engine`
runs a 30-item order on both engines and compares the data and every
activity trace. It turned up two older differences between the engines,
logged in to-be-done.md.

**Results** (median per run, load 14 → 6):

| Order | Before | After | Python engine |
|---|---:|---:|---:|
| 10 items | 1,540 µs | 1,184 µs | 10,184 µs |
| 50 items | 15.8 ms | 11.2 ms | 59.1 ms |
| 100 items | 73 ms | 42 ms | 154 ms |

**Verified:**
- the Python binding: 7 tests pass, clippy and fmt are clean;
- core: 32 tests pass.

## 2026-10-29: Go decision, and the core's per-step cost

**Decision: go.** The condition was that the core's per-step cost must stop
growing with the job's size. That cost is now fixed.

**What was wrong:** the core deep-copied the whole job several times per run:
- at the start;
- in each trace's input;
- in the final save;
- in the event JSON;
- in the returned state;
- in the idempotency copy.

In `order_fulfillment_api` each loop item returns the growing
`reserved_items` list, so the loop's results add up to n² entries. A
pure-Rust run of 100 items took 508 ms.

**Changes in `octopus-core`:**
- **`ValueMap` is copy-on-write:** a newtype over
  `Arc<BTreeMap<String, Value>>`. Reads and writes keep the `BTreeMap` API
  through `Deref`/`DerefMut`, and `Arc::make_mut` copies a shared map's top
  level on the first write. A clone is one pointer copy, so traces,
  snapshots and stored states share the job's data.
- **Masking:** `mask_payload` shares every map and array that has nothing to
  mask, and returns the input itself when there are no mask fields.
- **Blueprints:** `IBlueprintRepository::get_blueprint` returns
  `Arc<WorkflowBlueprint>`, so a run no longer copies its blueprint. A
  blueprint caches its `all_mask_fields`; a clone starts with an empty cache.
- **Events:** `IStateStore::has_listeners` was added. The default is true;
  the in-memory store checks for subscribers, and Redis says true while
  connected. `PipelineManager::emit` builds an event only when someone can
  receive it.
- **Threads:** `workers.rs` is a cached thread pool. A task goes to an idle
  thread, or starts one, so it never waits behind a blocked activity. Idle
  threads exit after 60 s. Async steps, timeouts, async compensations,
  `initiate_async` and async middleware activities use it. Signal timeouts
  keep their own thread.
- **Job IDs:** `/dev/urandom` is opened once per process behind a buffer. It
  is reopened when the process ID changes, so forked workers never share
  IDs.
- **Benchmark:** `examples/bench_order.rs` runs the order workflow with Rust
  activities.
- **Tests:** 4 new ones: copy-on-write, masking that shares, and the worker
  pool reusing threads without making tasks wait.

**`../rust`:** one test edits a fetched blueprint, so it now copies it first.

**Pure-Rust order, median per run** (`bench_order`):

| Items | Before | After |
|---:|---:|---:|
| 1 | 1,449 µs | 201 µs |
| 10 | 9,798 µs | 288 µs |
| 50 | 132 ms | 836 µs |
| 100 | 508 ms | 1.85 ms |

**Through Python:** the core is faster than the Python engine on every
workload. Full numbers are in phase-2-results.md.

**Verified:**
- core: 32 tests, with default, no-default and temporal features;
- `../rust`: 51 / 50 / 53;
- Rust examples, the C smoke test and the 6 Python binding tests pass;
- conformance: 30/30 for each engine, and `--strict` exits 0;
- fmt is clean, and clippy shows the same 15 older lints.

## 2026-10-29: Phase 2, the FFI layer and the Python spike

Results, numbers and the recommendation (go, with one condition) are in
[phase-2-results.md](phase-2-results.md).

**C ABI** (`crates/octopus-ffi`):
- **Lifecycle and errors:** `octopus_engine_new`/`_free`, status codes,
  `octopus_last_error` (per thread, JSON `{code, type, message}`), and
  `catch_unwind` on every export.
- **Blueprints and activities:**
  - blueprints as YAML or JSON text;
  - activities as C callbacks that write their result with
    `octopus_out_write`. They may run on any core thread.
- **Jobs:** execute, async start, signal, get and list.
- **Declared routes:** list them, and call one through `octopus_call_route`,
  which returns `{status, headers, body}`.
- **Middleware:** the chain, `before` and `after`.
- **Access:** the tooling decision and the API key check.
- **Live events:** subscribe and unsubscribe.
- **Visualizer and worker:** the diagram, the visualizer page, and
  starting/stopping the worker.
- **Header:** `include/octopus.h`, generated by cbindgen (`cbindgen.toml`).
- **Checks:** `scripts/check-ffi.sh` verifies the header, then builds and runs
  `tests/c/smoke.c` against the library.
- **Tests:** 6 Rust tests call the exports the way a C host does.

**Route rules in the core** (`domain/services/routes.rs`):
- `choose_job_id`, `apply_injections` and `public_data`;
- `failure_body`, which hides unexpected errors unless the options expose
  them;
- `DeclaredRoute` and `run_declared_route`.

They were private helpers in `../rust`'s `rest_handler.rs`. `../rust` now
calls the core's versions, and `Engine::call_route` exposes them to the other
hosts. `EngineOptions::from_value` reads options from JSON. 3 unit tests.

**Python binding** (`bindings/python`, PyO3 0.29.2):
- **Build:**
  - its own Cargo workspace, sharing `../../target`;
  - built by `./build.sh [--release]` for `../python/.venv` (Python 3.12);
  - `pyproject.toml` is ready for maturin wheels, but not yet tried.
- **Package `octopus_core`:**
  - `Engine` exposes the whole API, and `from_yaml` matches `octopus_live`'s
    use of `activity_instance`;
  - values convert directly, with no JSON text in between;
  - runs release the GIL, and activities take it back;
  - a Python exception becomes `"Type: message"` on the step.
- **`octopus_core.fastapi.create_app`** serves declared routes and
  `/diagram/x6`.
- **Tests:** 6 pass, with `order_fulfillment_api` on the core:
  - the example's 3 checks;
  - the same answers as the pure-Python engine;
  - the async step runs.

  The core used the blueprint's SQLite store.
- **`bench/bench.py`** compares python, core through PyO3, and core through
  the C ABI (ctypes). The raw results are in `bench/results.json`.

**Tools:** cbindgen 0.29.4 was installed with `cargo install`. maturin was
not installed.

**Results:**
- The core passes 28 tests with default features, no default features and
  `temporal`.
- `scripts/check-ffi.sh` passes.
- The binding's 6 Python tests pass, and the binding has no clippy warnings.
- `../rust` passes 51 / 50 / 53, and the Rust examples pass.
- Conformance: Go, Rust, Python and the core all pass 30/30;
  `run.sh --strict` passes.
- fmt is clean, and clippy shows the same 15 older lints.

## 2026-10-29: Middleware decisions and the engine wrapper in the core

Phase 1's two leftovers. `../rust` now does only HTTP: it reads requests,
applies the core's decisions, and serves routes.

**Middleware** (`domain/services/middleware/` in the core):
- `RequestMeta`: what a host knows about a request:
  - method and path;
  - headers and query;
  - the client IP, after its trusted proxies;
  - the body;
  - the context values earlier middleware set.
- `Decision`: what the host does next:
  - response headers to set;
  - context values to store;
  - optionally, a `Response` that ends the chain.
- `Middleware::before(req) -> Decision`, and `after(req, resp)` for work done
  once the response exists (the audit and the cache store).
- All 8 built-ins moved, with the same names, defaults and config keys:
  - bearer/JWT;
  - API key;
  - correlation ID;
  - rate limit;
  - IP allow/block lists;
  - payload validation;
  - response audit;
  - Redis cache.

  `build_middleware(cfg, ...)` is the factory.
- `ErrorResponder` turns a middleware error into its response. It applies the
  blueprint's `exceptions:` overrides and runs their activities, sync or
  async. This was `respond_middleware_error`.
- `IpNet` moved to a new `net` module.
- `../rust/src/domain/services/middleware.rs` went from 1,506 lines to about
  110:
  - `into_handler`, which turns a core middleware into a handler;
  - the custom middleware registry;
  - `respond_middleware_error` and `build_middleware_from_config`, kept as
    wrappers.

**Engine wrapper** (`octopus_core::Engine`, in `engine.rs`):
- Wires the blueprint repository, activity executor, state store, async
  dispatcher, pipeline and visualizer.
- Sets up persistence and Temporal from a blueprint's `persistence:`.
- Blueprints: `register_blueprint`, `register_blueprint_yaml(text)`, and
  loading from a file or a directory.
- Activities: `register_activity`.
- Jobs: execute, signal, read, list, `subscribe_events`.
- `compile_diagram`.
- The embedded Temporal worker.
- `tooling_decision(has_authorizer, loopback)`.
- `api_key_allows(header, query)`, with the same rule as the routes'
  `check_auth`.
- `middleware_chain()`:
  - one link per middleware name, in blueprint order;
  - built once and kept, so rate-limit counters and caches last as long as
    the engine;
  - registering a blueprint rebuilds it.
- `../rust`'s `OctopusLiveEngine` is now the core `Engine` plus routes, OpenAPI
  models, host middleware and the tooling authorizer. It derefs to `Engine`,
  so tests and examples didn't change.
- The core conformance runner uses `Engine` instead of its own wiring.
- `plan.md`'s FFI contract gains `octopus_middleware_chain`, `_before` and
  `_after`.

**Changed behaviour (small):**
- If one middleware name appears twice and the first entry doesn't build, the
  second is no longer tried; the first entry for a name always wins.
- `get_router()` and `mount_routes()` on the same engine now share one set of
  middleware instances, so their counters and caches are shared too.

**Results:**
- The core passes 20 tests with default features, no default features and
  `temporal`. 12 are new:
  - 9 middleware decision tests;
  - 3 engine tests.
- `../rust` passes 51 / 50 / 53, as before. The Rust examples pass.
- Conformance: Go, Rust, Python and the core all pass 30/30;
  `run.sh --strict` passes.
- fmt is clean. Clippy shows the same 15 older lints, now all in the core;
  the 3 from `../rust` moved with the engine methods.

## 2026-10-28: Phase 1, the core extracted from the Rust engine

`crates/octopus-core` now holds the engine. `../rust` is an HTTP host over it,
and all four runners pass 30/30.

**Moved from `../rust/src` into `crates/octopus-core/src`:**
- `domain/`: models, ports, and every service except the HTTP middleware;
- `adapters/outbound/`: the stores, dispatchers, `sql_backend`, `redis_kv`,
  the Temporal adapter and the activity executor;
- `crypto.rs`, `json.rs` (with `vmap!`) and `yaml.rs`;
- `visualizer_template.html`, as `visualizer_html::render_visualizer_html`.

The Cargo features (`redis`, `postgres`, `mysql`, `sqlite`, `mssql`,
`temporal`) and their dependencies moved with them; `../rust`'s features
switch the core's on. The core's `Cargo.lock` started from `../rust`'s, so
it uses the same dependency versions.

**New in the core:**
- `url::url_decode`, which the SQL backend needs. It came out of `http.rs`.
- `domain::services::tooling::decide_tooling_access`. It returns `Allow`,
  `NotFound`, `AskAuthorizer`, `RequireApiKey` or `Deny(reason)`; the host
  works out whether the client is loopback and enforces the answer.
  `../rust`'s tooling middleware now does exactly that.
- `domain::services::compile_diagram(blueprint, job_id, state, route, method)`:
  the visualizer compiler as a pure function. `VisualizerService` only looks
  up the blueprint and the job, then calls it.
- `domain::services::middleware` keeps the middleware errors, `RouteMatcher`
  and `glob_match`. (The implementations followed on 2026-10-29.)

**`../rust` keeps:**
- `http.rs`, `engine.rs` and `adapters/inbound/rest_handler.rs`;
- the HTTP half of `domain/services/middleware.rs`.

It re-exports the core at the old paths (`domain`, `adapters::outbound`,
`json`, `yaml`, `crypto`, `vmap!`, `render_visualizer_html`), so its tests and
examples didn't change.

**Conformance:** a new `conformance/runners/core` runs the cases on
`octopus-core` directly, with no HTTP host. `run.sh` runs it as a fourth
engine.

**Results:**
- Conformance: Go, Rust, Python and the core all pass 30/30;
  `run.sh --strict` passes.
- The core passes 8 tests with default features, `--no-default-features` and
  `temporal`: 5 condition-evaluator tests that moved, a tooling-policy test,
  a `compile_diagram` test, and the FFI test.
- `../rust` passes 51 / 50 / 53 tests (default, no default features,
  temporal). That's 5 fewer than before, the 5 evaluator tests that moved to
  the core.
- The Rust examples all pass.
- fmt is clean in both crates. Clippy shows only the 15 older lints: 12 in
  the core and 3 in `../rust`.

The core's `temporal` build needs `protoc`. There's none on the PATH here,
so the runs used `PROTOC=~/.cargo/registry/src/index.crates.io-*/protoc-bin-vendored-macos-x86_64-3.3.0/bin/protoc`.

## 2026-10-28: D10 decided; all three engines pass 30/30

**Decided:** when a step fails, only the steps that completed before it are
compensated. The failed step's own compensation doesn't run (case 030).

**Fixed:** Python ran the failed step's compensation too, because it records
the compensation in the trace before the activity runs.
`_pending_compensations` now keeps only `COMPLETED` traces. Go and Rust
already conformed.

**Results:**
- Conformance: Go, Rust and Python 30/30, with no cases needing a
  decision. `run.sh --strict` passes.
- Python: 53 engine tests pass, and the four example suites pass.

## 2026-10-28: Python engine conforms to D1–D9 (29/29)

Changes in `../python/src/octopus_live`:

- **`domain/services/condition_evaluator.py`** was rewritten as a port of
  the Rust and Go evaluators:
  - the shared operator list, numeric strings and indexed paths (D3);
  - the `rule:` parser (D2);
  - `validate_blueprint_conditions`.

  `evaluate_detailed` keeps the shape that the condition trace and the
  visualizer use. Booleans no longer equal numbers (`True == 1` in Python).
- **`adapters/outbound/yaml_repository.py`:**
  - `save` refuses an unparsable rule (D2);
  - steps accept step-level `then:`/`else:` (D3);
  - `pivot:` is read (D9).
- **`domain/models/models.py`:**
  - `WorkflowStep.pivot`;
  - `StepExecutionTrace.attempts`;
  - `ExecutionState.route_output`;
  - `WorkflowBlueprint.all_mask_fields()`.
- **`domain/services/pipeline_manager.py`:**
  - `retry_policy` is applied: `max_attempts`, `initial_interval_ms`,
    `backoff_coefficient` and `maximum_interval_ms`, as in Go. 4xx errors
    are not retried.
  - Every save, event and replication uses a masked snapshot, and execute
    returns one with the real `route_output` for declared routes (D5).
    Previously the in-memory store held the live, unmasked state.
  - The same `job_id` replays the first completed run (D6).
  - Async steps record `ASYNC_COMPLETED` / `ASYNC_FAILED`, applied when the
    snapshot is taken, so the final save can't overwrite them (D7).
  - `exceptions` match by type name, a base class's name, or a
    case-insensitive message substring, and the failing step's entries are
    checked first. A step-level handler leaves a trace, so it runs once,
    not twice (D8).
  - A pivot clears earlier compensations, with a `<step>.pivot` trace as
    in Go (D9).
  - Background tasks are kept referenced until they finish.
- **`adapters/inbound/rest_router.py`:** declared routes respond from
  `route_output`. `/execute` now returns masked data.
- **Tests:**
  - `tests/test_condition_evaluator.py`: the five evaluator tests, ported;
  - `test_declared_route_returns_masked_fields_to_the_caller`.
- **The conformance runner** leaves `route_output` out of the dumped state,
  as in the Go and Rust engines, which never serialize it.

**Results:**
- Conformance: Go, Rust and Python 29/29; `run.sh --strict` passes.
- Engine tests: 53 passed, up from 26.
- Examples: `auth_portal_api` 9, `checkout_tax_api` 4,
  `order_fulfillment_api` 3 and `todo_api` 1, all passing.
- Two examples fail for reasons unrelated to the engine, with or without
  this change:
  - `cross_border_payment_clearing` needs a server on port 8005;
  - `hybrid_payment_api` has a stale SQLite file (see to-be-done.md).

**Found while testing:** case 030 (`decision_needed`). Python also
compensates the step that failed.

## 2026-10-28: Go examples build and pass again

- **`examples/go/auth_portal_api`:** `BuildApp` now sets
  `AllowClientJobIDs`, as the Rust auth portal does. The test and the robot
  suite tag runs with `X-Job-ID`, which Go has ignored by default since the
  secure defaults (2026-10-09).
- **`go mod tidy`** in `examples/go/{hybrid_payment_api,order_fulfillment_api,todo_api}`
  and `example/go/{ecommerce/checkout-tax-calculator,finance/realtime-fraud-preauth}`.
  Their `go.mod` files predated the engine's database drivers and its Go 1.26
  requirement. Only the `go` line and indirect dependencies changed.
- **Results:** all seven Go example modules build and vet cleanly, and every
  test passes. The two `example/go` modules have no tests.

## 2026-10-28: D5 refined, so declared routes return real values

**Found:** the auth portal example (Go) failed. Its blueprint masks
`access_token`, and with D5 the login route returned `"********"`, so the
client could never authenticate. Rust had the same problem, but its example
test calls the activities directly and missed it.

**Decided:** a declared `api:` route responds with the real values;
everything else stays masked. See D5 in `conformance/decisions.md`.

**Fixed in both engines:**
- The state that execute returns carries the real output in a separate
  field: `RouteOutput` in Go, `route_output` in Rust. It is never
  serialized, stored or published, and `snapshot` clears it.
- The declared-route handler responds from that field.
- A new test in each engine checks that a login route returns the real
  token while the stored job doesn't contain it:
  - Go: `TestDeclaredRouteReturnsMaskedFieldsToTheCaller`;
  - Rust: `test_declared_route_returns_masked_fields_to_the_caller`.

## 2026-10-28: Go engine conforms to D1–D9 (29/29)

These are the Rust changes, ported to `../go/pkg`:

- **`domain/services/condition_evaluator.go`** was rewritten as a port of
  `condition_evaluator.rs`:
  - the same operator list, numeric strings and indexed paths (D3);
  - the same `rule:` parser, with `and`/`or`/`not`/`&&`/`||`/`!`,
    parentheses and the six comparisons (D2);
  - parsed rules and compiled regexes are cached;
  - `ValidateBlueprintConditions` checks every rule, including branches and
    `api:` routes.
- **`adapters/outbound/yaml_repository.go`:** `SaveBlueprint` refuses a
  blueprint whose rule does not parse (D2). No existing blueprint in the
  repository uses `rule:`.
- **`domain/services/pipeline_manager.go`:**
  - a false condition skips the step's activity, loop or `for_each`, and
    leaves a condition trace with `skipped: true` (D1);
  - sync compensations merge their output into the job data through
    `compensate()`, at all three sites (D4);
  - `runSteps` and the same-`job_id` replay return a masked snapshot (D5).
    The REST handler already masked its responses, so HTTP output doesn't
    change.
- **`domain/services/saga_manager.go`:** `RunCompensations` returns the merged
  output. `ExecuteCompensations` delegates to it.
- **`domain/services/condition_evaluator_test.go`:** the five Rust evaluator
  tests, ported.

**Results:**
- Conformance: Go 29/29, Rust 29/29, Python 17/29.
- `go test ./...`: all pass.
- `go vet`: clean.

## 2026-10-26: database connects can no longer hang the engine

**Found:** a server that accepts TCP and then stalls in the handshake
blocked startup for minutes. Postgres took up to 259 s and MySQL 149 s,
because the 5 s driver timeouts only cover opening the socket. This happened
here because Docker's port proxy accepts connections at once while the
containers are starved, but any overloaded database does the same.

**Fixed in `../rust/src/adapters/outbound/sql_backend.rs`:**
- `within()` runs a blocking connect on its own thread with a hard deadline.
  It is used for every Postgres pool connect and for the MySQL initial
  connect.
- MySQL now uses `try_get_conn` (`get_conn` retries forever), plus 30 s
  read/write timeouts for later queries.
- SQL Server's tokio timeout now covers TLS and login, not just TCP.

**Result:** every stalled connect falls back to memory after 5.0 s.

## 2026-10-26: Rust engine conforms to D1–D9 (29/29)

Changes in `../rust`:

- **`condition_evaluator.rs`** was rewritten:
  - **Operators.** The shared operator list (D3) is ported from the Temporal
    Go engine's `operators.go`:
    - long names and aliases;
    - numeric strings compared as numbers;
    - `in` with lists or comma-separated strings;
    - `contains` on lists;
    - `is_null` counts an empty string as null;
    - `is_true`/`is_false` accept `yes`/`no`/`1`/`0`;
    - `is_business_day` and `older_than_days`, with a small RFC 3339 date
      parser;
    - the live-only `starts_with`, `ends_with` and `not_matches`.
  - **Paths.** Field paths accept indexes (`items[0].sku`).
  - **Rules (D2).** `rule:` is now a real expression language: `and`/`&&`,
    `or`/`||`, `not`/`!`, parentheses, `==`, `!=`, `<`, `<=`, `>`, `>=`,
    strings, numbers, `true`/`false`/`null`, and a bare field read as true
    or false. `and` binds tighter than `or`. Parsed rules are cached.
  - **Load-time check.** `validate_blueprint_conditions` refuses a blueprint
    with an unparsable rule. It runs in the repository's `save_blueprint`,
    so every load path checks it.
- **`pipeline_manager.rs`:**
  - **D1.** A false condition skips a step with an activity or loop. It still
    records a `condition` trace with `skipped: true`, so the visualizer shows
    the decision.
  - **D4.** Sync compensations merge their output into the job data. This
    uses the new `SagaManager::run_compensations`.
  - **D5.** Every execute path, including idempotent replays and signal
    resumes, returns the masked snapshot (the stored view) and never the
    working state.
- **Tests:**
  - 5 new unit tests cover the rule parser, invalid rules, indexed paths,
    calendar operators, and the collection and null operators.
  - The conformance case scripts gained `delay_ms`, and case 022 uses it,
    so the "doesn't wait" check is no longer a race.
- **Results:**
  - Conformance: Rust 29/29, Go 21/29, Python 17/29.

## 2026-10-26: phase 0, part 3: open behaviour decided

- Nine open questions were decided and recorded as rules D1–D9 in
  `conformance/decisions.md`. In every case the recommended option was
  chosen:
  - a false condition skips the step;
  - `rule:` gets full expressions and is refused at load if it does not
    parse;
  - there is one condition format shared with the Temporal engines;
  - compensation output is merged into the job data;
  - masking applies everywhere;
  - the same `job_id` replays the first result;
  - async outcomes are recorded;
  - `exceptions` match by type name or message text;
  - `pivot` is kept and documented.
- All 29 cases are now binding; none is marked `decision_needed`. Case 029
  is new: an invalid rule is refused at load. The checker gained
  `load_fails`.
- Results:
  - Go: 21/29.
  - Rust: 21/29.
  - Python: 17/29.

  The failures are the work list in to-be-done.md, under "Make the engines
  conform".

## 2026-10-26: phase 0, part 2: 28 cases, stored state and async

- The runner contract now covers four more things, in all three runners:
  - the **stored** job (as history and the visualizer show it), read back
    after each run;
  - waiting for **async** steps to finish (`wait_async`);
  - **shared engines** across runs (`shared_engine`);
  - the **order** of activity calls (`sequence`).
- The checker gained `fields`, `stored`, `text_absent` and `sequence`, and
  compares object values in traces as subsets.
- New cases 019–028:
  - masking in traces;
  - masking everywhere;
  - the same `job_id` twice;
  - async success and failure;
  - `max_iterations`;
  - `for_each`;
  - the `exceptions` mapping;
  - compensations in reverse order;
  - `pivot`.
- Results. Documented behaviour (16 cases):
  - Go: 16/16.
  - Rust: 16/16.
  - Python: 14/16. Retries are not applied, as the docs say.
- 12 cases need a decision. See "Needs a decision" in
  `conformance/results/report.md` and the list in to-be-done.md.

## 2026-10-26: phase 0, part 1: conformance suite running on Go, Rust and Python

- `conformance/` holds the case format (see its README), 18 cases, a runner
  for each of Go, Rust and Python, `check.py`, and `run.sh`. One command runs
  everything and writes `results/report.md`.
- Areas covered:
  - sequential steps and data merging;
  - condition gating and branches (`field`/`operator`/`value`);
  - `conditions` groups with `all` and `any`;
  - `rule:` strings;
  - operators;
  - retries, both succeeding after retries and running out;
  - the default retry policy;
  - saga compensation;
  - `settle`, `terminate` and `jump_to`;
  - loops;
  - unknown activities.
- Cases the docs define (12):
  - Go: 12/12.
  - Rust: 12/12.
  - Python: 10/12. Retries are not applied, which matches the docs:
    `retry_policy` is listed as "Go only".
- Undocumented behaviour (6 cases, marked `decision_needed`) where the
  engines disagree:
  - Should a `condition` skip the step's own activity? Python skips it; Go
    and Rust run it.
  - `rule:` expressions with `or` and `>=`: only Python supports them.
  - Is compensation output merged into the job data? Python merges it; Go and
    Rust discard it.
  - The Temporal engines' condition format (`branching_step`, `conditions`,
    `then`/`else`, long operator names) is half-supported by Go and Rust, and
    not at all by Python.
- Bug found and fixed in the Rust engine: `matches`/`regex` used a
  hand-written matcher with no character classes, escapes or groups, so most
  real patterns never matched (`^[a-z]+@example\.com$`, for example). It now
  uses the `regex` crate (RE2 semantics, like Go's `regexp`) with a cache of
  compiled patterns. Rust tests: 49/49 (`--no-default-features`).

## 2026-10-26: core workspace scaffolded

- Created `core/` as its own Cargo workspace, with two crates:
  - `crates/octopus-core`: an empty library holding `VERSION` and
    `CONTRACT_VERSION` (0).
  - `crates/octopus-ffi`: builds as cdylib, staticlib and rlib. It exports
    `octopus_core_version`, `octopus_contract_version` and `octopus_buf_free`,
    and establishes the `OctopusBuf` ownership rule. One test covers the
    buffer round trip.
- Wrote `plan.md`, which covers:
  - the architecture;
  - the core/host split;
  - the FFI contract;
  - the decisions;
  - the phases;
  - the risks.

## 2026-10-26: decisions taken

- A Rust core with host languages at the edges. The core owns engine
  semantics; each SDK owns HTTP and activity code.
- A C ABI that passes JSON at step granularity.
- Temporal is an optional adapter behind `IAsyncActivityDispatcher`. The core
  owns the cross-language contract, and Go and Java may keep their native
  Temporal SDKs.
- The visualizer's diagram compiler and frontend go into the core. The graph
  JSON schema is versioned and covered by golden tests.
- Go's binding is decided last, from measurements.
- The conformance suite is built before any extraction.

## 2026-10-26: Rust live engine (`../rust`) brought up to the Go and Python engines

This is the engine the core will be extracted from (phase 1).

- **HTTP hardening:**
  - limits: 32 MiB body, 64 KiB request head, 100 headers, 30 s read timeout;
  - responses: 413 / 414 / 431 / 400;
  - 6 tests at the TCP level.
- **Real state stores**, using Go's tables (`execution_states`, `step_traces`)
  and Go's Redis keys:
  - Redis: pooled connections, `SCAN` + `MGET`, events relayed between
    instances over pub/sub;
  - Postgres, MySQL, SQLite (WAL) and SQL Server (tiberius);
  - each save is one transaction, connections are pooled, list queries are
    batched;
  - if the database is unreachable, the engine falls back to memory with a
    rate-limited warning.
- **A real Temporal dispatcher and worker** (`temporal` feature, needs `protoc`):
  - workflow `IOctopusWorkflow`;
  - activity names are chosen at runtime;
  - the step's retry policy is mapped to Temporal's retry policy;
  - completion hooks;
  - fallback to in-process execution.
- **A real Redis response cache** in `RedisCacheMiddleware`, backing off when
  Redis is down.
- **Verified against real servers:**
  - Redis, Postgres, MySQL and SQLite;
  - the in-memory fallback when the database is down;
  - Temporal end to end (`temporal server start-dev`).
- **Test results:**
  - default build: 50 passed, 0 failed;
  - `--features temporal`: all passed;
  - `--no-default-features`: 49 passed, 0 failed;
  - examples: all passed;
  - `cargo fmt`: clean.
