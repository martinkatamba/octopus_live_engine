# To be done

Open work, in order. Phases are described in [plan.md](plan.md). Move each item
to [done.md](done.md) when it is finished.

## Carried over from the Rust engine (`../rust`)

- [x] Verify the SQL Server store against a live server (2026-11-29, see
      done.md): SQL Server 2022 passes the round trip and the shared-instance
      check.
- [x] Decide on the 15 clippy style lints in older code (2026-11-29, see
      done.md): 6 fixed, 9 allowed with the reason, and CI fails on any new
      one.
- [x] CI doesn't run `octopus-core`'s own tests (2026-11-30, see done.md):
      the `ffi` workflow's `check` runs them on Linux, macOS and Windows.
- [x] Add a Rust column to the SDK-differences table in
      `octopus_workflow_docs/docs/09-live-engine/overview.md` (2026-11-30,
      see done.md): the table has a Rust column, and the .NET and Python
      columns describe the core they now run on.
- [x] Sending a completed job's `job_id` again made `/execute` answer only
      `{"job_id": ...}` (2026-11-30, see done.md): the replay keeps the
      job's data now, in the core, Go and the Python engine.
- [x] Parity gap with Python: there is no equivalent of
      `temporal_replicator.py` (2026-11-30, see done.md): D13 already
      decided it isn't needed. (The DuckDB store was added on 2026-10-30.)
- [x] Postgres queries have no client-side timeout (2026-11-30, see
      done.md): the store runs on the async driver, and gives up on a round
      trip after 35 s; the server also cancels a statement after 30 s.
- [x] SQL Server queries have no timeout either (2026-11-30, see done.md):
      the client gives up on a round trip after 35 s, and lock waits fail
      on the server after 30 s.
- [ ] The conformance runner contract can't express declared routes, so the
      D5 route rule is only covered by each engine's own test. Add it once
      the runner contract covers HTTP.

## Phase 0: conformance suite

Parts 1–3 are done; see [done.md](done.md). What is left:

- [ ] **Make the engines conform** to [conformance/decisions.md](conformance/decisions.md)
      (D1–D9 decided 2026-10-26, D10 on 2026-10-28). Failing cases as of 2026-10-26:
  - [x] Rust: 29/29 (see done.md).
  - [x] Go: 29/29 (see done.md).
  - [x] Python: 29/29 (see done.md).
  - [x] .NET: 40/40 on the core (its runner, 2026-11-27, see below; the
        SDK has had no engine of its own since 2.0.0).
  - [x] Java: 41/41 (its runner, 2026-12-13, with #93–#98), and gated:
        `run.sh` no longer passes `--report-only java`, so the
        `conformance` workflow fails on a Java case as on any other. The
        cases that failed, by cause:
        - [x] Retries and timeouts (006, 007, 034): fixed for 2.3.0
          (prepared 2026-12-12). `PipelineManager.runActivity` is a port of
          Go's: `retry_policy` (`max_attempts`, `initial_interval_ms`,
          `backoff_coefficient`, `maximum_interval_ms`; a 4xx error isn't
          retried) for sync steps and loop items, and `timeout_seconds`
          bounding each attempt with `ActivityTimeout` (504, D17). The
          default timeout is no limit (it was 30, shown but never applied).
          Traces record `attempts`, and a failed job keeps an
          `OctopusMiddlewareException`'s status and type unless an
          `exceptions` entry maps it. `RetriesTimeoutsTest` covers it.
        - [x] Conditions (004, 005, 015, 016, 029, 037): fixed in 2.2.0
          (#78, published 2026-12-12). `ConditionEvaluator` is a port of
          Go's: the `rule:` parser (D2, refused at load), the operator list
          with its aliases (D3), `[i]` paths, step-level `then`/`else`, and
          condition traces (D20).
        - [x] Async steps (022, 023, D7): fixed for 4.0.0 (prepared
          2026-12-13). A port of Go's: `IAsyncActivityDispatcher` gains a
          default `setCompletionHook`, which the in-memory dispatcher and
          the Temporal one (its local fallback, or the workflow's result)
          call when an activity finishes. `PipelineManager` records the
          outcome by job and step (the last 2000), applies it in
          `snapshot` so the running job's saves keep it, and saves the
          stored job again. The HTTP server's save after the run goes
          through `LiveEngine.saveExecutionState`, under the same lock, so
          it can't write `ASYNC_DISPATCHED` back. `AsyncStepsTest` covers
          it.
        - [x] `POST /initiate` saved the job it returns after the run had
          started in the background, overwriting the run's own saves
          (found 2026-12-13; fixed for 4.0.0). The new
          `initiateAsync(workflow, payload, route, method, clientHost)`
          saves the job once, with where it came from, before the run
          starts, and the run records the same. `initiateAsync` without a
          `job_id` also ran the job under an ID of its own, so the
          returned one stayed `RUNNING`; the run now uses the returned ID.
          `InitiateTest` covers both.
        - [x] An async step got all the job's data, masked fields
          included, and `input` was ignored (found 2026-12-13; fixed for
          4.0.0). A port of Go's `asyncPayload`: with `input`, only those
          fields plus `job_id`; without it, everything but the fields
          masked anywhere in the blueprint (also as `_injected_<field>`).
          Java also masks such fields deeper in the data, which Go passes
          through. `AsyncPayloadTest` covers it.
        - [x] Sagas (014, D4; 028, D9): fixed for 4.0.0 (prepared
          2026-12-13). Ports of Go's: `SagaManager.runCompensations`
          collects the compensations' output, which the sync paths (a
          failed step, `compensate: true`) merge into the job data; with
          `compensation_mode: async` it isn't merged (the open detail of D4
          below). `pivot: true` clears the pending compensations once the
          step has run and adds a `<step>.pivot` trace; as in Go, a loop
          step's `pivot` isn't read. `SagaTest` covers it.
        - [x] `ApiKeyMiddlewareTest.onlyConfiguredKeysPass` failed once in a
          full `mvn test` (400 where it wants 401) and passed on its own
          and on the next full run (found 2026-12-13). Neither the engine
          nor the middleware answers 400 there, so another process had the
          port: the tests found a free port, closed it, then bound it, and
          bound `0.0.0.0` while connecting to `localhost`, which can be
          `::1`. Fixed: `startServer(0)` binds a free port with no gap,
          `LiveEngine.getServerPort()` gives it, and the 8 server tests use
          both and connect to `127.0.0.1` (`LiveEngineTest` used the fixed
          port 19188).
        - [x] Masking (020): fixed for the next release (prepared
          2026-12-13; 4.0.0, since the returned state changes). A port of
          Go's: the running job keeps the real values, which activities
          get; every save and `workflow_*` event takes a `snapshot` masked
          with `WorkflowBlueprint.allMaskFields()` (every field masked
          anywhere in the blueprint, step-level ones in branches and
          routes included). `executeSync` returns the masked view plus
          `getRouteOutput()`, the real output, never serialized, which a
          declared route answers with. Up to 3.0.0 only traces were masked.
          `MaskingTest` covers it, over HTTP too; the auth portal example
          reads its token from `getRouteOutput()`.
        - [x] `exceptions` base types (031, D14): fixed for 4.0.0
          (prepared 2026-12-13). An entry matches the simple name of the
          error's class or any superclass below `Throwable`, and of each
          cause it wraps (a failed loop item's error); D8's substring
          matching still applies to the error's own type and message, not
          to its bases. `ExceptionMatchingTest` covers it.
        - [x] Job IDs (033, D16): fixed for 4.0.0 (prepared 2026-12-13).
          `JobIds.newJobId()` gives `job_` and a version 4 UUID everywhere
          Java made one: the engine (32 hex digits before), the HTTP
          server, a middleware failure's audit activity (`job_<millis>`)
          and `CorrelationIdMiddleware` (`req_<millis>_<hex>`, which became
          the job's ID over HTTP). A body `job_id` now ranks above the
          middleware's generated ID, and `X-Job-ID` is the job's ID (the
          post-middlewares wrote the correlation ID over it). `JobIdTest`
          covers it.
        - [x] Java refused a middleware given as a bare name
          (`- CorrelationIdMiddleware`), which blueprint-reference shows:
          the blueprint was skipped at load, so its routes answered 404
          (found 2026-12-13; fixed for 4.0.0). `MiddlewareConfig.named`, a
          string creator, reads it with the defaults.
          `BareMiddlewareNameTest` covers both forms in one list.
        - [x] Visualizer default route (035, D18): fixed for 4.0.0
          (prepared 2026-12-13). With no job, route or method named,
          `VisualizerService` draws the first declared route that has
          steps; with none, the top-level steps. A named job that ran the
          top-level steps is still drawn with them.
          `VisualizerDefaultRouteTest` covers it.
- [x] Python's `relational_store.py` and the core's relational store add
      the columns a database created before them lacks (2026-11-26, see
      done.md).
- [x] The Go, .NET and Java stores have no column migrations either
      (2026-11-30, see done.md): each adds the missing columns when it opens
      a database. Testing them found that Go's and .NET's SQL Server stores
      had never worked; they do now.
- [x] Go on SQL Server's default self-signed certificate: Go 1.23 and later
      refuse it ("x509: negative serial number"), even with
      `TrustServerCertificate=True`. An app has to set
      `GODEBUG=x509negativeserial=1` (or `//go:debug` in its main package),
      or give the server a proper certificate. Documented in the Go README
      for `go/v1.1.0` (2026-12-06). Not tried: a driver setting that avoids
      it.
- [ ] Java's `createDataSource` doesn't read SQL Server's ADO strings
      (`Server=host,1433;Database=...`), which the other SDKs accept; it
      takes `sqlserver://` URLs and JDBC URLs only.
- [x] Go and Java have no SQLite store: `persistence: {store: sqlite}`
      quietly keeps jobs in memory. Go's factory builds the store with no
      database (`NewRelationalStateStore(nil, ...)`, and go.mod has no SQLite
      driver); Java's `createDataSource` has no SQLite branch and returns
      null. Add the stores, or refuse `store: sqlite` loudly. Their READMEs
      say so for now (2026-12-01).
      - [x] Java refuses `store: sqlite` from 2.0.0 (prepared 2026-12-05).
      - [x] Go has a SQLite store from `go/v1.1.0` (prepared 2026-12-06),
            on `modernc.org/sqlite` (pure Go, no cgo).
- [x] Java serves the tooling routes (visualizer, job history, status,
      timeline, diagrams, docs) to anyone, and doesn't check the key given to
      `new LiveEngine(apiKey)` on any route. Done 2026-12-01: `EngineOptions`
      (tooling local-only by default, `API_KEY`, `OPEN`, `DISABLED`, an
      authorizer, trusted proxies), the engine key on `/execute`, `/initiate`
      and declared routes, and `?domain=` no longer reflected into the
      visualizer page.
- [ ] Python runs plain (non-async) activities on the event-loop thread, so a
      slow one blocks every other request. Consider `asyncio.to_thread`.
- [ ] Open detail of D4: with `compensation_mode: async`, compensations run
      after the run has returned, so their output can't be merged into the
      returned state. Decided 2026-12-14 (D4): merge it into the stored job
      when they finish. To implement in every engine.
  - [x] The core (prepared 2026-12-17, for its next release): each
        background compensation reports its outcome to the pipeline, which
        records it in the stored job, as a background step's is (D7). Its
        `<step>.compensation` trace goes from `DISPATCHED` to `COMPENSATED`
        with its output, or `FAILED` with the error, and the output is
        merged into the stored job's data, masked (where two set the same
        key, the older step's wins, as in sync mode). The state a request returns stays as it was, even when
        a compensation finishes first. Both paths report: the dispatcher's
        (in memory by default, Temporal in hybrid mode; still dispatched as
        `saga_<step>`) and the background worker used without one. The
        diagram marks such a compensation `compensation_async`, and the
        inspector says it ran in the background. The `DISPATCHED` trace's
        `started_at` is now taken before dispatching; it was taken after,
        so a fast compensation could finish before it started (about one
        run in 80 of the new test). Tests (`engine.rs`): the
        stored job's traces, data and diagram with and without a
        dispatcher; masking of the merged output.
  - [ ] Go, Java and the Python engine (none records it today), and a
        conformance case once the runner can wait for a stored job (see
        "More cases": `compensation_mode: async`).
- [ ] Open detail of D3: an unknown operator name is false in the live
      engines. The Temporal engines fall back to `equals` instead. Decided
      2026-12-14 (D3): refuse unknown operators at load, like D2. To
      implement in every engine, with a conformance case.
- [ ] Audit of the other SDKs for the bugs fixed in Java for 4.0.0 (done
      2026-12-13). The published Go v1.2.0, Rust 1.2.0, .NET 2.1.0 and
      Python 3.0.0 (on the core, and on its own engine) each served one
      probe blueprint, with the same requests sent to each. Most of what it
      found is at the HTTP level, which the conformance runner doesn't reach
      (see the runner contract above).
      - [x] .NET: a middleware listed by bare name (`- CorrelationIdMiddleware`)
            stops the app at load: "Exception during deserialization". Go,
            Rust and Python load it. Java does from 4.0.0. Fixed for the
            next .NET release (2026-12-13): `MiddlewaresYamlConverter` reads a bare name
            as `name:` with the defaults; `BareMiddlewareNameTests`.
      - [x] Python (both engines) and .NET: a job started over HTTP without
            a `job_id` gets `job_<millis>_<hex>`, not D16's `job_` and a v4
            UUID. The HTTP layer makes the ID, so case 033 still passes. Go
            and Rust follow D16 over HTTP too. Java does from 4.0.0. Fixed
            for the next Python and .NET releases (2026-12-13): Python's
            `new_job_id()` and .NET's `JobIds.NewJobId()`, also for .NET's
            middleware audit activities; `test_job_ids.py`, `JobIdTests`.
      - [x] Python (both engines): a step's `input` is dropped at load
            (`WorkflowStep` has no such field), so a background step gets
            all the job's data. Fixed for the next Python release
            (2026-12-13): `WorkflowStep.input`, read at load and passed to
            the core.
      - [x] Python engine only: a background step also gets the masked
            fields (`password` reached the activity). On the core it doesn't.
            Fixed with the above: `_async_payload`, a port of the core's.
            `test_async_payload.py` covers both, on both engines.
      - [x] Python engine only: `initiate_async` without a `job_id` returns
            a job that stays `RUNNING`, because the run makes an ID of its
            own. Over HTTP the handler sets the ID first, so `/initiate` is
            fine. On the core it is fine. Fixed for the next Python release
            (2026-12-13), as in the core. Fixing it found that the job it
            returned, and stored until the run's first save, wasn't masked
            (`password` came back as sent); it is now. `test_initiate.py`.
      - [x] Decide, then align: a masked field nested in the data
            (`profile.password`) reaches a background step in the core
            (Rust, .NET, Python on the core), Go and Python. Java 4.0.0
            masks it. blueprint-reference says such a step gets "all the
            data except masked fields", and masking applies "at any depth",
            which reads like Java's behaviour. Decided 2026-12-13: mask it
            (D25). The core, Go and the Python engine do from their next
            releases; tests in each (`async_payload_test.rs`,
            `async_payload_test.go`, `test_async_payload.py`).
      - [x] Decide, then align: a job started by `POST /initiate` has an
            empty `route` and `method` in the core, Go and Python. Java
            4.0.0 records them, as a declared route's job does everywhere.
            Decided 2026-12-13: record them, and the client (D26). The core
            has `initiate_async_from` (C ABI `octopus_initiate_async_from`,
            Python `initiate_async(..., route=, method=)`), Go
            `InitiateAsyncFrom`, .NET `InitiateFromAsync`; every SDK's
            `/initiate` passes its path and method, and Go, Rust and .NET now
            pass the client IP as their `/execute` does. Tests in each.
      - [x] Go and Rust: `POST /initiate` skipped the injection step their
            `/execute` runs (found 2026-12-13). A client could send
            `_injected_<key>` fields and they reached the activities, and what
            auth middleware sets (the authenticated user) wasn't applied, so
            the client's own `user_id` stood. Shown in Go by a test: on
            `/execute` the activity saw `user_id=alice` from the middleware;
            on `/initiate`, `user_id=mallory` and `_injected_role=admin` from
            the body. Rust's handler had no `extract_injections` call either.
            Python and .NET ran their own injection step on `/initiate`,
            though that step was wrong too (next item). Fixed (#112): both
            handlers now run it, as `/execute` does; declared routes already
            did. `initiate_injection_test` in each fails without the fix.
      - [x] Python, .NET and Java: the injection step itself is weaker than
            the core's `apply_injections` (found 2026-12-14, preparing Java
            4.0.0; the audit had only compared `/initiate` with `/execute`).
            The same forged request (`user_id=mallory`, `_injected_role`,
            `_injected_user_id`, `_auth_claims`, `client_ip`) was sent to
            `/execute`, `/initiate` and a declared route, with and without a
            middleware injecting `user_id=alice`:
            - [x] Python, both engines, every route: the body's `user_id`
              beat the injected one (`if k not in payload`), so a signed-in
              user could act as another; client `_injected_*` and
              `_auth_claims` reached the activity; `client_ip` and
              `client_host` came from the body, and `X-Forwarded-For` was
              trusted from anyone, against the README. Fixed (prepared
              2026-12-14): `extract_injections` follows `apply_injections`,
              the token's `user_id` / `tenant_id` / `customer_tier` claims
              win unless the mapper set them, and the address comes from
              the tooling guard's `client_ip` (`trusted_proxies`, or the
              core). `test_injections.py`; 12 of its cases fail without the
              fix.
            - [x] .NET (`InjectAuthContext`): the injected user won and the
              address couldn't be set, but client `_injected_*` and
              `_auth_claims` reached the activity on every route, and
              `_injected_<key>` was never set, so a forged
              `_injected_user_id=mallory` sat beside `user_id=alice`. Fixed
              (prepared 2026-12-14): reserved keys are dropped, each
              injection is also set as `_injected_<key>`, and the claims as
              `_auth_claims`. Answers leave them out, as the core's
              `public_data` does: `/execute` (and `?raw=1`), and a declared
              route that falls back to the job data. `InjectionTests`; all 6
              cases fail without the fix.
            - [x] Java (`LiveHttpServer`, `/execute`, `/initiate` and declared
              routes): as .NET, and a body's `client_ip` / `client_host`
              stood (`PipelineManager` reads them for the job's client).
              Fixed (prepared 2026-12-15, 4.0.1): `applyInjections` follows
              the core's `apply_injections` and sets the address from the
              server; answers leave the keys out, `?raw=1` in its traces'
              inputs and outputs too. `InjectionTest`; all 8 cases fail
              without the fix.
            - [x] .NET 3.0.0's `?raw=1` answer still carries them, in the
              step traces' `input_payload` (the injected values and the
              token's claims); its data and the plain answer don't. Found
              2026-12-15 against the published package. Fixed (#128, in 3.1.0):
              `PublicTraces` leaves them out of each trace's input and
              output, as Java's `publicTraces` does. Python's raw view
              leaves trace inputs out.
            - Go, Rust and the core: none of these.
            - The rule is D27 (decided 2026-12-14), so all five follow it.
      - [x] Go, the Rust SDK and the core: `?raw=1` answers with the step
            traces as they are, so each trace's `input_payload` carries
            `_injected_*`, `_auth_claims` and the injected values, as .NET
            3.0.0's did; `data` leaves them out (found 2026-12-16, by reading
            the code; the tests below confirm it). Go: `/execute` and declared routes
            (`rest_handler.go`, `state.Traces`). Rust: `/execute`
            (`rest_handler.rs`, `t.to_value()`). The core: a declared
            route's raw answer (`run_declared_route` in `routes.rs`), which
            the Rust SDK's declared routes, the C ABI's `octopus_call_route`
            and the binding's `octopus_core.fastapi` use; the Python and .NET
            SDKs answer their routes themselves. The fix is .NET's and
            Java's: the traces' inputs and outputs through `public_data`,
            with a test sending a middleware's claims. Then core 0.4.1, Rust
            2.0.1 and Go v1.3.1.
            Fixed (prepared 2026-12-16): the core's new `public_traces`
            copies the traces with each input and output through
            `public_data`, for `run_declared_route` and the Rust SDK's
            `/execute`; Go's `publicTraces` does the same for both its raw
            answers. The job's own traces are untouched, and the guarded
            tooling (the timeline) still shows them whole. Tests send a
            forged body and a middleware's user and claims, and check that
            the activity still gets them: the core's
            `raw_route_answers_leave_injections_out_of_the_traces`, Rust's
            `raw_answer_injection_test.rs` and Go's
            `TestRawAnswersLeaveInjectionsOutOfTheTraces`. Each raw case
            fails without the fix. Conformance stays 41/41 on Go, Rust and
            the core.
      - [x] Python's `/execute` answered with `_injected_*` and
            `_auth_claims` (the token's claims), on both engines; Go, Rust,
            the core and now .NET leave them out. Found 2026-12-14. Fixed
            (prepared 2026-12-14, D27): `/execute`, `?raw=1` and a declared
            route's fallback to the job data leave them out.
            `test_answers_leave_injected_values_out`.
      - [x] The API key in the URL (D28): Go and Rust read `?api_key=` only
            with `AllowAPIKeyInQuery`; Java reads only the header.
            - [x] Python accepted it by default (found 2026-12-14). Fixed
              (prepared 2026-12-14): `X-API-Key` only, unless
              `OctopusLiveEngine(allow_api_key_in_query=True)`, on every
              route and the tooling.
            - [x] .NET passed `allow_api_key_in_query = true` to the core
              (`CoreBackend.cs`), so it accepted the key in the URL on every
              route. Found 2026-12-14. Fixed (prepared 2026-12-15):
              `EngineOptions.AllowApiKeyInQuery`, default off, goes to the
              core; the C# fallback `ApiKeyAuthMiddleware` reads only its
              header, as the core's does. `TheKeyInTheUrlCountsOnlyWhenAllowed`.
      - Not found elsewhere: `/initiate` saving the job again after the run
        starts; a generated correlation ID becoming the job ID, or
        overwriting `X-Job-ID`. In all five, `X-Job-ID` is the job that was
        stored.
- [x] A batch loop had no clean way to hand each item's success or failure
      to later steps (2026-12-11, D22, cases 039 and 040). Activities
      accumulated results by appending to a list in their input
      (`payload["batch_results"].append(...)`), which worked on the Python
      engine only because `dict(state.data)` shares the lists; on the core
      each call gets fresh objects and the append is lost. Others kept a
      per-`job_id` dict in their own code and cleaned it up by hand.
      `loop.collect: <field>` now writes `{total, succeeded: [{index, item,
      output}], failed: [{index, item, error}]}` to the job's data when the
      loop ends, also when a failed item stops it. Job data is already
      job-scoped and stored, so there is no separate accumulator or TTL.
      `<step_id>_results` and the trace (`iterations`, `results`,
      `failures`) are unchanged. In the core, Go, the Python engine and
      Java; Java also adopted D19 (`continue_on_error`, `failures`), and a
      failed loop item now fails a Java job properly (FAILED, saved,
      exception mapping and rollback) instead of escaping `executeSync`.
  - [x] Release it (2026-12-12): core 0.3.0 with `octopus-live-ffi`
        0.3.0 and the Rust SDK 1.2.0 (#68, see the crates below), the
        `octopus-core` wheel 0.3.0 with `octopus-live-wire` 1.4.0 (#69, see
        the Python SDK section), OctopusLiveWire 2.1.0 (#70, see the .NET
        section), `go/v1.2.0` (#71, see Phase 6) and Java 2.1.0 (#72, see
        Phase 5). Each was checked after the release with its hello world,
        outside the repo, from the registry alone.
        `docs/blueprint-reference.md` lists the version each SDK needs.
  - [ ] Add `collect` to the public docs' loop page
        (`octopus_workflow_docs/docs/09-live-engine/`).
- [ ] A loop can't branch per item (found 2026-12-12). A batch that ships
      each order by its own rule (free express from a subtotal of 100,
      else a parcel up to 5 kg, else freight) was written as a loop step
      with a `condition`, `then_steps`/`else_steps` naming the loop's
      `item_variable` (`order.subtotal >= 100`), and no `activity`. Every
      engine runs it without an error and does something else. On
      `octopus-live-wire` 1.4.0, the same on the core and on
      `engine="python"`, three orders give one `HandleHeavyFreight` call
      with no `order`, and no `collect` field:
      - A step's `condition` runs once, before the loop, against the job's
        data (D1: it gates the step's own work). `order` exists only
        inside an iteration, so the rule sees a missing field and is
        false: the loop is skipped, and the `else_steps` run once after
        it, where `order.weight_kg <= 5` is false for the same reason.
      - A loop calls only its own `activity`. Without one, every engine
        (the core, Go, the Python engine, Java) skips each item, so even
        a loop that runs does nothing and `collect` is never written.

      Today the branching goes in a routing activity: the loop's
      `activity` picks the handler per item and returns which one it took
      (`method`), which `collect` then records per item. The visualizer
      shows one step.
  - [ ] Load-time checks, so a blueprint like this fails to load instead
        of running the wrong steps:
        - A `loop` or `for_each` with no `activity` (and, once it exists,
          no `steps`) is refused: it does nothing. No blueprint in the
          repo has one: every loop step in the examples and conformance
          cases has an `activity`, and none has a `condition`.
        - A loop step whose own `condition` or `conditions` names its
          `item_variable` (default `item`), `_item` or `_index` is refused:
          the gate is evaluated before any item, so those are never in
          scope. Refuse (D23). A job field can share the
          variable's name (`order` in the data, `item_variable: order`);
          then the gate reads the job's field, which is legal but almost
          certainly not meant. Steps in the loop step's `then_steps` /
          `else_steps` run after the loop, in the job's scope, so the same
          applies to them; D23 checks the whole branch.
        - Each is a decision (refused keys, like D2), with conformance
          cases, in every engine. Refusing breaks a blueprint that loads
          today, so the SDKs take a minor version at least, as when Java
          2.0.0 refused `allowed_initiator_roles` and `store: sqlite`.
          Decided 2026-12-14 (D23): major.
  - [ ] Design `loop.steps`: a per-item body of ordinary steps, run once
        for each item with `item_variable`, `_item` and `_index` in scope,
        so the branching is in the blueprint and the visualizer:
        ```yaml
        - id: step_ship_each
          loop:
            items_field: orders
            item_variable: order
            continue_on_error: true
            collect: shipped
            steps:
              - id: step_route
                condition:
                  rule: "order.subtotal >= 100"
                  then_steps:
                    - id: step_free_express
                      activity: HandleFreeExpress
                  else_steps:
                    - id: step_weight_gate
                      condition:
                        rule: "order.weight_kg <= 5"
                        then_steps:
                          - id: step_standard_parcel
                            activity: HandleStandardParcel
                        else_steps:
                          - id: step_heavy_freight
                            activity: HandleHeavyFreight
        ```
        A new key, not the step's `condition`: D1 gives that one a
        meaning already, and making it per item would change blueprints
        that use it. Decided 2026-12-14 as
        [D23](conformance/decisions.md#d23-loop-checks-and-loop-bodies):
        `activity` with `steps` is refused; item outputs aren't merged into
        the job's data; `compensation` in the body is refused at first;
        traces nest under the loop's. The points as drafted:
        - `activity` and `steps` together: refuse, or run the activity
          first.
        - An item's scope: a copy of the job's data plus the item, as the
          loop's activity gets now; what a step in the body returns is
          seen by the next step of the same item only.
        - An item's `output` in `collect` and `<step_id>_results`: the
          outputs of the steps it ran, merged in order. Whether that also
          merges into the job's data, as each item's activity output does
          today (the last item wins), or not.
        - An item fails when one of its steps fails (after its
          `retry_policy`); `continue_on_error` then goes on to the next
          item, and `failed[].error` is that step's error. The rest of
          the item's steps don't run.
        - What the body refuses: `jump_to` and `rewind_to_step_index` (out
          of the body), `async: true`, `await_signal`, `settle` and
          `terminate`, `compensate`, `is_output`, and a nested `loop`
          (or allow one level). `compensation` on a body step: one
          compensation per item that ran it, in reverse, when the job
          rolls back; or refuse it at first.
        - Traces: one per body step per item would be 300 for 100 items
          of 3 steps. Either nest them under the loop's trace (`items:
          [{index, steps: [...]}]`), or record only the loop's trace plus
          each item's branch, as `collect` does. Live events: whether
          `step_started` and `step_completed` fire per item.
        - The visualizer: the body drawn inside the loop's node, with the
          branch each item took, or the count per branch.
        - `max_iterations`, `exceptions` and `timeout_seconds`: per item
          or for the whole loop.
        - Conformance cases first (a branch per item, a failed item with
          and without `continue_on_error`, `collect` with branches), then
          the core, Go, the Python engine and Java, as for D22.
- [ ] Waiting for a signal: `await_signal` / `human_step` (found
      2026-12-12). A blueprint that waits for `manager_approval` between
      `RequestExpense` and `PayExpense` was run in each SDK:
      - The core and Go pause with `AWAITING_SIGNAL`, refuse a signal with
        the wrong name, and resume on the right one, with `signal: {name,
        data, by, received_at, timed_out}` in the data.
      - Rust has the signal route, on the core (read, not run).
      - Python 2.0.0, on both engines: `WorkflowStep` has no field for the
        key, so it is dropped when the YAML is parsed. `PayExpense` runs
        without approval and the job is `COMPLETED`. The SDK has no signal
        method or route, though the core's binding has `signal()`.
      - Java 2.3.0: the same with `await_signal` and with `human_step`
        (only the visualizer reads `human_step`). No signal API.
      - .NET: the job pauses (its test checks `AWAITING_SIGNAL`), but there
        is no signal method or route, so it waits forever.
      - `docs/blueprint-reference.md` documents `await_signal` with no
        caveat but Java's, and says Java reads `human_step`.
      - No conformance case covers signals (see "More cases").
  - [x] Stop-gap, before D24 (prepared 2026-12-13): Python and Java
        refuse `await_signal` and `human_step` when the blueprint loads,
        wherever the step is (route steps and branches too), naming D24,
        as they do `allowed_initiator_roles`. Before, both skipped the wait
        without a word.
        - Python: `WorkflowStep` keeps both keys, and
          `WorkflowBlueprint.validate()` refuses them on both engines.
          `test_refused_keys.py` covers it (10 new tests).
        - Java: `WorkflowBlueprint.validate()` refuses them.
          `BlueprintRulesTest` covers it (2 new tests).
        - Breaking for a blueprint that has the key. The docs say Python
          3.0.0 and Java 3.0.0, as Python 2.0.0 was major for refusing
          `allowed_initiator_roles`; minor if it counts as a fix (decide at
          the release). `blueprint-reference.md`, both READMEs and the root
          README say so.
  - [x] Decide D24 (decided 2026-12-14; drafted 2026-12-12 in
        [conformance/decisions.md](conformance/decisions.md#d24-waiting-for-a-signal)):
        - a person's or a webhook's signal;
        - `202` with `status_url` for the paused request, and a lookup
          route;
        - for webhooks: signature checks, correlation, several event names,
          an immediate answer, and duplicate and early deliveries.

        The six open questions are settled there: lookup without a
        verified identity needs the API key; self-approval is refused
        unless `allow_self: true`; early signals are kept for the wait's
        `timeout_seconds` (else an hour); names as drafted; body HMAC and
        `api_key` first; an SDK shipping D24 takes a major version.
  - [x] Runner contract (prepared 2026-12-20): `before` and `then`
        actions on a run (`signal`, `advance_clock_s`, `request`), a run
        that starts with a `request`, `{job_id}`, the `http_*`
        expectations, and `api_key` and `env` on a case; `pending` on a
        case keeps an engine's mismatches out of `--strict` until it
        ships. Cases 042–049 (048 split in two: a webhook without
        `verify`, and an unknown key), pending for every engine but 044 on
        the core, Rust and Go.
        - The core, Rust and Go runners do `signal` and
          `advance_clock_s` (by sleeping: no engine has a clock to move).
          No runner had an HTTP host, so `request` was unsupported
          everywhere (the core and Rust runners send them since D24 in the
          core); the Python, .NET and Java runners record that for a
          run that starts with one. Each SDK wires its host into its runner
          when it implements D24.
        - Found: the core loads the long form of `await_signal` (a map)
          and skips the wait, so the job runs on to `COMPLETED` (045–047).
          Go refuses the long form at parse ("cannot unmarshal !!map into
          string"), so it passes 048 and 049 for the wrong reason; it stays
          pending on them.
  - [x] Core stop-gap for the long form (prepared 2026-12-20): the core
        refuses `await_signal` or `human_step` given as anything but a name
        (a map, a list) when the blueprint loads, wherever the step is
        (branches and route steps too), naming D24. The short form still
        waits. Shipped in core 0.8.0 and Rust 5.0.0. NuGet 6.0.0 was built
        before it (from `4baa924`), so .NET never refused the long form:
        6.0.0 runs past the wait, and 7.0.0 waits. `the_long_form_of_await_signal_is_refused_until_d24`
        covers it. The core and Rust now refuse 045–049 at load; like Go,
        they stay pending on 048 and 049, which D24 must refuse for their
        own reasons.
        - Still to add: a verified caller a runner can present (`roles`,
          `allow_self`), and D5's route rule.
  - [ ] Implement D24, in this order:
        1. The core, which covers Rust, and .NET once it has a `Signal`
           method and route.
        2. Go.
        3. Python on the core, using the binding's `signal()`.
        4. Java.

        Each lifts its stop-gap refusal.
    - [x] The core and Rust (prepared 2026-12-20): the long form is read
          and checked at load (`domain/models/signal.rs`); the paused
          answer, the lookup, the signal and webhook routes are answered
          in `routes.rs` (`run_execute`, `result_answer`, `signal_answer`,
          `webhook_answer`, and `Engine::call_*` for hosts without a
          router); the pipeline keeps early webhook signals and the waits
          already taken (`deliver_webhook`). The Rust host mounts
          `result/`, `signal/` and `webhook/` on them, and `/execute` now
          answers through `run_execute`. The core and Rust runners send
          `request`s, and both come off the pending lists of 042–049.
          What was settled on the way is in decisions.md, "Implemented in
          the core"; one addition to D24: the paused answer carries
          `output` (asked 2026-12-20).
          - Breaking, so majors: core 0.9.0, Rust 6.0.0. The paused answer
            is `202` (was the route's code, `200`); a long form that loaded
            in core 0.7 and was refused by 0.8 loads again; the signal route
            needs the API key when the engine has one (was the tooling
            rule) and a remote caller of a keyless engine gets `401` (was
            `403`).
          - .NET: done below. (It doesn't answer through
            `octopus_call_route`, so it needed the paused answer in the C ABI
            too.)
          - Still open: early signals and taken waits are in memory only;
            the core has no persistent suspension store; auth middlewares
            aren't skipped on webhook routes (documented: exclude them).
    - [x] .NET (prepared 2026-12-21): the C ABI gains
          `octopus_paused_answer`, `octopus_call_result`,
          `octopus_call_signal` and `octopus_call_webhook` (the raw body as
          bytes); the C contract stays version 1, as these are additions.
          The SDK answers `/execute` and declared routes with the core's
          paused answer, mounts `result/`, `signal/` and `webhook/` (each
          after the blueprint's middleware, as its other routes), strips
          `_signal_paths` from answers, and has
          `OctopusLiveEngine.SignalAsync` for code. The caller the core
          sees is the engine key (or, keyless, the tooling rule and
          `ToolingAuthorizer`), `Items["auth_claims"]` and
          `Items["roles"]`. The .NET runner now sends `request`s through
          the SDK's routes on a loopback port and runs `signal` and
          `advance_clock_s` actions, and `dotnet-core` comes off the
          pending lists of 042–049.
          - Breaking, so a major: .NET 7.0.0, on core 0.9.0. A paused
            request answers `202` (was the route's code with the data so
            far).
          - Found on the way: a `condition` on a wait step was ignored.
            The job pauses before anything else on the step (as the step
            order documents) and resumes at the next step, so the
            condition was never checked. Now refused at load, below.
    - [x] A condition on a wait step is refused at load (decided
          2026-12-21, prepared the same day): `condition`, `conditions`,
          `then_steps`, `else_steps` or `branching_step` on an
          `await_signal` or `human_step` step, as for a settle step (D29).
          `validate` in `models.rs`; case 050, pending for Go, Python and
          Java with the rest of D24. Ships in core 0.9.0 with D24.
    - [x] Go (prepared 2026-12-21, #167; released as `go/v1.7.0` the same
          day, tagged on `cdcf05c`): its own engine, so a port of the
          core's D24 with the same answers and messages. The long form is
          read from YAML into `WorkflowStep.SignalWait` (a custom
          `UnmarshalYAML`, so `AwaitSignal` stays a string) and checked at
          load, with the wait-condition refusal and two webhook waits with
          one name; the pipeline keeps early webhook signals and taken
          waits (`services/signals.go`, `DeliverWebhook`) and sets
          `_signal_paths`; the gin host answers paused requests with `202`
          and mounts `result/`, `signal/` and `webhook/`. The Go runner
          sends `request`s through the router in process, and `go` comes
          off the pending lists of 042–050. `tests/d24_signal_test.go`
          covers roles, `allow_self`, the lookup's callers, `_signal_paths`,
          the webhook routes' other answers and the long form's refusals.
          - Changes answers, but Go keeps to v1: `go/v1.7.0`. A paused
            request answers `202` (was the route's code with the data so
            far); the signal route needs the engine key when there is one
            (a `ToolingAuthorizer` no longer counts then), and a caller the
            keyless tooling rule turns away gets `401` (was `403`).
          - Not changed: Go's visualizer, like the core's, labels a wait
            by `await_signal`, so a long-form wait is drawn as a plain step.
    - [x] Python on the core (prepared 2026-12-21, #169; ships in the
          Python D24 release below): the binding
          (`octopus-core` 0.9.0) gains `Engine.paused_answer`,
          `call_result`, `call_signal` and `call_webhook`, each answering
          `(status, headers, body)`. The SDK answers `/execute` and declared
          routes with the core's paused answer, mounts `result/`, `signal/`
          and `webhook/` on the core, strips `_signal_paths`, and has
          `OctopusLiveEngine.signal`. A blueprint that waits is given to the
          core when it loads, so the core checks the wait; the repository
          reads `config_dir` once the engine is chosen. The Python engine
          keeps refusing waits, now saying they need the core. The runner
          gains `--engine core` (`python-core`), sends `request`s through
          the SDK's app in process, and passes 042–050; CI builds the
          binding from the checkout for it. `python` stays pending on
          042–050 (it passes 048–050 only because it refuses every wait).
          `tests/test_d24_signals.py` covers the routes, a signal from code,
          a signed webhook and the load checks.
          - Breaking, so a major: Python 8.0.0, on core 0.9.0. A blueprint
            that waits loads on the core (refused before), and a paused
            request answers `202`.
          - Release: `python/uv.lock` is relocked once `octopus-core` 0.9.0
            is on PyPI.
          - Found on the way: the lookup of a finished `/execute` job
            answers the job's output, which without `is_output` is the
            first step's output, while `/execute` itself answers the whole
            data. The same in every SDK, as the core does it.
  - [ ] Public docs: the signal sections, once D24 is decided.
- [ ] Move each rule into the public docs (`octopus_workflow_docs/docs/09-live-engine/`)
      once engines conform, and update the "Differences between the SDKs"
      table. D14–D21 are in since 2026-11-04 (`overview.md`, "What a job
      records", and the visualizer and middleware pages); `retry_policy`
      is now listed for Python. Still open: the masking and same-`job_id`
      rows, and D13: the docs still describe Python's `mode: hybrid` as
      replicating runs to Temporal after they finish.
- [x] .NET and Java break D1: on a false condition, .NET runs the step's
      activity anyway, and Java does when the step also has branches.
      Found 2026-11-04 while documenting D14–D21; their runners will show
      the rest.
      - [x] Java: fixed for 2.0.0 (prepared 2026-12-05), with tests of both
            branches in `BlueprintRulesTest`.
      - [x] .NET: fixed by running on the core; OctopusLiveWire 2.0.0
            dropped the .NET engine (`296474c`). Its runner passes D1's
            case (002).
- [ ] More cases:
  - [ ] step-level `mask_fields` and `masking` with a custom `mask_value`;
  - [ ] middleware and global `exceptions`, and the global exception handler;
  - [ ] `delay_seconds`, `timeout_seconds`;
  - [ ] `rewind_to_step_index`, `jump_to_step_index`;
  - [ ] `compensation_mode: async`;
  - [ ] `is_output`;
  - [x] `await_signal` / `human_step` with signals: 042–049, written
        2026-12-20, pending until each SDK ships D24;
  - [ ] declared `api:` routes (the runner contract has `request` since
        2026-12-20; the core and Rust runners send requests since D24 in
        the core, but no case covers a declared route yet);
  - [ ] each middleware. The core's `RequestMeta` / `Decision` is the shape
        to add to the runner contract; the core runner can call
        `Engine::middleware_chain()` directly.
- [ ] Store round trips checked against the stored rows and keys. Needs live
      databases; reuse `../rust/tests/state_store_integration_test.rs`.
- [ ] Golden cases for the visualizer graph JSON (`compile_x6_diagram`).
- [x] A runner for Java (2026-12-12): `runners/java/Runner.java`, compiled
      by `run.sh` against the SDK built from `java/`, on its own engine.
      It compiles each scripted `error_type` with the JDK's compiler, since
      Java can't make an exception class at run time without a library.
      23/40, reported only (see "Make the engines conform"). .NET has had
      one since 2026-11-27.
- [x] Run `conformance/run.sh --strict` in CI: the `conformance` workflow
      (2026-11-26, #11).

## Phase 1: extract the core

The extraction is done; see done.md. What is left:

- [x] Move the middleware decisions into the core (2026-10-29, see done.md).
- [x] Add the engine wrapper the FFI needs: `octopus_core::Engine`
      (2026-10-29, see done.md).
- [ ] Decide whether `regex` should stay the core's only required dependency,
      or move behind a feature.

## Phase 2: FFI and Python spike (go/no-go)

Done on 2026-10-29; results and recommendation in
[phase-2-results.md](phase-2-results.md).

- [x] Implement the contract from `plan.md` in `octopus-ffi`: `catch_unwind`
      on every export, `octopus_last_error`, the activity callback trampoline.
- [x] Generate `include/octopus.h` with cbindgen. `scripts/check-ffi.sh`
      verifies it and runs a C program against it.
  - [x] Run `scripts/check-ffi.sh` in CI (`.github/workflows/ffi.yml`,
        2026-11-17).
- [x] PyO3 binding that releases the GIL during runs and takes it back for
      each activity call (`bindings/python`).
- [x] Run `order_fulfillment_api` on the core.
- [x] Benchmark against pure Python and write up the numbers.
- [x] **Decide go/no-go.** Go, decided 2026-10-29.

## Before phase 3: the core's per-step cost

Done on 2026-10-29 (done.md). Measured in pure Rust
(`cargo run --release -p octopus-live-core --example bench_order`), a 100-item
order went from 508 ms to 1.85 ms. Through Python the core is now faster
than the Python engine on every workload.

- [x] Stop copying the whole job: `ValueMap` is copy-on-write, so traces,
      snapshots and stored states share the job's data.
- [x] Build a live event only when someone can receive it.
- [x] Reuse threads for async steps (`workers.rs`, a cached pool).
- [x] Open `/dev/urandom` once per process for job IDs.
- [x] Rerun `bindings/python/bench/bench.py` with 50- and 100-item orders,
      8 orders in flight, and SQLite against SQLite.

What is left grows with the payload at the boundary, not in the core:

- [x] Convert each shared map once at the PyO3 boundary (2026-10-29,
      done.md). A 100-item order went from 73 ms to 42 ms (3.7× faster than
      the Python engine).
- [ ] What remains is copying each activity's whole payload into Python and
      back. The Python engine passes its own dicts, which lets an activity
      change the engine's state; the copy is what keeps the core safe.
      Going further changes the API, so it needs a decision:
      - a read-only mapping instead of a dict;
      - or reusing unchanged dicts across calls, watched with
        `PyDict_AddWatcher`. That needs Python ≥ 3.12, and lists can't be
        watched.
- [x] The C ABI writes a shared map out again each time it appears in the
      JSON, so at 100 items it was no faster than the Python engine (154 ms).
      The functions that write a state now take `flags`;
      `OCTOPUS_STATE_NO_TRACE_PAYLOADS` leaves the trace payloads out
      (2026-11-17, see done.md).
- [ ] What the C ABI still copies grows with the job: each activity gets
      the job's whole data as JSON. Hosts that parse it (the .NET and Java
      JSON readers) pay for that; measure once the .NET binding exists.
- [ ] Repeat on a quiet machine. These numbers were taken at load 8 → 5.
- [ ] Arrays are still copied element by element (`Value::Array(Vec)`).
      Make them copy-on-write too if a profile shows it.

## Phase 3: Python SDK on the core

Started 2026-10-29. Since 2026-10-30 `octopus_live` runs on the core by
default whenever `octopus_core` is installed; `engine="python"` or
`OCTOPUS_LIVE_ENGINE=python` picks the Python engine. Done so far is in
done.md.

- [x] **Step 1: the engine.** The core runs the steps, keeps the jobs and
      publishes the events (`octopus_live/core_backend.py`). The same tests
      pass on both engines:
      - the SDK's 60;
      - the example tests;
      - the robot suites;
      - the two outer examples that use `octopus_live`.
- [x] **Step 2: hand the rest to the core** (D11–D13; see done.md).
      Middlewares, the visualizer and hybrid mode run on the core.
- [x] **Fallbacks to Python** removed (2026-10-30, see done.md): a Python
      `IStateStore` object, TLS DSNs and customised built-in middlewares
      run on the core, and DuckDB does in a build with `--features duckdb`.
      What is left:
      - [ ] MySQL `ssl-mode=PREFERRED` (the mysql client's default)
            connects without TLS. The `mysql` crate can't try TLS and fall
            back; libpq-style `sslmode=prefer` on Postgres does.
      - [ ] A Python `IStateStore` called on the event loop's own thread
            runs its coroutines on a private loop. An `asyncio.Lock` (or
            similar) shared with the server loop could then bind to the
            wrong loop. The SDK moves the core calls that save off the loop,
            so this needs a store used from a plain (non-async) activity.
      - [ ] DuckDB is opt-in (`--features duckdb`), so the default wheel
            still runs `store: duckdb` on the Python engine. Revisit
            before phase 7 deletes that engine: a separate wheel with
            DuckDB, or a lighter DuckDB build.
      - [ ] Verify TLS against real servers. The tests use small fake
            Postgres and MySQL servers; the Docker databases have no TLS
            set up.
- [x] **Differences decided** (2026-10-31, D14–D18 in
      `conformance/decisions.md`, cases 031–035; see done.md). Exception
      base classes, live event payloads, job IDs, `timeout_seconds` and the
      visualizer's default route now behave the same on every engine;
      hybrid replication stays dropped (D13, confirmed).
- [x] **Wheels:** built, tested and published by
      `.github/workflows/python-wheels.yml` (2026-11-06, see done.md).
- [x] **Licence:** MIT (2026-11-04). `LICENSE` at the root and in each
      published package; PyPI (PEP 639), crates.io, NuGet and Maven
      metadata; the wheel ships `THIRD_PARTY_LICENSES.txt`, kept current
      by `scripts/third_party_licenses.py` and checked in CI. Before the
      first release:
      - [x] The Go module path is now
            `github.com/martinkatamba/octopus_live_engine/go`, matching the
            repository (2026-11-04), in the engine, its examples, the
            conformance runner, the CLI's scaffolder and the parent repo's
            Go examples. Release it with a `go/vX.Y.Z` tag: the module is in
            a subdirectory.
      - [x] The Rust path dependencies carry a version
            (`octopus-core = 0.1.0`), and the crate has its own README.
            On crates.io `octopus-core` belongs to another project, so the
            crates publish as `octopus-live-core` and `octopus-live-ffi`
            (2026-11-05); folders, `use octopus_core` and feature names are
            unchanged. Publish `octopus-live-core` first, then
            `octopus-live-ffi` and `octopus_live_engine`.
      - [ ] Note, nothing to change today: the Java SDK depends on
            `mysql-connector-j` (GPLv2 with the Universal FOSS Exception).
            Users fetch it themselves and the exception covers MIT projects,
            but check before bundling it in a fat jar.
- [x] **Dev setup:** `python/.venv` installs the published wheel
      (2026-11-17, see done.md).
      - [ ] The parent repository's `.venv` (Python 3.10) still has a
            `_octopus_core_dev.pth`, which loads an old build of the core
            (contract version 0) that the SDK refuses, so it falls back to
            the Python engine. The browser suites no longer use it
            (2026-11-26).
- [x] Make the core the default when `octopus_core` is installed.
- [x] The SDK's startup and shutdown hooks use a `lifespan` handler, not
      `@app.on_event` (2026-11-17, see done.md).
- [x] `octopus-core` is a dependency on the platforms it has wheels for
      (2026-11-17, see done.md).
      - [x] `octopus-live-engine` 1.1.0 published (2026-11-27), but from
            the commit before the release, so it pins `octopus-core==0.1.0`
            (see done.md).
      - [x] `octopus-core` 0.1.1 and `octopus-live-engine` 1.1.1, which
            pins it, published from `852b321` (2026-11-27, see done.md);
            `uv.lock` relocked and `python/.venv` updated.
- [x] Publish the SDK as `octopus-live-wire` 1.3.0, and `octopus-live-engine`
      1.3.0, which only requires it (published 2026-11-29 from `4504fcb`).
- [x] Publish `octopus-core` 0.2.0 and `octopus-live-wire` 1.3.1, which pins
      it (published 2026-12-05 from `dea8785`). PyPI had `octopus-core` 0.1.1
      (2026-11-27), without the core fixes Rust and .NET got in core 0.2.0:
      - The wheel is core 0.2.0: a repeated `job_id` answers with the
        first run's data, not an empty result (the Python engine had the
        same bug, fixed in `c2727b6`); Postgres and SQL Server calls time
        out even when the server hangs; a failed job says how it failed,
        and both rollbacks reach the dispatcher.
      - The SDK pins `opentelemetry-api<1.46`: with 1.46.0 (2026-12-04),
        FastAPI 0.165's request telemetry raises a TypeError on every
        request (#57).
      - The binding's Python API is unchanged, and so is the SDK's.
        `octopus-live-engine` stays at 1.3.0: it requires
        `octopus-live-wire>=1.3.0`, so it installs 1.3.1.

      Published by `python-wheels` with `publish` on `main`: the `pypi`
      deployment (the core's 7 wheels), then `pypi-wire` (the SDK).
      Installed from PyPI in a new environment, the hello world passes on
      both engines, and `pip install octopus-live-engine` gets 1.3.1 and
      core 0.2.0. `uv.lock` relocked (only these two and
      `opentelemetry-api` changed). A run on `bbd0a46` earlier that day
      uploaded nothing: `main` had no new versions yet, and `publish-sdk`
      stopped, as it should.
- [x] Publish `octopus-core` 0.3.0 and `octopus-live-wire` 1.4.0, which pins
      it (published 2026-12-12 from `07df009`).
      - The wheel is core 0.3.0: `loop.collect` (D22) puts each loop item's
        outcome in a data field, `{total, succeeded: [{index, item,
        output}], failed: [{index, item, error}]}`, also when a failed item
        stops the loop. The binding's Python API is unchanged.
      - The SDK goes to 1.4.0, not 1.3.2: its Python engine gains `collect`
        too (#67), so it works on both engines. It pins
        `octopus-core==0.3.0`, both as the platform dependency and in the
        `core` extra. No other API change.
      - `octopus-live-engine` (the old name) stays at 1.3.0: it requires
        `octopus-live-wire>=1.3.0`, so it installs 1.4.0.

      Published by `python-wheels` with `publish` on `main`: the `pypi`
      deployment (the core's 7 wheels), then `pypi-wire` (the SDK), then
      the old name, which was already there and uploaded nothing.
      Installed from PyPI in a new environment, the hello world answers
      its three README requests (200, 200, `{}` with a 400) and serves the
      visualizer on both engines; the conformance cases pass 40/40 on that
      install's core, `collect` included. `pip install octopus-live-engine`
      gets 1.4.0 and core 0.3.0. `uv.lock` relocked (only these two
      changed).
- [ ] Python engine only: `sqlite_path=` (or `redis_url=`) without
      `state_store=` keeps jobs in memory; the core infers the store.
- [x] Decide what the Python SDK does with `allowed_initiator_roles`
      (found 2026-12-12). Decided: refuse it, for 2.0.0 (prepared
      2026-12-12). `WorkflowBlueprint.validate()` refuses it (and
      `allowed_roles`) in `YamlBlueprintRepository.save`, on both engines;
      the router's header check and `blueprint_to_raw`'s pop are gone.
      `test_refused_keys.py` covers both engines, and conformance case 041
      checks every engine refuses it. Released in 2.0.0, below. Every other SDK refuses it when the blueprint
      loads: the core (so .NET and Rust), Go, and Java from 2.0.0. Python
      accepts it, and its check doesn't restrict who can call.
      - What it does: `blueprint_to_raw` drops the key before the core
        sees it (the core would refuse the blueprint), and `rest_router.py`
        checks it on `/execute` only, against the caller's own
        `X-User-Roles` header. Tested on `octopus-live-wire` 1.4.0 from
        PyPI with `allowed_initiator_roles: [admin]`, the same on the core
        and on `engine="python"`: no header gives 200, `admin` 200, `guest`
        403, `superadmin` 403 (exact match), `guest, admin` 200 (any role
        listed), and a declared `api` route with `guest` 200 (never
        checked). Any caller who sends `X-User-Roles: admin`, or no header,
        gets through. Java 2.0.0 refused the key for this reason.
      - The fix, as in the other SDKs: refuse the key at load, saying to
        use an auth middleware with `RoleAuthorizationMiddleware`, which
        checks verified claims (D11). That breaks Python blueprints that
        have the key, so it needs `octopus-live-wire` 2.0.0, with an
        upgrade note. `test_core_backend.py` asserts the router enforces
        it, and changes with the fix.
      - The docs say otherwise today: `README.md` ("every engine refuses
        `allowed_initiator_roles`") and `docs/blueprint-reference.md`
        ("Refused by every SDK") are wrong for Python. The public docs'
        "Differences between the SDKs" row reads as access control; a
        correction is drafted with the `collect` docs. Now: the README
        says "Java and Python from 2.0.0", blueprint-reference's "Refused
        keys" says what Python did before 2.0.0, and the public docs'
        Python cell becomes "refused at load (from 2.0.0)".
- [x] Publish `octopus-live-wire` 2.0.0 (Python; published 2026-12-12 from
      `a774196`).
      Since 1.4.0, `python/` changed only in #81 (and #73's relock of
      `uv.lock`):
      - Breaking: `allowed_initiator_roles` (and `allowed_roles`) is
        refused when the blueprint loads, on both engines, as on the core,
        Go and Java. Up to 1.4.0 it was checked only on `/execute`, against
        the caller's own `X-User-Roles` header, so it didn't restrict who
        could call. The README's "Upgrading to 2.0.0" says to use
        `BearerAuthAndClaimsMiddleware` with `RoleAuthorizationMiddleware`.
      - No other API change. The core is unchanged, so the pin stays
        `octopus-core==0.3.0`; this is an SDK-only release.
      - `octopus-live-engine` (the old name) stays at 1.3.0: it requires
        `octopus-live-wire>=1.3.0`, so it installs 2.0.0 too, and the
        `sdk` job checks that it accepts this version. Capping it below 2
        would keep old-name users on 1.4.0's header check.
      `uv.lock` relocked (only the SDK's own version changed).

      Published by `python-wheels` with `publish` on `main`: the `pypi`
      deployment finds the core's 0.3.0 wheels already there and uploads
      nothing (it warns), then `pypi-wire` uploads the SDK, then the old
      name, which is already there.
      Installed from PyPI in a new environment (`octopus-live-wire` 2.0.0
      with core 0.3.0), the hello world answers its three README requests
      (200, 200, `{}` with a 400) and serves the visualizer on both
      engines; a blueprint with `allowed_initiator_roles` fails to load on
      both, with the middleware message; the conformance cases pass 41/41
      on that install, on both engines. `pip install octopus-live-engine`
      gets 1.3.0, `octopus-live-wire` 2.0.0 and core 0.3.0.
- [x] Publish `octopus-live-wire` 3.0.0 (Python; published 2026-12-12 from
      `29c7bd9`).
      Since 2.0.0, `python/` changed only in #87:
      - Breaking: `await_signal` and `human_step` are refused when the
        blueprint loads, wherever the step is, on both engines, naming
        D24. Up to 2.0.0 the parser dropped the key, so the job didn't wait
        and the steps after the wait ran without the signal. The README's
        "Upgrading to 3.0.0" gives the workaround: end the workflow where
        it would wait, and start a second one when the signal arrives.
      - Major, as 2.0.0 was for refusing `allowed_initiator_roles`.
      - No other API change. The core is unchanged, so the pin stays
        `octopus-core==0.3.0`; this is an SDK-only release.
      - `octopus-live-engine` (the old name) stays at 1.3.0: it requires
        `octopus-live-wire>=1.3.0`, so it installs 3.0.0 too, and the `sdk`
        job checks that it accepts this version.
      `uv.lock` relocked (only the SDK's own version changed).

      Published as before: `python-wheels` with `publish` on `main`. The
      `pypi` deployment finds the core's 0.3.0 wheels already there and
      uploads nothing (it warns), then `pypi-wire` uploads the SDK, then
      the old name, which is already there.
      All 15 jobs passed; the core's step found every 0.3.0 wheel already
      on PyPI and uploaded nothing. Installed from PyPI in a new
      environment (`octopus-live-wire` 3.0.0 with core 0.3.0), on both
      engines:
      - the hello world answers its three README requests (200, 200,
        `{}` with a 400) and serves the visualizer;
      - a blueprint with `await_signal` fails to load with the D24 message,
        and one with `allowed_initiator_roles` with the middleware message;
      - the conformance cases pass 41/41 on that install.
      `pip install octopus-live-engine` gets 1.3.0, `octopus-live-wire`
      3.0.0 and core 0.3.0.
- [x] Publish `octopus-core` 0.4.0 and `octopus-live-wire` 4.0.0, which pins
      it (Python; published 2026-12-15 from `3057f2a`).
      - The wheel is core 0.4.0, as on crates.io: a background step without
        `input` gets nested masked fields masked (D25), and `initiate_async`
        takes `route=` and `method=` (D26). Otherwise the binding's Python
        API is unchanged.
      - The SDK, since 3.0.0 (#107–#111, #113, #118):
        - Breaking: a background step gets only its `input` (the parser
          used to drop it), and on the Python engine never the masked
          fields; HTTP job IDs are `job_` and a UUID (D16); `?api_key=`
          counts only with `allow_api_key_in_query=True` (D28);
          `X-Forwarded-For` counts only from `trusted_proxies`.
        - Security: what auth middleware sets wins over the request, and
          answers leave out `_injected_*` and `_auth_claims` (D27).
        - Also: `initiate_async` runs the job it returns, masked; a job
          started by `POST /initiate` records its route, method and client
          (D26).
      - Major. The README's "Upgrading to 4.0.0" covers each. It pins
        `octopus-core==0.4.0`, both as the platform dependency and in the
        `core` extra.
      - `octopus-live-engine` (the old name) stays at 1.3.0: it requires
        `octopus-live-wire>=1.3.0`, so it installs 4.0.0 too.
      `uv.lock` is relocked after publishing, as for 0.3.0: it can't
      resolve `octopus-core` 0.4.0 before it's on PyPI, and CI doesn't
      read it. Relocked 2026-12-15 (only these two changed), with uv
      0.13; uv 0.4 rewrites the whole file in its older format.

      Publish as before: `python-wheels` with `publish` on `main`. The
      `pypi` deployment uploads the core's wheels, then `pypi-wire` the
      SDK, then the old name, which is already there.
      All 15 jobs passed. The core's seven 0.4.0 wheels went up at 07:30
      UTC and the SDK at 07:31; the old name's 1.3.0 files were skipped,
      as already there. Installed from PyPI in a new environment
      (`octopus-live-wire` 4.0.0 with core 0.4.0), on both engines:
      - the hello world answers its three README requests (200, 200,
        `{}` with a 400) and serves the visualizer;
      - with an API key, `?api_key=` gets a 401, and a 200 with
        `allow_api_key_in_query=True`; the header works either way (D28);
      - a blueprint with `await_signal` fails to load with the D24 message,
        and one with `allowed_initiator_roles` with the middleware message;
      - the conformance cases pass 41/41 on that install.
      `pip install octopus-live-engine` gets 1.3.0, `octopus-live-wire`
      4.0.0 and core 0.4.0.
- [x] Publish `octopus-live-wire` 4.1.0 (Python; published 2026-12-15 from
      `ab96db1`, which has `python/` as #125 left it):
      typed activities. An activity whose first parameter is a Pydantic
      model gets the job's data as that model, and a returned model is
      merged as JSON values, so one typed step feeds the next
      (`typed_activities.py`, applied in `CallableActivityExecutor.register`,
      so `register_activity`, `@engine.activity` and `register_activities`
      all get it).
      - The model gets only the fields it declares (by name or alias), so
        `job_id`, `client_ip` and the like don't trip `extra="forbid"`;
        `extra="allow"` gets everything.
      - Data that doesn't fit: `ActivityInputError`, a `ValueError` with
        `status_code` 422, so the core doesn't retry it; the message names
        each field and why, never the value (Pydantic's own message carries
        `input_value`).
      - `@engine.model()` registers a model for `input_model` /
        `output_model`; `@engine.activity` and `@engine.model` also work
        without parentheses.
      - Minor: dict-typed and untyped activities are registered as they are.
        No core change, so the pin stays `octopus-core==0.4.0`.
      Tried first against 4.0.0 with the wrapper outside the SDK: a
      seven-step checkout (a loop with `collect`, a branch on a typed
      Decimal, a step replacing an earlier field, a background step with
      `input`, Decimal, datetime and enum values between steps) passes on
      both engines. `test_typed_activities.py` keeps it, with the failure
      cases. `uv.lock` relocked (only the SDK's own version changed).

      Publish as before: `python-wheels` with `publish` on `main`. The core
      is unchanged, so the `pypi` deployment finds its 0.4.0 wheels already
      there and uploads nothing (it warns); `pypi-wire` uploads the SDK.
      All 15 jobs passed; the SDK went up at 13:56 UTC. Installed from PyPI
      in a new environment with an empty cache (`octopus-live-wire` 4.1.0
      with core 0.4.0), on both engines:
      - the hello world answers its three README requests (200, 200,
        `{}` with a 400) and serves the visualizer;
      - two typed steps feed each other on a declared route (a model with
        `extra="forbid"` in, a Decimal subtotal out, then tax and total,
        `59.97`, `9.60`, `69.57`); data that doesn't fit answers 422 naming
        `qty` and `unit_price`, and neither value is in the answer;
      - with an API key, `?api_key=` gets a 401, and a 200 with
        `allow_api_key_in_query=True`; the header works either way (D28);
      - a blueprint with `await_signal` fails to load with the D24 message,
        and one with a top-level `allowed_initiator_roles` with the
        middleware message;
      - the conformance cases pass 41/41 on that install.
      `pip install octopus-live-engine` gets 1.3.0, `octopus-live-wire`
      4.1.0 and core 0.4.0.
- [x] Not published as 4.2.1: folded into the D29 release (see "Publish the D29
      release" under D29). The notes below are what it carried. Was: Publish `octopus-live-wire` 4.2.1 (Python; prepared 2026-12-17), on
      `octopus-core` 0.5.0 as 4.2.0: the middleware names fix below. Only
      the SDK changes; the core's wheels on PyPI stay as they are. Publish
      as before (`python-wheels` with `publish` on `main`): the `pypi`
      deployment finds core 0.5.0 already there, then `pypi-wire` uploads
      the SDK. `uv.lock` is relocked (it still had 4.1.0 and core 0.4.0).
- [x] Python SDK: a blueprint's middleware names and settings (found
      2026-12-17, on a tutorial: an `AuditLogMiddleware` with an
      `activity` logged nothing). Fixed for 4.2.1 (prepared 2026-12-17):
      - `_resolve_middlewares` looked names up exactly in the SDK's own
        registry, so the core's other names and aliases
        (`AuditLogMiddleware`, `ApiKey`, `rate_limit`, `JwtAuth`, ...)
        were dropped without a word, whichever engine ran. Now it matches
        a name as the core does (case-insensitive, `_` and `-` ignored),
        against the names registered in code first, then the core's
        built-in names and aliases. An unknown name logs a warning.
      - `activity` and `async` beside an entry's name were parsed but never
        passed on, and `ResponseAuditMiddleware`'s defaults hid the ones
        under `config:`, so it always ran `RecordResponseAuditLog`. Both
        reach it now; an `async` the blueprint leaves out stays unset
        (`MiddlewareConfig.is_async` is `None`), so the middleware's own
        default (in the background) holds.
      - A `post-request` entry with an `activity` and no built-in name runs
        that function after each response, as on the core.
      - `tests/test_middleware_names.py` (61 cases): every core name and
        alias, case and separators, an unknown name's warning, a name
        registered in code winning, two blueprints naming one middleware
        differently, the audit settings, and on both engines the audit
        running the entry's activity, an API key alias and a rate limit
        alias with their settings beside the name. 46 fail on 4.2.0.
- [x] Publish `octopus-core` 0.5.0 and `octopus-live-wire` 4.2.0, which pins
      it (Python; prepared 2026-12-17). Published 2026-12-17: PyPI has
      both.
      - The wheel is core 0.5.0, as prepared for crates.io in #134: a trace
        per compensation (`<step>.compensation`), the visualizer page with
        the compensation outcome, the settle end and the jobs list's State
        and HTTP columns (#131, #133), and the D27 fix for a declared
        route's `?raw=1` (#130), which reaches the wheel's own
        `octopus_core.fastapi`; the SDK answers its routes itself. The
        binding's Python API is unchanged.
      - The SDK, since 4.1.0: the cross-route exceptions fix below, and
        core 0.5.0 under it. A minor: rolled-back jobs gain traces on the
        core engine; no API change. The README's "Upgrading to 4.2.0" covers
        each. It pins `octopus-core==0.5.0`, both as the platform dependency
        and in the `core` extra.
      - `octopus-live-engine` (the old name) stays at 1.3.0 and installs
        4.2.0 through its `>=1.3.0` requirement.
      `uv.lock` is relocked after publishing, as for 4.0.0: it can't resolve
      `octopus-core` 0.5.0 before it's on PyPI, and CI doesn't read it
      (relocked with 4.2.1).

      Publish as before: `python-wheels` with `publish` on `main`. The
      `pypi` deployment uploads the core's wheels, then `pypi-wire` the
      SDK, then the old name, which is already there.
- [x] Python engine only: a declared route's `exceptions` entry also maps
      errors on the blueprint's other routes (found 2026-12-15). With two
      routes, A mapping `boom` to 418 and B mapping nothing, an error on B
      answers A's 418 and message; the core answers B's 500. Untyped
      activities, so not caused by 4.1.0. Fixed for 4.2.0 (prepared
      2026-12-17): `_find_blueprint_exception_config` looked through every
      step's `exceptions`, each route's top-level steps included, so it
      also picked another step's mapping in the same route, and missed a
      failing step inside a branch (answering another route's code
      instead of the step's own). Now it uses only the failing step's own
      entries, found among the steps the job runs and their branches, then
      the middlewares' and the global handler, as the core does.
      `tests/test_route_exceptions.py` covers the four cases on both
      engines; the three the Python engine got wrong failed before the fix.
- [ ] Typed activities in the other SDKs, each in its own idiom: .NET
      `RegisterActivity<TIn, TOut>` (System.Text.Json) and `[Activity]` /
      `[Model]` attributes, with `WorkflowStep.Input` for blueprints built
      in code; Java `registerActivity(name, In.class, fn)` (Jackson) and
      annotations; Rust `register_typed_activity::<In, Out>` (serde); Go a
      generic adapter. The same rules as Python's: only the declared fields
      in, a 422 that isn't retried, no values in the message.
- [ ] Delete the Python engine internals (phase 7).

**Failing on both engines before this work** (fixed 2026-11-26, see
done.md): `test_zero_import_store_factory` expected the wrong class, and the
cross-border tests needed a server already running.

## Phase 4: .NET SDK on the core

Started 2026-11-21. The workflows run on the core; the SDK's own .NET
engine was dropped on 2026-11-29 (OctopusLiveWire 2.0.0, see done.md).
Done so far is in done.md.

- [x] **Step 1: the engine.** The core runs the steps and keeps the jobs
      (`Octopus.LiveEngine/Core/`). P/Invoke is hand-written with
      `LibraryImport` and `[UnmanagedCallersOnly]` function pointers rather
      than `csbindgen`: no delegates to keep alive, and the contract version
      check guards against drift. The SDK's 24 tests pass on both engines,
      plus 7 for the core; the order example answers on the core.
- [x] **Step 2: hand the rest to the core** (2026-11-22, see done.md):
      the built-in middlewares, the visualizer and the tooling access rule
      run on the core. Declared routes keep .NET's own HTTP code, as Python
      did; `octopus_call_route` stays for hosts without route code.
  - [ ] Customised built-ins: .NET builds its built-ins only from blueprint
        config, so there is nothing to hook yet. When the SDK lets code
        give a built-in its own token validator (and so on), add a hooks
        callback to `octopus_middleware_new`, as PyO3's
        `build_middleware_with_hooks`.
  - [x] Built-in middlewares' `after` (audit, cache) runs after a failed
        declared route too, as in Python (2026-11-28, see done.md).
  - [x] A host `IStateStore` (`SetStateStore`) runs on the core
        (2026-11-28, see done.md), as a Python one does.
  - [x] A host async dispatcher (`SetAsyncDispatcher`): dropped with the
        .NET engine (2026-11-29). Python has none on the core either:
        Temporal runs in the core (D13).
- [x] On the .NET engine, a `mode: hybrid` blueprint whose Temporal is not
      running no longer holds up startup (2026-11-28, see done.md). The
      hang itself no longer reproduces; loading the blueprint could still
      wait about 3 s for an unreachable host, and now doesn't.
- [x] Python: adopt the tooling access rule (local only by default), as Go,
      Rust and .NET do (2026-11-27, see done.md). Release: SDK 1.2.0,
      prepared; publish it from the release PR's merge commit.
- [x] Make the core the default ("auto") and flip the CI matrix
      (2026-11-27, see done.md). On "auto", a custom async dispatcher
      moves the engine to .NET until it starts.
  - [x] Check a `mode: hybrid` async step end to end on Temporal from .NET
        (2026-11-27): with #21's release library and `temporal server
        start-dev`, the worker started by `StartWorkerAsync` or by
        `MapLiveEndpoints` runs the activity and the step ends
        `ASYNC_COMPLETED`; with no worker it stays `ASYNC_DISPATCHED`.
- [x] Ship a NuGet package with `runtimes/{rid}/native` from the `ffi`
      workflow's artifacts (2026-11-28, see done.md): `OctopusLiveWire`,
      packed, checked on each platform and published by the `ffi` workflow.
  - [x] Publish it (2026-11-28, see done.md): 1.0.0 is on nuget.org. To
        release a version: change `<Version>` in the csproj, merge, run
        `ffi` by hand on `main` with `publish`, and approve the `nuget`
        deployment.
  - [ ] Reserve the `OctopusLive.` prefix on nuget.org, if more packages
        follow.
  - [ ] Other platforms (musl, win-arm64) have no engine since 2.0.0,
        unless `OCTOPUS_CORE_LIB` points at a build of the library; ship
        their libraries if anyone needs them (see below).
  - [x] Publish 2.0.0, the release without the .NET engine (2026-11-29):
        on nuget.org from `bc85077`.
  - [x] Publish 2.0.1 (published 2026-12-04, from `3db576d`). The upload
        timed out on our side after 300 s, but nuget.org kept it; a re-run
        then got 409. The push now has `--timeout 900 --skip-duplicate`.
        Checked after the release: hello_world, outside the repo, on 2.0.1
        from nuget.org, answers as its README says, `{}` with a 400. No API
        change; the C contract is still version 1. Since 2.0.0:
        - An `exceptions` entry on a route also matches a substring of the
          error's message, as in the other SDKs (hello_world's `{}` call
          answers 400, not 500).
        - The Postgres, MySQL and SQL Server stores add the columns an older
          database lacks, instead of failing every save.
        - The core library is core 0.2.0's: a repeated `job_id` answers
          with the first run's data, Postgres and SQL Server calls time
          out, and a failed job says how it failed.
        - The package's README is the hello world, with screenshots.
        - The `nuget-check` jobs run that hello world from the package,
          including the 400; the `dotnet` workflow builds every example.

        By hand, after merging: run `ffi` on `main` with `publish`, then
        approve the `nuget` deployment. The 2.0.0 note in
        `examples/dotnet/hello_world/README.md` is gone.
  - [x] Publish 2.0.2 and `octopus-live-ffi` 0.2.1 (published 2026-12-05,
        both from `d7cf2f2`): no event callback after `octopus_unsubscribe`
        returns. Checked after the release: `PackageCheck`, outside the
        repo with an empty package cache, runs the hello world on 2.0.2 from
        nuget.org (200, 200, and `{}` with a 400; the visualizer answers),
        and docs.rs built 0.2.1.
        - The bug: the C ABI's delivery thread kept calling the host's
          event callback with events already queued after
          `octopus_unsubscribe` (or `octopus_engine_free`) returned, and
          its docs said so. A host can't know when to free `user_data`.
          `live_events_reach_a_subscriber` crashed the ffi tests on Windows
          (`STATUS_ACCESS_VIOLATION`, 2 of about 45 runs, on #59 and #61): a
          late event wrote to the finished test's stack. .NET frees its
          `GCHandle` when a live stream ends; a late event then carried a
          freed handle, which, if .NET reused the slot, could reach another
          subscription.
        - The fix: ending a subscription stops its delivery thread and
          waits for it, so when `octopus_unsubscribe` and
          `octopus_engine_free` return, no callback is running or will run;
          queued events are dropped. From inside the callback it returns at
          once. Three tests cover it, and fail on the old code.
        - The C contract stays version 1: no signature changed, and the new
          rule is stricter than the old. .NET needs no code change (its
          callback only does a non-blocking `TryWrite`).
        - `octopus-live-ffi` gets 0.2.1 of its own; `octopus-live-core`
          didn't change and stays 0.2.0, as does the Rust SDK, which
          doesn't use the C ABI. Python's binding doesn't either.

        Published by `ffi` with `publish` on `main` (the `nuget`
        deployment), and `cargo publish -p octopus-live-ffi` in `core/`.
  - [x] Publish 2.1.0 (published 2026-12-12 from `07df009`): the package
        carries core 0.3.0's library, so a blueprint's loop can use
        `collect` (D22): `{total, succeeded: [{index, item, output}],
        failed: [{index, item, error}]}` in a data field, also when a failed
        item stops the loop.
        - No .NET code change: the SDK hands blueprints to the core, and the
          conformance runner already passes `039_loop_collect` and
          `040_loop_collect_stops` on it (#67). No API change; the C
          contract stays version 1.
        - A minor version, not 2.0.3, for the new blueprint key, as the
          Rust SDK (1.2.0) and `octopus-live-wire` (1.4.0) did.

        Published by `ffi` with `publish` on `main` (the `nuget`
        deployment); nuget.org listed it about 4 minutes after the push.
        Checked after the release: `PackageCheck`, outside the repo with an
        empty package cache, runs the hello world on 2.1.0 from nuget.org,
        on the package's own library (200, 200, and `{}` with a 400; the
        visualizer answers). The package carries the library for all five
        platforms.
  - [x] Publish 3.0.0 (published 2026-12-15 from `53e3031`). The package
        carries core 0.4.0's library (`octopus-live-ffi` 0.4.0, already on
        crates.io).
        Since 2.1.0, `dotnet/` changed in #106 (bare middleware names),
        #108 (D16), #111 (D26), #115 (D27) and #122 (D28):
        - Breaking: HTTP job IDs are `job_` and a UUID (D16); `?api_key=`
          counts only with `EngineOptions.AllowApiKeyInQuery` (D28);
          `_injected_*` and `_auth_claims` sent by a client are dropped, and
          answers leave them out (D27).
        - From the core: a background step without `input` gets nested
          masked fields masked (D25); a job started by `POST /initiate`
          records its route, method and client (D26), with
          `engine.InitiateFromAsync` for code.
        - Fixed: a middleware listed by bare name loads.
        - Major, as Python 4.0.0 and the Rust SDK 2.0.0 were for the same
          changes. The README's "Upgrading to 3.0.0" covers each. The C
          contract stays version 1, but 3.0.0 calls
          `octopus_initiate_async_from`, which is new in ffi 0.4.0: an
          `OCTOPUS_CORE_LIB` build must be 0.4.0 or later.

        Published by `ffi` with `publish` on `main` (the `nuget`
        deployment); nuget.org listed it at 13:06 UTC. Checked after the
        release: `PackageCheck`, outside the repo with an empty package
        cache, runs the hello world on 3.0.0 from nuget.org, on the
        package's own library (200, 200, and `{}` with a 400; the
        visualizer answers). The package carries the library for all five
        platforms. A program against the package found that `?raw=1` still
        carried the injected values in its traces; 3.1.0 fixes it.
  - [x] Publish 3.0.1 (prepared 2026-12-16; not published, folded into
        3.1.0 on 2026-12-17: `ffi` builds the library from `main`, which
        had core 0.5.0 by then, so a 3.0.1 from `main` would not have been
        the patch its notes describe): D27 in `?raw=1`. The raw
        answer of `/execute` and of a declared route returned the job's
        traces as they were, so each step's `input_payload` carried the
        injected values and `_auth_claims` (the token's claims), though its
        `data` left them out. Found 2026-12-15 against the published 3.0.0.
        - `PublicTraces` copies the traces with each input and output
          through `PublicData`; the job's own traces are untouched.
        - `InjectionTests` gains `execute?raw=1` and `declared?raw=1`; with
          a middleware both fail on 3.0.0. 68 tests pass; conformance
          41/41.
        - A patch: no API change. The core library is unchanged.
        - The same gap was in Go's and the Rust SDK's `?raw=1`, and in the
          core's `run_declared_route` (Rust's declared routes), fixed under
          D27 for core 0.5.0, Rust 2.1.0 and Go v1.3.1; Python's raw view
          returns trace outputs only, and Java is fixed in 4.0.1.
  - [x] Not published as 3.1.0: folded into the D29 release (.NET 4.0.0;
        see "Publish the D29 release" under D29). Was: Publish 3.1.0
        (prepared 2026-12-17), on core 0.5.0:
        - The 3.0.1 fix above (D27 in `?raw=1`), never published on its
          own.
        - Core 0.5.0's library (#134): a trace per compensation,
          `<step>.compensation` (`COMPENSATED`, `FAILED`, `SKIPPED` or
          `DISPATCHED`), and the visualizer page with the compensation
          outcome, the settle end and the jobs list's State and HTTP
          columns. .NET serves the core's page (`octopus_visualizer_page`),
          and its trace status is a string, so it needs no code change.
        - `TestDotnetLiveEngineSagaCompensation` also checks the stored
          job's `reserve.compensation` trace (`COMPENSATED`, with
          `ReleaseFunds`' output). 68 tests pass and conformance is 41/41,
          on a library built from `main` (core 0.5.0).
        - A minor: rolled-back jobs gain traces; no API change. The
          README's "Upgrading to 3.1.0" covers both. PackageCheck's usage
          note says 3.1.0.

        By hand, after merging: run `ffi` on `main` with `publish`, then
        approve the `nuget` deployment.
- [x] Make the .NET examples pass on the core (2026-11-22): the order,
      todo, hybrid payment and auth portal robot suites pass on the core
      (24/24). The auth portal's `verify_dotnet.py` varies `X-Forwarded-For`
      to get fresh rate-limit buckets; on the core that header counts only
      from `TrustedProxies`, so it would need `TrustedProxies = {"127.0.0.1"}`.
- [x] A conformance runner for .NET (phase 0), 2026-11-27, see done.md:
      the SDK on the core passes 38/38 and CI gates it; the .NET engine
      passes 17/38 and is reported only.
- [x] The .NET engine's 21 failing cases: the engine is dropped instead
      (2026-11-29, see done.md).
- [x] The execute route no longer saves a bare state over a failed run's
      job (2026-11-28, see done.md): it keeps the engine's job and answers
      with its mapped code.

## Phase 5: Java SDK on the core

- [ ] Choose Panama FFM (Java 22+) or JNI.
- [ ] Attach core threads to the JVM for callbacks.
- [ ] Ship Maven classifier jars for each platform.
- [ ] Make the Java examples pass.
- [x] Publish today's Java SDK (its own engine) to Maven Central as
      `io.github.martinkatamba:octopus-live-engine` 1.0.0 (published
      2026-12-02). The POM's `release` profile builds the sources and
      Javadoc jars and signs them, and `.github/workflows/java.yml` tests
      and uploads. Set up once:
      - [x] A Central Portal account (central.sonatype.com, signed in with
            GitHub, which verifies the `io.github.martinkatamba` namespace),
            and a user token.
      - [x] A signing key, ed25519, ID `7689E23C84401E6F`, published on
            keyserver.ubuntu.com. Every release must be signed with it, so
            keep its backup.
      - [x] A `maven` environment, limited to `main` with a required
            reviewer, holding `CENTRAL_USERNAME`, `CENTRAL_PASSWORD`,
            `MAVEN_GPG_KEY` and `MAVEN_GPG_PASSPHRASE`.
      To release: bump `<version>` in `java/pom.xml` (and the install
      snippets), run `java` by hand on `main` with `publish`, approve the
      `maven` deployment, then press *Publish* on the deployment at
      central.sonatype.com. A published version can't be replaced.
- [x] Rename the Java SDK on Maven Central to
      `io.github.martinkatamba:octopus-live-wire`, PyPI's name (2026-12-02).
      - [x] octopus-live-wire 1.0.0, the same code as octopus-live-engine
            1.0.0, published from module `java`. hello_world, built with
            an empty local Maven repository, answers all three README
            requests with it.
      - [x] octopus-live-engine 1.0.1, published from module
            `java/redirect`: a POM that relocates the old name to
            octopus-live-wire 1.0.0. Maven resolves it to the new artifact
            and warns where it went. Don't publish the old name again.
- [x] The Java SDK's Temporal SDK and database drivers are compile-scope,
      so every user downloads all of them. Mark them `optional` once the
      classes that use them load only when configured. Done for 2.0.0
      (prepared 2026-12-05): Temporal, the three JDBC drivers and Jedis are
      optional. `OptionalDependency` checks for each before the class that
      uses it runs, so a blueprint that needs a missing one fails to load
      naming the coordinates to add; the cache middleware caches in memory
      instead. CI runs hello_world, which adds none of them.
- [x] Publish `octopus-live-wire` 2.0.0 (published 2026-12-05 from
      `d7cf2f2`; on Maven Central 20:53 UTC). Nothing in
      `java/` had changed since 1.0.0, so this release carries fixes:
      - `allowed_initiator_roles` is refused when the blueprint loads, as the
        core and Go do. Java honoured it from the caller's own `X-User-Roles`
        or `X-Initiator-Role` header, matched by substring, and let any role
        containing `admin` or `system` through: any caller could pass.
      - `RoleAuthorizationMiddleware` behaves as the core's (D11): a request
        with verified claims has only their roles (1.0.0 fell back to the
        header when the claims had none), roles match exactly, and `admin`,
        `system` and `domain_admin` no longer pass every check. A blueprint
        can declare it, by the core's names and config keys.
      - `store: sqlite` is refused instead of keeping jobs in memory.
      - D1: a false condition skips the step's activity when the step has
        branches too.
      - The optional dependencies above.
      - A blueprint's middlewares are built on its first request and kept,
        as the core does. 1.0.0 built a new pipeline before and after every
        request, so a blueprint's `RateLimitMiddleware` never limited (each
        request had a fresh counter), the cache's in-memory fallback never
        hit, and with Redis up each request opened a Jedis pool it never
        closed. Found while testing this release; `BlueprintRulesTest`
        covers it.
      - A blueprint file that can't be parsed is skipped with a warning,
        not silently.

      2.0.0, not 1.0.1: blueprints that load in 1.0.0 can be refused, and an
      app that uses a store must add its driver. The README has an
      "Upgrading from 1.0.0" list. The examples are updated: two dropped
      `store: sqlite`, and `customer_auth_portal` adds Jedis.

      Published by `java` with `publish` (module `java`), the `maven`
      deployment, then *Publish* at central.sonatype.com. The POM there
      marks Temporal, the drivers and Jedis optional. hello_world, copied
      out of the repo and built with an empty local Maven repository, gets
      the SDK, Jackson, SnakeYAML and byte-buddy (none of the five), and answers
      its three README requests (200, 200, `{}` with a 400); the visualizer
      answers. The old name stays at 1.0.1, relocated to
      `octopus-live-wire` 1.0.0; don't publish it again.
- [x] Publish `octopus-live-wire` 2.1.0 (published 2026-12-12 from
      `07df009`; on Maven Central 08:00 UTC). Since 2.0.0,
      `java/` changed only in #67:
      - `loop.collect` (D22): the loop puts each item's outcome in a data
        field, `{total, succeeded: [{index, item, output}], failed: [{index,
        item, error}]}`, also when a failed item stops the loop.
      - D19: a loop's `continue_on_error` is read (2.0.0 ignored it), and
        the trace has `failures`; a failed item's result is `{_error,
        _index}`.
      - A failed loop item fails the job like any failed step: `FAILED`,
        saved, `exceptions` mapping and rollback. In 2.0.0 the exception
        escaped `executeSync` with none of these.
      `LoopCollectTest` covers it; Java has no conformance runner yet.

      Minor, not major: nothing that worked before changes. The install
      snippets and both examples say 2.1.0; `docs/blueprint-reference.md`
      no longer lists `continue_on_error` among the keys Java ignores.

      Published as before: `java` with `publish` (module `java`), the
      `maven` deployment, then *Publish* at central.sonatype.com; Maven
      Central served it about 16 minutes later. The old name stays at
      1.0.1. Checked after the release: hello_world, copied out of the repo
      and built with an empty local Maven repository, gets 2.1.0 from
      Central with none of the optional dependencies, and answers its three
      README requests (200, 200, `{}` with a 400); the visualizer answers.
- [x] Publish `octopus-live-wire` 2.2.0 (published 2026-12-12 from
      `1ac58b8`; on Maven Central 11:59 UTC). Since 2.1.0,
      `java/` changed only in #78: conditions follow the shared language.
      - `rule:` is parsed (D2): `and`/`&&`, `or`/`||`, `not`/`!`,
        parentheses and the six comparisons. A rule that doesn't parse is
        refused when the blueprint loads, naming the step and the rule.
      - The full operator list, with long names such as `greater_than` and
        the short aliases (D3); `[i]` indexes in field paths.
      - Step-level `then` and `else` are read; before, they were ignored.
      - Condition steps are traced as in the core (D20).
      `ConditionsTest` covers it, and the conformance runner gives 29/40
      (23 with 2.1.0).

      Minor, not major, as for the other engines' D2: a rule without
      exactly one `==` or `!=` was always true in 2.1.0, so evaluating it
      is a fix, but a blueprint that relied on it, or whose rule doesn't
      parse, behaves differently; the README's "Upgrading to 2.2.0" says
      so. A `condition` with both `field` and `variable` now reads `field`
      first. The install snippets and both examples say 2.2.0.

      Published as before: `java` with `publish` (module `java`), the
      `maven` deployment, then *Publish* at central.sonatype.com; Maven
      Central served it about 10 minutes after the workflow finished. The
      old name stays at 1.0.1. Checked after the release: hello_world,
      copied out of the repo and built with an empty local Maven
      repository, gets 2.2.0 from Central with none of the optional
      dependencies, and answers its three README requests (200, 200, `{}`
      with a 400); the visualizer answers. The conformance runner, built
      against the published jar, gives 29/40 with the same 11 failures.
- [x] Publish `octopus-live-wire` 2.3.0 (published 2026-12-12 from
      `d1fcaf0`). Since 2.2.0,
      `java/` changed only in #84: `retry_policy` and `timeout_seconds`
      work as in the other SDKs.
      - `retry_policy` is applied to sync steps and loop items:
        `max_attempts`, `initial_interval_ms`, `backoff_coefficient` and
        `maximum_interval_ms`. An error with a 4xx status isn't retried.
        2.2.0 ran each activity once.
      - `timeout_seconds` bounds each attempt; past it the step fails with
        `ActivityTimeout` (504, D17). No limit by default; 2.2.0 showed 30
        seconds in the visualizer but never applied it.
      - Traces record `attempts`. A failed job keeps an
        `OctopusMiddlewareException`'s status and type unless an
        `exceptions` entry maps it; 2.2.0 answered 500.
      `RetriesTimeoutsTest` covers it, and the conformance runner gives
      33/41 (30 with 2.2.0).

      Minor, not major, as for 2.2.0: both keys are documented, and
      applying them is a fix. A blueprint with `retry_policy` can now run
      an activity more than once, and a 4xx middleware error now answers
      with its own status; the README's "Upgrading to 2.3.0" says so. The
      install snippets, both examples and the root README say 2.3.0 (the
      root README still said 2.0.0).

      Published as before: `java` with `publish` (module `java`), the
      `maven` deployment, then *Publish* at central.sonatype.com; Maven
      Central served it about 35 minutes after the workflow finished. The
      old name stays at 1.0.1. Checked after the release: hello_world,
      copied out of the repo and built with an empty local Maven
      repository, gets 2.3.0 from Central with none of the optional
      dependencies, and answers its three README requests (200, 200, `{}`
      with a 400); the visualizer answers. The conformance runner, built
      against the published jar, gives 33/41 with the same 8 failures
      (006, 007 and 034 pass).
- [x] Publish `octopus-live-wire` 3.0.0 (Java; published 2026-12-13 from
      f03afea). Since 2.3.0,
      `java/` changed only in #87:
      - Breaking: `await_signal` and `human_step` are refused when the
        blueprint loads, wherever the step is, naming D24. Up to 2.3.0
        Java ignored them, so the job didn't wait and the steps after the
        wait ran without the signal. The README's "Upgrading to 3.0.0"
        gives the workaround: end the workflow where it would wait, and
        start a second one when the signal arrives.
      - Major, as for Python 3.0.0 and Java 2.0.0's refused keys.
      - `RetriesTimeoutsTest`'s backoff test no longer sets upper bounds
        on sleeps (tests only).
      `BlueprintRulesTest` covers the refusal; the conformance runner
      still gives 33/41. The install snippets, both examples and the root
      README say 3.0.0.

      Published as before: `java` with `publish` (module `java`), the
      `maven` deployment, then *Publish* at central.sonatype.com; the
      workflow finished at 08:42 UTC and Maven Central served the jar from
      08:50. The old name stays at 1.0.1. Checked after the release:
      hello_world, copied out of the repo and built with an empty local
      Maven repository, gets 3.0.0 from Central with none of the optional
      dependencies, and answers its three README requests (200, 200, `{}`
      with a 400); the visualizer answers. A blueprint with
      `await_signal` fails to load with the D24 message. The conformance
      runner, built against the published jar, gives 33/41 with the same
      8 failures as 2.3.0.
- [x] Not published as 4.0.1: folded into the D29 release (see "Publish the D29
      release" under D29). The notes below are what it carried. Was: Publish `octopus-live-wire` 4.0.1 (Java; prepared 2026-12-15): the
      D27 security fix, the last engine to follow it.
      - A client's `_injected_*` and `_auth_claims` are dropped on
        `/execute`, `/initiate` and declared routes; each injected value is
        also set as `_injected_<key>`, and the verified claims as
        `_auth_claims`; `client_ip` and `client_host` are the server's
        address for the caller, not the body's.
      - Answers leave those keys out: `/execute`, `?raw=1` (data and the
        traces' inputs and outputs) and a declared route's fallback to the
        job data.
      - The middleware names fix (prepared 2026-12-18, below): names read
        as the core reads them, settings under `config:` read, and the
        audit running without `type: post-request`.
      - A patch: no API change. Version 4.0.1 in `java/pom.xml`, the
        README's install snippets, both example poms and the root README.
        The README's "Upgrading to 4.0.1" says what changed.
      mvn test: 98 pass; the conformance runner gives 41/41.
- [x] Java and Go: a blueprint's middleware names (found 2026-12-18,
      following the Python SDK's, fixed for 4.2.1). Fixed for Java 4.0.1
      and `go/v1.3.2` (prepared 2026-12-18):
      - Java matched a name by its parts (`contains`): `rate_limit`,
        `api_key`, `ip_filter`, `RequestId` and `Validation` found nothing,
        so a declared check didn't run (an `api_key` entry with
        `valid_keys` let every request through), and any name containing
        "cache", "audit", "jwt", "apikey" or "correlation" became that
        built-in. `MiddlewarePipeline.builtinFor` reads names as the core
        does; an unknown name logs a warning and stays a placeholder (its
        `exceptions` are read from the blueprint either way).
      - Java read typed settings (`limit`, `window_seconds`, `key_by`,
        `tier_limits`, `allowed_ips`, `blocked_ips`, `token_header`,
        `claims_to_inject`, `ttl_seconds`, `key_strategy`, `methods`,
        `header_name`, `prefix`, `cache_control_headers`, `redis_url`) only
        beside the name; under `config:` they were ignored. Both are read,
        `config:` winning, with the core's aliases. `CorrelationIdMiddleware`
        reads `header_name`.
      - Java's audit took the entry's type, `pre-request` by default, so
        `ResponseAuditMiddleware` without `type: post-request` never ran;
        and any `post-request` entry became an audit, with or without an
        `activity`. The audit is always post-request now, and a
        `post-request` entry with no built-in name needs an `activity`.
      - Go already read names as the core does. It dropped an unknown name
        without a word, found a `RegisterCustomMiddleware` factory only by
        its exact name, and told entries apart by their raw names, so
        `AuditLogMiddleware` and `ResponseAudit` in two blueprints mounted
        two audits. Now it logs the unknown name, matches registered names
        as the core does, and tells entries apart by what they run
        (`MiddlewareIdentity`). One table, `builtinMiddlewareNames`, feeds
        the factory's switch.
      - Tests: Java `MiddlewareNamesTest` (8; 7 fail on 4.0.0), Go
        `tests/middleware_names_test.go` (6; the three behaviours Go got
        wrong fail on v1.3.1). mvn test 98 pass, go test passes; the
        conformance runners give 41/41 on both.
      - Not fixed here: Java's `PayloadValidationMiddleware` has no
        `require_json_body`.

      Publish as before: `java` with `publish` (module `java`), the `maven`
      deployment, then *Publish* at central.sonatype.com.
- [x] Publish `octopus-live-wire` 4.0.0 (Java; published 2026-12-14 from
      `909c6fe`). Since
      3.0.0, `java/` changed in #93–#104, the conformance fixes and the bugs
      they turned up:
      - Breaking: masked fields are masked in the stored job, history,
        events, the `/execute` answer and the returned state (D5); a
        declared route's real output is read from `getRouteOutput()`.
        Generated job IDs are `job_` and a UUID (D16). An async step gets
        only its `input`, or everything but masked fields, with nested ones
        masked (D25). An `exceptions` entry matches subclasses (D14). A
        `pivot: true` step stops compensation (D9).
      - Also: async step outcomes are recorded (D7); compensation output is
        merged (D4); the visualizer opens on the first declared route
        (D18); `/initiate` saves the job once, with its route, method and
        client (D26), and `initiateAsync` without a `job_id` runs the job
        it returns; a middleware can be named alone; a body `job_id` is
        used with `CorrelationIdMiddleware`.
      - Major, since stored and returned data change. The README's
        "Upgrading to 4.0.0" covers each.
      The conformance runner gives 41/41 (33/41 for 3.0.0), and the gate
      in `run.sh` now holds Java to it; `mvn test` runs 82 tests. The
      install snippets, both examples and the root README say 4.0.0.

      Publish as before: `java` with `publish` (module `java`), the `maven`
      deployment, then *Publish* at central.sonatype.com. The old name stays
      at 1.0.1.
      The `java` workflow finished at 07:30 UTC and Maven Central served
      the jar from 07:35. The first push run after the merge failed on
      JDK 17 when Central answered 429; a rerun passed, and #117 gave the
      workflow a Maven cache that falls back and longer retries. Checked
      after the release: hello_world, copied out of the repo and built
      with an empty local Maven repository, gets 4.0.0 from Central and
      answers its three README requests (200, 200, `{}` with a 400); the
      visualizer answers.

## Phase 6: Go, decide

- [ ] Benchmark native Go against a `purego` binding.
- [ ] Record the decision. If Go stays native, gate it on the conformance suite.
- [x] Release the Go SDK as `go/v1.0.1` (released 2026-12-02, on
      `8149e70`; the proxy serves it as `@latest`). Fixes since
      `go/v1.0.0` (2026-11-05), with no API change:
      - A repeated `job_id` answers with the first run's data, not just
        `{"job_id": ...}`.
      - The Postgres, MySQL and SQL Server stores add the columns an older
        database lacks, instead of failing every save.
      - SQL Server works: `@pN` placeholders, and the list limit is bound
        as a parameter.
      - Package documentation for pkg.go.dev.
      `.github/workflows/go.yml` runs gofmt, go vet, the SDK's tests and
      every example's tests. The module is in `go/`, so a release tag
      carries that prefix. To release, by hand, on `main` (with the new
      version):
      ```sh
      git fetch origin && git tag go/v1.0.1 origin/main && git push origin go/v1.0.1
      GOPROXY=https://proxy.golang.org go list -m github.com/martinkatamba/octopus_live_engine/go@v1.0.1
      ```
      The second line makes the proxy fetch it, so pkg.go.dev lists it.
      Checked after the release: hello_world, outside the repo, gets
      v1.0.1 from `go get …/go@latest` and answers as its README says.
- [x] Release `go/v1.1.0` (released 2026-12-06, on `061754a`; the proxy
      serves it as `@latest`). Nothing in `go/` had
      changed since `go/v1.0.1`; this release adds:
      - A SQLite store. `store: sqlite` used to keep jobs in memory without
        saying so. It now writes to a file, resolved as the core does:
        `path`, `sqlite_path` or `db_path`, then `dsn`, `url`,
        `connection_string` or `SQLITE_PATH`, else
        `data/octopus_state.sqlite`; the folder is created. It uses the
        core's settings (one connection, a 5 s busy timeout, WAL, foreign
        keys on), and a file that can't be opened keeps jobs in memory with
        a warning, as the other stores do. The driver,
        `modernc.org/sqlite` v1.63.0, is pure Go and bundled like the
        others; it also moves `golang.org/x/sys` to v0.49.0. The SQLite
        dialect and its migrations were already there.
      - `RoleAuthorizationMiddleware`, as the core has it (D11): the
        verified claims' `roles` (or `role`) when the request has claims,
        else `roles_header` (default `X-User-Roles`); exact matches; the
        core's names (`RoleAuthorization`, `Rbac`, …). Go refuses
        `allowed_initiator_roles`, so a Go blueprint had no way to require a
        role.
      - The README documents the SQL Server certificate workaround.

      Minor, not major: nothing that worked before changes. Three examples
      that declared `store: sqlite` now really write their jobs to
      `data/*.sqlite` (ignored by git), and every example's `go.sum` has
      the driver.

      Released by tagging `go/v1.1.0` on `main` and asking the proxy for
      it, as above. The proxy's first two fetches timed out ("fetch timed
      out", 404); a later one worked: on a big repository, retry after a
      few minutes. Checked after the release, outside the repo with an
      empty module cache: hello_world, from `go get …/go@latest`, answers
      its three README requests (200, 200, `{}` with a 400) and serves the
      visualizer; a program with `store: sqlite` writes the file, and a
      second engine reads the job back with its trace.
- [x] Release `go/v1.2.0` (released 2026-12-12, on `b868b95`; the proxy
      serves it as `@latest`). Since `go/v1.1.0`, `go/`
      changed only in #67:
      - `loop.collect` (D22): the loop puts each item's outcome in a data
        field, `{total, succeeded: [{index, item, output}], failed: [{index,
        item, error}]}`, also when a failed item stops the loop. v1.1.0
        ignores the key and writes nothing. Go has its own engine, so this
        is Go's code, not the core's; it passes the same conformance cases
        (`039_loop_collect`, `040_loop_collect_stops`).
      - The condition evaluator's header comment names the right
        `operators.go`.

      Minor, not patch: a new blueprint key, as in the other SDKs. No API
      change. The examples need nothing: they use the SDK from this
      repository. `docs/blueprint-reference.md` says `collect` works from
      `go/v1.2.0`.

      By hand, on `main` after the merge:
      ```sh
      git fetch origin && git tag go/v1.2.0 origin/main && git push origin go/v1.2.0
      GOPROXY=https://proxy.golang.org go list -m github.com/martinkatamba/octopus_live_engine/go@v1.2.0
      ```
      If the proxy times out (it did twice for v1.1.0), retry after a few
      minutes. Checked after the release, outside the repo with an empty
      module cache: hello_world, on v1.2.0 from the proxy, answers its three
      README requests (200, 200, `{}` with a 400) and serves the visualizer.
- [x] Release `go/v1.3.0` (released 2026-12-15, on `ab96db1`; the proxy
      serves it as `@latest`). Since `go/v1.2.0`, `go/`
      changed in #110, #111 and #112:
      - Security: `POST /initiate` applies middleware injections, as
        `/execute` and declared routes do (#112). Up to v1.2.0 a client's
        `_injected_*` and `_auth_claims` reached the activities, and the
        authenticated user didn't replace the client's own `user_id`.
      - D25 (#110): a background step without `input` gets a masked field
        deeper in the data (`profile.password`) masked; up to v1.2.0 only
        the top-level masked fields were left out.
      - D26 (#111): a job started by `POST /initiate` records its route,
        method and client, as a declared route's job does, and the client
        IP is in its payload, as on `/execute`. New:
        `engine.InitiateAsyncFrom(ctx, workflow, route, method, payload)`,
        and the optional `ports.IInitiateFromUseCase` interface.

      Minor, not patch: new API (`InitiateAsyncFrom`), nothing removed or
      changed. Go already conformed to D16, D27 and D28. The examples need
      nothing: they use the SDK from this repository.
      `docs/blueprint-reference.md` says D25 holds from `go/v1.3.0`.

      By hand, on `main` after the merge:
      ```sh
      git fetch origin && git tag go/v1.3.0 origin/main && git push origin go/v1.3.0
      GOPROXY=https://proxy.golang.org go list -m github.com/martinkatamba/octopus_live_engine/go@v1.3.0
      ```
      If the proxy times out, retry after a few minutes. Checked after the
      release, outside the repo with an empty module cache: hello_world, on
      v1.3.0 from the proxy, answers its three README requests (200, 200,
      `{}` with a 400) and serves the visualizer.
- [x] Release `go/v1.3.1` (prepared 2026-12-17; the Go proxy lists it,
      checked 2026-12-17). Since `go/v1.3.0`, `go/`
      changed only in #130:
      - Security (D27): `?raw=1`, on `/execute` and declared routes, leaves
        `_injected_*`, `_auth_claims` and the injected values out of its
        step traces (`publicTraces`), as its `data` already did. Up to
        v1.3.0 each trace's `input_payload` carried them.
      A patch: no API change. The examples need nothing: they use the SDK
      from this repository.

      By hand, on `main` after the merge:
      ```sh
      git fetch origin && git tag go/v1.3.1 origin/main && git push origin go/v1.3.1
      GOPROXY=https://proxy.golang.org go list -m github.com/martinkatamba/octopus_live_engine/go@v1.3.1
      ```
      If the proxy times out, retry after a few minutes.
- [x] Not tagged as `go/v1.3.2`: folded into the D29 release (`go/v1.4.0`;
      see "Publish the D29 release" under D29). Was: Release `go/v1.3.2`
      (prepared 2026-12-18). Since `go/v1.3.1`, `go/`
      changed only in the middleware names fix (above, with Java's): an
      unknown middleware name is logged, a `RegisterCustomMiddleware` name
      matches as the core matches names, and a middleware two blueprints
      name differently mounts once. A patch: no API change
      (`services.MiddlewareNameKey` and `services.MiddlewareIdentity` are
      new).

      By hand, on `main` after the merge:
      ```sh
      git fetch origin && git tag go/v1.3.2 origin/main && git push origin go/v1.3.2
      GOPROXY=https://proxy.golang.org go list -m github.com/martinkatamba/octopus_live_engine/go@v1.3.2
      ```
      If the proxy times out, retry after a few minutes.

## Phase 7: retire the duplicates

- [ ] Run each SDK on the core behind a flag for one release.
- [ ] Delete the old engine internals in each SDK. .NET: done
      (2026-11-29, see done.md), after "auto" ran on the core by default
      in 1.0.0.

## Shared infrastructure

- [x] A CI matrix that builds `octopus-ffi` once per target
      (`.github/workflows/ffi.yml`, 2026-11-17): linux-x64 and linux-arm64
      (glibc 2.28), osx-x64, osx-arm64 and win-x64, as artifacts laid out
      as `runtimes/<rid>/native`.
  - [ ] musl (Alpine) and win-arm64 libraries, if an SDK needs them.
  - [x] Third-party licence notices for the library, like the wheel's
        `THIRD_PARTY_LICENSES.txt` (2026-11-28):
        `crates/octopus-ffi/THIRD_PARTY_LICENSES.txt`, with `temporal`,
        checked in the `ffi` workflow and shipped in its artifacts and the
        NuGet package.
- [ ] Cross-language Temporal tests: Rust dispatches and Go executes, and the
      other way round.
- [ ] A release process: core version, `CONTRACT_VERSION` bumps, and binding
      version pins.
- [x] Publish the Rust crates (published 2026-12-03, all three from
      `7b0357d`; docs.rs built each one). Before this, crates.io had
      `octopus-live-core` and `octopus-live-ffi` 0.1.0 and
      `octopus_live_engine` 1.0.0, all from `7aeeaf4` (2026-11-05):
      - `octopus-live-core` 0.2.0 and `octopus-live-ffi` 0.2.0. The C
        contract is version 1: states cross without trace payloads. In
        Rust, only additions: `set_host_state_store`,
        `use_in_memory_state_store`, `to_value_with`, `EventSubscription`.
        Since 0.1.0:
        - A repeated `job_id` answers with the first run's data.
        - Postgres and SQL Server calls time out even when the server
          hangs.
        - Old SQL databases get the newer job columns.
        - A failed job says how it failed, and both rollbacks reach the
          dispatcher.
        - `\u` surrogate pairs are joined, and JSON parses and writes
          faster.
        - Clippy-clean.
      - `octopus_live_engine` 1.1.0: the same API, on core 0.2.0.
      - READMEs and keywords for the core and FFI crates' pages.
      - `.github/workflows/rust.yml` checks rustfmt and clippy and runs
        the SDK's tests and every Rust example's tests.

      By hand, on `main`, with `cargo login` done. Each step needs the one
      before it on crates.io:
      ```sh
      cd core && cargo publish -p octopus-live-core && cargo publish -p octopus-live-ffi
      cd ../rust && cargo publish
      ```
      Pull `main` first: a checkout without #53 still says 0.1.0, and
      cargo refuses it as already on crates.io (nothing is uploaded).
- [x] Publish `octopus_live_engine` 1.1.1 (prepared 2026-12-07; skipped,
      never published: 1.2.0 below carries the fix): a client
      that leaves `/stream/<job_id>` ends its subscription.
      - The bug: the stream's two threads (the connection's and the one
        forwarding the core's events) only noticed a closed connection when
        a write failed, so when the next event came. For a finished job, or
        an unknown `job_id`, none ever comes: each abandoned stream kept
        both threads and its subscription for the life of the process.
        Go ends the stream with the request's context.
      - The fix: while it has nothing to send, the writer checks every
        250 ms whether the client has closed the connection, and the
        forwarder whether the writer is still there; the subscription ends
        within about half a second of the client leaving.
        `tests/live_stream_test.rs` covers it, and fails on 1.1.0.
      - No API change. The README has a "Require a role" section, as Go's
        and Java's do; `RoleAuthorization` already ran in Rust, from the
        core.
      - `octopus-live-core` and `octopus-live-ffi` don't change.
- [x] Publish `octopus-live-core` 0.3.0, `octopus-live-ffi` 0.3.0 and
      `octopus_live_engine` 1.2.0 (published 2026-12-12, all three from
      `b868b95`).
      - Core 0.3.0: `loop.collect` (D22): a loop can put each item's outcome
        in a data field, `{total, succeeded: [{index, item, output}],
        failed: [{index, item, error}]}`, also when a failed item stops it.
        No Rust API change; the condition evaluator's header comment names
        the right `operators.go`.
      - ffi 0.3.0: on core 0.3.0, and back on the workspace's version (it
        had gone to 0.2.1 on its own for the unsubscribe fix). The C
        contract stays version 1.
      - Rust SDK 1.2.0: on core 0.3.0, so `collect` works; and 1.1.1's
        `/stream` fix, since 1.1.1 was never published.
      - The Python wheel (`octopus-core` 0.3.0, with `octopus-live-wire`
        1.4.0) is prepared separately; OctopusLiveWire, Go and Java follow
        in their own releases.

      By hand, on `main` after the merge, each needing the one before it on
      crates.io:
      ```sh
      cd core && cargo publish -p octopus-live-core && cargo publish -p octopus-live-ffi
      cd ../rust && cargo publish
      ```
      docs.rs built all three. Checked after the release, outside the repo:
      hello_world, on 1.2.0 from crates.io (which builds core 0.3.0),
      answers its three README requests (200, 200, `{}` with a 400) and
      serves the visualizer.
- [x] Publish `octopus-live-core` 0.4.0, `octopus-live-ffi` 0.4.0 and
      `octopus_live_engine` 2.0.0 (published 2026-12-14, all three from
      `701cc9b`).
      - Core 0.4.0:
        - D25 (#110): a background step without `input` gets a masked field
          deeper in the data masked, as the stored job shows it.
        - D26 (#111): `initiate_async_from(workflow, route, method,
          payload)` records where a job came from. `IWorkflowEngine` gains
          it as a required method, and `initiate_async` calls it with no
          route, so an implementor of the trait must add it: 0.4.0, not
          0.3.1.
      - ffi 0.4.0: on core 0.4.0, with `octopus_initiate_async_from`
        (additive; the C contract stays version 1).
      - Rust SDK 2.0.0: on core 0.4.0, whose types it re-exports, and whose
        trait change reaches anyone who implements `IWorkflowEngine` for
        `register_live_routes`. Also `/initiate` records its route, method
        and client (D26), and applies middleware injections (#112). The
        README's "Upgrading to 2.0.0" covers each.
      - The Python wheel (`octopus-core` 0.4.0, with the Python SDK that
        pins it) is prepared separately, as for 0.3.0. OctopusLiveWire
        builds the core from source, so its next release carries 0.4.0.

      By hand, on `main` after the merge, each needing the one before it on
      crates.io:
      ```sh
      cd core && cargo publish -p octopus-live-core && cargo publish -p octopus-live-ffi
      cd ../rust && cargo publish
      ```
      Published between 10:42 and 10:47 UTC. Checked after the release,
      outside the repo: hello_world, on 2.0.0 from crates.io (which builds
      core 0.4.0 from crates.io too), answers its three README requests
      (200, 200, `{}` with a 400) and serves the visualizer.
- [x] Publish `octopus-live-core` 0.5.0, `octopus-live-ffi` 0.5.0 and
      `octopus_live_engine` 2.1.0 (prepared 2026-12-17; crates.io has all
      three, checked 2026-12-17). Since 0.4.0 and
      2.0.0, `core/crates/` and `rust/` changed in #130, #131 and #133:
      - Core 0.5.0:
        - #130, security (D27): a declared route's `?raw=1` answer
          (`run_declared_route`) leaves `_injected_*`, `_auth_claims` and
          the injected values out of its step traces, through the new
          `public_traces`.
        - #133: a trace per compensation, `<step>.compensation`
          (`COMPENSATED`, `FAILED`, `SKIPPED` or `DISPATCHED`), through the
          new `SagaManager::run_compensations_traced`; the diagram gives a
          step with a compensation its `compensation_status`, output and
          error, and the page shows them.
        - #131: a `settle` step ends at an end node of its own, and the
          page's jobs list has State and HTTP columns.
        A minor: functions are added and rolled-back jobs gain traces;
        nothing is removed or changes its signature.
      - ffi 0.5.0: on core 0.5.0, so `octopus_call_route` gets the D27 fix
        and the engine's jobs get compensation traces. No new function; the
        C contract stays version 1.
      - Rust SDK 2.1.0: on core 0.5.0 (it needs `public_traces`), so
        `/execute?raw=1` and declared routes with `?raw=1` leave the
        injected values out too, and its visualizer is the core's new one.
        No API change. The README's "Upgrading to 2.1.0" says what changed.
      - Not in this release: the Python wheel (`octopus-core`, still 0.4.0)
        and .NET 3.0.x carry core 0.4.0, so Python and .NET users get these
        changes only from their next releases on core 0.5.0. The wheel's
        own `octopus_core.fastapi` answers through `call_route`, so it also
        gets the D27 fix then. The Python SDK pins `octopus-core==0.4.0`.
      Lockfiles change only in their version lines.

      By hand, on `main` after the merge, each needing the one before it on
      crates.io:
      ```sh
      cd core && cargo publish -p octopus-live-core && cargo publish -p octopus-live-ffi
      cd ../rust && cargo publish
      ```
- [x] Not published as 0.5.1 and 2.1.1: folded into the D29 release (core
      0.6.0, Rust SDK 3.0.0; see "Publish the D29 release" under D29). Was:
      Publish `octopus-live-core` 0.5.1, `octopus-live-ffi` 0.5.1 and
      `octopus_live_engine` 2.1.1 (prepared 2026-12-17). Since 0.5.0 and
      2.1.0, `core/crates/` and `rust/` changed only in #137:
      - Core 0.5.1, D4 with `compensation_mode: async`: each background
        compensation's outcome is recorded in the stored job when it
        finishes. Its `<step>.compensation` trace goes from `DISPATCHED` to
        `COMPENSATED` with its output, or `FAILED` with the error, and the
        output is merged into the stored job's data, masked; the state a
        request returns is unchanged. The `DISPATCHED` trace's `started_at`
        is taken before dispatching, and the diagram's new
        `compensation_async` lets the inspector say it ran in the
        background. A patch: no API change.
      - ffi 0.5.1: the same version as the core (one workspace version), on
        core 0.5.1. No change of its own; the C contract stays version 1.
      - Rust SDK 2.1.1: requires core 0.5.1, so its users get the fix. No
        change of its own. The README's "Upgrading to 2.1.1" says what
        changed.
      - Not in this release: the Python wheel (`octopus-core` 0.5.0) and
        .NET 3.1.0 carry core 0.5.0, so Python and .NET users get the fix
        only from their next releases on core 0.5.1. Go, Java and the
        Python engine don't record async compensations yet (D4).
      Lockfiles change only in their version lines.

      By hand, on `main` after the merge, each needing the one before it on
      crates.io:
      ```sh
      cd core && cargo publish -p octopus-live-core && cargo publish -p octopus-live-ffi
      cd ../rust && cargo publish
      ```

## The core: visualizer and saga gaps

Found 2026-11-29 while making the promo video (`promo/`), on the core
through the Python SDK.

- [x] The visualizer's end node reads "200 OK" for a failed job (2026-11-29,
      see done.md): a failed, rolled back or cancelled job gets a red end
      with its error code and message, linked from the step that failed.
- [x] The step inspector of a failed step shows `FAILED` and the input, but
      not the error message or the number of attempts (2026-11-29, see
      done.md): it shows both now, with the retry policy's maximum.
- [x] A rollback a step triggers on purpose ignores `compensation_mode:
      async`'s dispatcher (2026-11-29, see done.md): both rollbacks now go
      through the dispatcher.
- [x] A compensation that runs leaves no trace, and the visualizer
      can't tell whether it ran (found 2026-12-17, on a tutorial's
      checkout: a declarative `compensate` after a pivot rolled the job
      back with nothing to undo, yet the banner said "1 SAGA COMPENSATED",
      counting the red end node, and the inspector's "Rollback:
      RefundPayment()" only repeats the blueprint). The only evidence was
      the compensation's output merged into the job data. Fixed (prepared
      2026-12-17):
      - The core records a trace for each compensation, in the order they
        ran, as `<step>.compensation` (as a pivot's is `<step>.pivot`),
        with the compensation as its activity: `COMPENSATED` with its
        output, `FAILED` with the error, `SKIPPED` when no activity has
        that name, or `DISPATCHED` under `compensation_mode: async`. All
        three places that compensate do it (a failed step, `compensate`,
        and a job that can't be suspended).
        `SagaManager::run_compensations_traced` is new;
        `run_compensations` keeps its signature.
      - The diagram gives each step with a `compensation` its
        `compensation_status`, `compensation_output` (masked) and
        `compensation_error`. The inspector says whether it ran ("Ran in
        this job", "Ran and failed", "Not run in this job"), and the
        banner counts the compensations that ran, failed or were
        dispatched, or says "NO COMPENSATION RAN" for a rolled-back job
        that undid nothing.
      - `docs/blueprint-reference.md` describes the traces, and that a step
        with `compensate: true` rolls back every time, without running its
        activity.
      - Tests (`engine.rs`): a failed step's compensations (one works, one
        fails) are traced, stored and shown in the diagram; a pivot leaves
        none; the async mode traces them as dispatched. Conformance stays
        41/41 on the core and Rust (no case counts a rolled-back job's
        traces); the .NET tests pass on it.
      - Go, Java and the Python engine still don't trace compensations.
        For them to follow, the trace's shape (step ID and statuses) wants
        a decision; until then only the core's SDKs show it.
      Ships with the core's next release, and with the Rust, Python and
      .NET releases on it. Rolled-back jobs gain traces and the saga
      manager a method, so that release is better a minor than a patch.
- [x] A job a `settle` step ended reaches no end in the visualizer
      (prepared 2026-12-17). Found on the tutorial's checkout (episode 5):
      `step_finish_zero_order` settled a zero-total order, the job was
      `COMPLETED`, but the diagram drew the settle step as an ordinary
      step joined to the next one (`step_evaluate_tier`), and the end
      stayed dark because no path that ran reached it. Now a `settle` step
      is drawn as such (type `settle`, 🏁, its reason in the inspector) and
      ends at an end of its own, `node__end_settled__<step node>`,
      labelled with the route's code ("✅ 200 OK · SETTLED", or "✅
      SETTLED" without a route), lit when the job ended there. Its data
      has `settled_by`, `settle_reason` and `status_code`. Steps after it
      aren't joined to it, the route's own end stays dark for a settled
      job, and with `post-request` middlewares the path goes through the
      egress guards first. A `settle` step with a condition is drawn
      without branches, as the engine settles before checking it. Tests:
      `a_settle_step_ends_at_its_own_end_with_the_routes_code` (a route
      answering 201, settled and not) and
      `a_settled_job_goes_through_the_egress_guards_to_its_end`. Go, Java
      and the Python engine draw their own diagrams and still show a
      settle step as an ordinary one.
- [x] The visualizer's jobs list puts a job's state and its HTTP code in
      one Status badge, so a rolled-back job shows "ROLLED_BACK" and
      hides its code, and any `COMPLETED` job shows "200 OK" (prepared
      2026-12-17). Now State and HTTP are separate columns. The HTTP column
      has the code and its standard description ("402 Payment Required",
      "500 Internal Server Error"), coloured by class, and "—" for a job
      not answered yet. There is a filter for each: state, and code class
      or a code the list has. Search matches the state and the code too.
      The code is the one each SDK's job list sends; a failure without one
      is still read from its error type, as before. Checked on the
      tutorial's jobs: the five rollbacks carry 402 and 500. Go has its
      own copy of the page and still shows one badge.
- [x] Decide D29, a `status_code` on `settle` and the code a job was
      answered with (decided 2026-12-17, proposed the same day; see
      [D29 in detail](conformance/decisions.md#d29-a-status-code-for-settle)):
      a settled job answered with the route's code, so a client couldn't
      tell a settled order from a placed one, and the job lists worked a
      job's code out instead of recording it, so a route that answers 201
      was listed as 200. Decided: the default is the route's code;
      `status_code` on a step that doesn't settle is refused at load, and
      so is a `settle` step with a condition or branches; a job that
      waited for a signal keeps 202.
- [ ] Implement D29, in this order:
  - [x] The core (prepared 2026-12-18): the settle code in the route
        answer and the trace, the settle end's label, the two load checks,
        `status_code` on the stored job and in every store, and a job-list
        item the hosts can use (with `settled_by`).
      - `status_code` on a `settle`/`terminate` step; a declared route
        answers with it (raw too), and `204` answers with a null body for
        the host to send as no body. The settle trace's output gets
        `status_code`; the settle end and the settle node show it.
      - Refused at load, naming the step: a code outside 200–299 (or not a
        number), `status_code` on a step that doesn't settle, and a
        settle/terminate step with `condition`, `conditions`,
        `branching_step`, `then_steps` or `else_steps`.
      - `ExecutionState.status_code`: one function, `answer_code`, gives
        both the route's answer and the code the job records when it ends
        or pauses. `/initiate` records 202; a resumed job keeps its code;
        a job started from code has none. A waiting job records the route's
        code, which is what the core answers until D24's `202` is in.
      - Stores: a `status_code` column in the relational stores (added to
        an existing database, as `error_code` was) and in DuckDB's
        `execution_state_details` (added with `ALTER TABLE ... ADD COLUMN
        IF NOT EXISTS`; its insert now names its columns). Redis and
        memory keep the whole state.
      - `job_list_item` (`routes.rs`), with the FFI's `octopus_list_jobs`
        and the binding's `list_jobs`: the recorded code, else today's
        rule, plus `settled_by`. The page shows "COMPLETED (settled)" and a
        waiting job's code.
      - New public fields on `ExecutionState` and `WorkflowStep`, so the
        next core release is 0.6.0.
  - [x] .NET, Rust and Python on the core (prepared 2026-12-18): their job
        lists report the recorded code and `settled_by`, and their hosts send
        no body for a `204` answer.
      - Rust: the job lists are the core's `job_list_item`; a `204` goes out
        with no body, no `Content-Type` and no `Content-Length` (the server
        drops the length for every 204 and 304).
      - .NET: `ExecutionState.StatusCode` and `WorkflowStep.StatusCode`, in
        the core JSON both ways (a host store keeps it) and in the SQL
        store's `status_code` column (added to an existing database). The
        job lists are `octopus_list_jobs`'s items plus the names .NET listed
        before (`route_id`, `route_method`, `execution_time_ms`); with an
        older library they are worked out the same way in C#. A declared
        route answers with the job's recorded code, so a settle step's code
        and a repeated `job_id`'s code reach the client; a failure that .NET
        answers itself records the code it sent.
      - Python: `status_code` on `ExecutionState` and `WorkflowStep` (read
        from YAML and sent to the core), and in the SQLite, relational,
        DuckDB and Redis stores. The job lists use the binding's `list_jobs`
        when the core has it, else the Python item, which now reports the
        recorded code and `settled_by`. A declared route answers with the
        recorded code. The SDK still pins `octopus-core==0.5.0`, which knows
        neither, so this reaches users with the release that moves the pin
        to 0.6.0.
      - Each release's "Upgrading to" notes must say that a blueprint with a
        `settle`/`terminate` step that has a condition or branches, or a
        `status_code` outside 200–299 or on a step that doesn't settle, is
        now refused at load.
  - [x] Go, the Python engine and Java (prepared 2026-12-18), each by its
        own tests; and `POST /initiate` answers 202 in all six SDKs (decided
        2026-12-18, D29's fifth answer).
      - Each: `status_code` on the step and the stored job, the three load
        checks with the core's messages, the settle trace's `status_code`,
        the code recorded once as the job ends (a declared route's own, the
        settle step's or the failure's; 202 for `/initiate`; none for a job
        run from code), a declared route answering with that code (`?raw=1`
        and a repeated `job_id` too), `204` with no body, and job lists
        with the recorded code and `settled_by`.
      - Go: `ExecutionState.AnswerCode`/`RecordAnswerCode`; a job resumed
        after a signal keeps its code; the relational store's `status_code`
        column (added to an existing database).
      - The Python engine: `answer_code.py`, shared with the router's failure
        answers; `/initiate` on either engine records and answers 202.
      - Java: `ExecutionState.answerCode`/`recordAnswerCode`; the relational
        store's `status_code` column in all four dialects (added to an
        existing database); Redis and memory keep the whole state. Java
        refuses signal waits (D24), so it has no resume to handle.
      - Rust, .NET and Python on the core: `/initiate` answers 202.
      - Each release's "Upgrading to" notes must also say that
        `POST /initiate` now answers 202 instead of 200.
  - [x] The public docs and `blueprint-reference.md` (prepared 2026-12-18,
        with the release below): `status_code` on a settle step, its rules
        and the three load refusals (with the versions that refuse them),
        the recorded code and `settled_by`, and `/initiate`'s 202 in the
        root README and each SDK's README. Also corrected: Java reads
        `settle` (it always has; the Go and Java section said it ignored
        it).
- [x] Publish the D29 release (prepared 2026-12-18; published, checked on
      each registry 2026-12-19). Majors, as for earlier load refusals and
      changed answers (Java 3.0.0, Python 4.0.0), decided 2026-12-18. Each
      carries what its unpublished prepared release had (marked "folded
      into the D29 release" above):
      - `octopus-live-core` and `octopus-live-ffi` 0.6.0, and the Python
        binding `octopus-core` 0.6.0: D29 (new public fields, the load
        checks, `job_list_item`, `octopus_list_jobs`, `list_jobs`), and
        0.5.1's D4 fix. The C contract stays version 1: a function is
        added, nothing changes.
      - Rust SDK `octopus_live_engine` 3.0.0, on core 0.6.0.
      - Python `octopus-live-wire` 5.0.0, pinning `octopus-core==0.6.0`;
        with 4.2.1's middleware names fix.
      - .NET `OctopusLiveWire` 4.0.0, carrying core 0.6.0's library; with
        3.1.0's changes.
      - Java `octopus-live-wire` 5.0.0; with 4.0.1's D27 and middleware
        fixes. Version in `java/pom.xml`, the README, both example poms
        and the root README.
      - Go `go/v1.4.0`, with `go/v1.3.2`'s middleware names fix. Not v2: a
        Go major means a new module path.
      Each README's "Upgrading to" section says what can break (`POST
      /initiate` answers 202; the three load refusals; in Rust, the new
      `status_code` fields in struct literals) and what's new. Lockfiles
      change only in their version lines; `python/uv.lock` can't be
      relocked until `octopus-core` 0.6.0 is on PyPI.

      By hand, on `main` after the merge:
      1. crates.io, each needing the one before it:
         ```sh
         cd core && cargo publish -p octopus-live-core && cargo publish -p octopus-live-ffi
         cd ../rust && cargo publish
         ```
      2. PyPI: run `python-wheels` on `main` with `publish`; the `pypi`
         deployment uploads `octopus-core` 0.6.0, then `pypi-wire` uploads
         `octopus-live-wire` 5.0.0. Then relock `python/uv.lock` (`uv lock`
         in `python/`) in a follow-up PR.
      3. NuGet: run `ffi` on `main` with `publish`, then approve the
         `nuget` deployment.
      4. Maven: run `java` on `main` with `publish`, approve the `maven`
         deployment, then press *Publish* at central.sonatype.com.
      5. Go:
         ```sh
         git fetch origin && git tag go/v1.4.0 origin/main && git push origin go/v1.4.0
         GOPROXY=https://proxy.golang.org go list -m github.com/martinkatamba/octopus_live_engine/go@v1.4.0
         ```
         If the proxy times out, retry after a few minutes.

      Published: crates.io `octopus-live-core` and `octopus-live-ffi`
      0.6.0, `octopus_live_engine` 3.0.0; PyPI `octopus-core` 0.6.0 and
      `octopus-live-wire` 5.0.0; NuGet `OctopusLiveWire` 4.0.0; Maven
      Central `octopus-live-wire` 5.0.0; `go/v1.4.0` on the Go proxy.
      `python/uv.lock` relocked 2026-12-19 (`uv lock --upgrade-package
      octopus-core`): only `octopus-core` 0.6.0 and the SDK's own 5.0.0
      changed. Use a current uv (0.14 here): uv 0.4 rewrites the whole file
      in an older format, dropping each file's `upload-time`.
- [x] Decide D30, who called, and how (decided 2026-12-18, with the
      proposed answers; see
      [D30 in detail](conformance/decisions.md#d30-who-called-and-how)).
      Found on the tutorial's checkout: a caller with an API key is
      audited as `user_id: None`, since the API key middleware only checks
      a list; and a route can't take either a JWT or an API key.
- [x] Implement D30, in this order:
  - [x] The core (2026-12-18): named API keys (a map of name to key) and
        their load checks; the caller in the request context (`auth`,
        `client_id`, `user_id`; a fingerprint for a key in a list, never
        the key); `fields` (names, `claim:`, `header:`, `query:`) with its
        load checks; the default payload without `customer_tier`; the
        top-level `auth: all|any`; the engine's check that someone
        authenticated, scoped by each auth middleware's
        `includes`/`excludes`; two credentials refused under `any`;
        `allow_anonymous`; the caller as `_injected_auth` and
        `_injected_client_id`; `register_auth_middleware`. The check is a
        built-in link named `octopus:auth_check`, after the last auth
        middleware, in `middleware_chain()` only under `auth: any`; hosts
        with a stack per blueprint get it from `Engine::auth_check`
        (`octopus_blueprint_auth_check_new`, the binding's `auth_check`).
        Also: an audit's `activity` (and `async`) may sit under `config:`,
        as D30's example has it; before, only the entry's own key counted.
  - [x] .NET, Rust and Python on the core (2026-12-18), each by its own
        tests (`D30CallerTests`, `d30_caller_test.rs`, `test_d30_caller.py`):
        the caller carried from one middleware to the next, the audit's
        `job_id` from the job the request ran (`X-Job-ID`), the caller as
        `_injected_auth`/`_injected_client_id` on every route, the auth
        check (from the chain in Rust and Python, per blueprint in .NET),
        the blueprint's `auth` and `allow_anonymous` sent to the core, and
        an auth flag: Rust `register_custom_auth_middleware`, .NET
        `RegisterCustomMiddleware(name, factory, auth: true, credential)`,
        Python `register_middleware(name, mw, auth=True, credential=...)`.
        Confirmed: the Rust SDK's audit never had `user_id` or `job_id`
        (the core now records `user_id`; the host fills `job_id`). .NET's
        and Python's audits no longer fill `user_id`/`customer_tier` from
        claims, and Python's no longer sends the correlation ID as
        `job_id`. Python checks D30's load rules itself, for both engines.
        .NET's `ApiKeys`/`ValidKeys` take a list or a map (`object?`).
        The binding's `auth_check()` without a workflow builds the check
        for the chain, and leaves `exceptions` to the host, as
        `build_middleware` does.
        Not done: .NET's pipeline doesn't call a response audit for a
        request a middleware refused (it never did); Rust and Python do,
        when the audit comes before the auth middleware.
  - [x] Go, the Python engine and Java (prepared 2026-12-19), each by its
        own tests: `go/tests/d30_caller_test.go`, the five route tests in
        `python/tests/test_d30_caller.py` now run on both engines, and
        `D30CallerTest.java`. Each runs the D30 rules itself, as the core
        does: the caller recorded by the JWT and API key middlewares (keys
        by name, fingerprints for listed keys, keys compared in constant
        time), audit `fields` and the default set, `_injected_auth` and
        `_injected_client_id`, `auth: any` with the engine's check after
        the last auth middleware, middleware added in code as auth (Go
        `RegisterCustomAuthMiddleware`, Java `addAuthMiddleware`, Python
        `register_middleware(..., auth=True)`), and the load checks with
        the core's messages.
      - Confirmed and fixed: Go's audit never got `user_id` or `job_id`;
        the Python engine's sent a request ID as `job_id`, "anonymous" and
        "STANDARD", a timestamp and the client's IP; Java's sent every claim,
        the response body, `workflow_name` and `status`.
      - Also fixed: Go's JWT middleware ignored `includes` and
        `token_header`; Java never filled a request's query parameters (so
        the Redis cache's `query` key strategy and `no_cache` did nothing).
      - Not done: Java's pipeline, like .NET's, doesn't call a response
        audit for a request a middleware refused (it never did).
  - [x] `blueprint-reference.md` and each README's "Upgrading to" notes
        (prepared 2026-12-19, with the D30 release): "Who called, and how"
        under Middlewares, the `auth` key, the built-in table's rows, the
        load refusals with the versions that refuse them, and the Go and
        Java fixes. Each README says `customer_tier` is no longer in the
        audit (`claim:customer_tier` in `fields` gives it back); Java's
        that `auth_claims`, `response_data`, `workflow_name` and `status`
        are gone. The public docs (`octopus_workflow_docs`) follow, as for
        the other decisions ("Move each rule into the public docs").
        The examples' audit activities still read `customer_tier`, with
        `"STANDARD"` when it's missing, so they log `STANDARD` from this
        release; their blueprints could list `claim:customer_tier`.
- [x] Publish the D30 release (prepared and published 2026-12-19, checked
      on each registry; all but Java, which has its own item below).
      Majors, as for D29: new load refusals and a changed audit payload.
      - `octopus-live-core` and `octopus-live-ffi` 0.7.0, and the Python
        binding `octopus-core` 0.7.0: D30 (named keys, the caller, audit
        `fields`, `auth: any` and the engine's check, `allow_anonymous`,
        the load checks, `octopus_register_auth_middleware`,
        `octopus_blueprint_auth_check_new`). The C contract stays version
        1: functions are added, nothing changes. For the core crate's own
        users, `RouteRequest` gains `auth` and `client_id`,
        `MiddlewareConfig` `auth_mode` and `WorkflowBlueprint` `auth`.
      - Rust SDK `octopus_live_engine` 4.0.0, on core 0.7.0.
      - Python `octopus-live-wire` 6.0.0, pinning `octopus-core==0.7.0`.
      - .NET `OctopusLiveWire` 5.0.0, carrying core 0.7.0's library.
      - Java `octopus-live-wire` 6.0.0. Version in `java/pom.xml`, the
        README, both example poms and the root README. Not published yet:
        see "Publish Java 6.0.0" below.
      - Go `go/v1.5.0`. Not v2: a Go major means a new module path.
      Each README's "Upgrading to" section says what can break and what's
      new. Lockfiles change only in their version lines; `python/uv.lock`
      was relocked on `octopus-core` 0.7.0 once it was on PyPI (with a
      current uv, as for D29).

      By hand, on `main` after the merge:
      1. crates.io, each needing the one before it:
         ```sh
         cd core && cargo publish -p octopus-live-core && cargo publish -p octopus-live-ffi
         cd ../rust && cargo publish
         ```
      2. PyPI: run `python-wheels` on `main` with `publish`; the `pypi`
         deployment uploads `octopus-core` 0.7.0, then `pypi-wire` uploads
         `octopus-live-wire` 6.0.0. Then relock `python/uv.lock`
         (`uv lock --upgrade-package octopus-core` in `python/`) in a
         follow-up PR.
      3. NuGet: run `ffi` on `main` with `publish`, then approve the
         `nuget` deployment.
      4. Maven: run `java` on `main` with `publish`, approve the `maven`
         deployment, then press *Publish* at central.sonatype.com.
      5. Go:
         ```sh
         git fetch origin && git tag go/v1.5.0 origin/main && git push origin go/v1.5.0
         GOPROXY=https://proxy.golang.org go list -m github.com/martinkatamba/octopus_live_engine/go@v1.5.0
         ```
         If the proxy times out, retry after a few minutes.
- [x] Publish Java `octopus-live-wire` (D30's 6.0.0, then D31's 7.0.0,
      now D32's 8.0.0). **Done 2026-12-23:** 8.0.0 is published, carrying
      D30, D31 and D32; 6.0.0 and 7.0.0 stay unpublished, and the README
      says so. 6.0.0 was held back on 2026-12-19 by Maven
      Central's publish limits, so Central still has 5.0.0. The D31
      release took Java to 7.0.0 and the D32 release takes it to 8.0.0,
      which carries D30, D31 and D32; 6.0.0 and 7.0.0 may stay
      unpublished. Until 8.0.0 is on Central, `java/README.md` says none
      of them is and points to 5.0.0. By hand, on `main` after the D32
      release merges: run `java` with `publish`, approve the `maven`
      deployment, then press *Publish* at central.sonatype.com. Once
      Central serves 8.0.0, remove the README note.
- [x] After D30: read named API keys from the environment (such as
      `OCTOPUS_API_KEYS`, `name=key` pairs), as `jwt_secret` is read
      (D30's answer 6). Prepared 2026-12-19; released with D31's release.
      - An API key middleware with neither `api_keys` nor `valid_keys`
        reads `OCTOPUS_API_KEYS` when the blueprint loads: `name=key`
        pairs, separated by commas; spaces around a name or key dropped,
        empty entries skipped, a key may hold `=` but not `,`, `:` or `|`
        (kept for roles, `name=key:role1|role2`; see roles for named keys,
        below). Each key is
        named, so its name is the caller's `client_id`. Keys in the
        blueprint win, even an empty list; a null counts as none.
      - Refused at load, as the named-key checks are: an entry without a
        name, an empty key, a key with `:` or `|`, a name given twice, one
        key under two names.
        The message names the entry's position or name, never a key.
        Unset or blank: no keys, as before (every request refused).
      - The core (`API_KEYS_ENV`, `api_keys_from`, `parse_api_keys_env`;
        .NET and the Rust SDK get it from the core), Go
        (`models.APIKeysEnv`, `ParseAPIKeysFrom`, `ParseAPIKeysEnv`),
        Java (`Caller.API_KEYS_ENV`, `parseApiKeys(config, env)`,
        `parseApiKeysEnv`) and the Python engine (`parse_api_keys_env`,
        `configured_api_keys`; on the core too, as the SDK hands the core
        the keys it read). Tests in each: the core's unit tests, the Rust
        SDK's `api_keys_env_test` (sets the variable in its own test
        binary), Go's `api_keys_env_test.go`, Java's `ApiKeysEnvTest` (Java
        can't set its environment, so it passes the value in) and Python's
        `test_d30_caller.py` on both engines. .NET has no test of its own:
        on Unix, .NET's `Environment.SetEnvironmentVariable` doesn't reach
        the core's `getenv`.
      - Docs: `blueprint-reference.md` (the middleware row, "Keep the keys
        out of the blueprint", the load refusal row) and the root README.
      - An addition, so a minor in each SDK; it ships in D31's release,
        whose majors carry its "Upgrading to" notes.
- [x] After D30: roles for named keys
      (`partner-acme: {key: ..., roles: [partner]}`), so a caller with an
      API key can pass `RoleAuthorizationMiddleware` (D30's answer 12).
      Decided as D31 (2026-12-19, with the proposed answers; see
      [D31 in detail](conformance/decisions.md#d31-roles-for-api-keys-and-keys-from-an-activity)),
      with keys looked up by an activity and the roles header closed to
      clients. Done when "Implement D31" below is.
- [x] Implement D31, in this order (done 2026-12-19, #153, #154, #155):
  - [x] The core (prepared 2026-12-19): the roles header only where nobody
        authenticated and `roles_header` is set (answer 1); roles on named
        keys (`{key, roles}` in a map, `name=key:role1|role2` in
        `OCTOPUS_API_KEYS`) and their load checks; the caller's roles in the
        request context, from each auth middleware; `RoleAuthorizationMiddleware`
        reading them; the lookup activity (`activity`; `key_sha256`, `header`,
        `route`, `method` in; `client_id` and `roles`, or null, out; static
        and environment keys first; 503 when it fails or is missing, logged
        without the hash; never a job, a trace or a log line), with
        `cache_seconds` (found callers only, at most 10 000); `roles` as an
        audit field and `_injected_roles`.
      - The core: `CALLER_ROLES` (`roles`) in the context, set by both auth
        middlewares; `RoleAuthorizationMiddleware.trust_roles_header`, set
        when the blueprint gives `roles_header`; `ApiKeys` is now a struct
        (`listed`, `named`, `roles`); `KeyLookup`, `KeyCaller`,
        `api_key_sha256`, `KEY_LOOKUP_CACHE_MAX`; the 503 is
        `ApiKeyLookupFailed`, and the lookup activity's own error, when
        the middleware's `exceptions` name it, answers as mapped (503
        without a code). `cache_seconds` must be a whole number, 0 or more,
        refused at load otherwise. `roles` joins the audit field names;
        `apply_caller` gains `roles`, and `RouteRequest` a `roles` field.
      - Already passed through so the workspace builds: the C ABI's
        `octopus_call_route` and the Python binding's `call_route` read
        `roles`, and the Rust SDK's host passes its context's `roles`
        (its activities get `_injected_roles`).
      - Tests: the core's unit tests (roles on keys, both forms and their
        refusals; roles recorded by both auth middlewares; the header only
        with `roles_header` and never for an authenticated caller; the
        lookup: input without the key, static keys first, unknown 401,
        cache, failing, nonsense and missing 503, a mapped exception;
        `cache_seconds` at load), the engine's `_injected_roles`. .NET's
        `OnTheCoreTheBuiltInsAreTheCores` sets `roles_header`, and
        `TheRolesHeaderCountsOnlyWhenTheBlueprintNamesIt` checks the
        bypass is closed on the core.
      - Left open for the hosts step (done below): the Python SDK always
        handed the core a `roles_header`, and neither .NET nor Python
        carried `roles` between core middlewares or gave `_injected_roles`.
  - [x] .NET, Rust and Python on the core (prepared 2026-12-19): their
        hosts pass the roles through and run the lookup activity through
        their executors; the Python SDK hands the core what its middleware
        read. The Python engine came with it, as the two share the
        middleware classes.
      - .NET: `roles` joins `CoreMiddleware.ContextKeys`, so a key's roles
        reach the role check; declared routes give activities
        `_injected_roles`. The lookup activity runs through the core's
        executor, as `exceptions:` activities do.
      - Python: `parse_api_keys` returns `ApiKeys` (`listed`, `named`,
        `roles`) and replaces `configured_api_keys`; the load checks
        `cache_seconds`. Bearer sets `request.state.roles`;
        `ApiKeyAuthMiddleware` gives a key's roles and, with `activity`,
        runs the lookup in Python on both engines (`core_config` is None
        then, so the middleware's `exceptions` map the activity's error;
        503 `ApiKeyLookupFailed` otherwise), with the 10 000 cap on
        `cache_seconds`. `RoleAuthorizationMiddleware.roles_header`
        defaults to None and is sent to the core only when given.
        `_core_request` and the post-response context carry `roles`; the
        Python engine's routes give `_injected_roles`.
      - Rust: nothing to change past the core step.
      - Tests: `python/tests/test_d31_roles.py` (both engines: key roles
        from the blueprint and the environment, a token's roles, the
        header rule, the lookup, its cache, 503s and a mapped error, load
        refusals); `D31RolesTests.cs`; `rust/tests/d31_roles_test.rs`.
  - [x] Go and Java, each by its own tests (prepared 2026-12-19). Both
        close the roles-header bypass: the header counts only when the
        blueprint gives `roles_header` and nobody authenticated.
      - Go: `NamedKey` stays as it was (comparable, so v1 code still
        builds); the roles come in the new `APIKeys` (`Listed`, `Named`,
        `Roles`) from `ReadAPIKeys`, `ReadAPIKeysFrom` and
        `ReadAPIKeysEnv`, and `ParseAPIKeys*` keep their signatures
        without the roles. `CacheSeconds` makes the load check (a JSON
        blueprint's whole numbers count). `CallerRoles` (`roles`) in the
        gin context, set by both auth middlewares;
        `ApiKeyAuthMiddleware.KeyRoles` and `SetLookup`;
        `NewApiKeyLookupFailed`, `APIKeySHA256`, `KeyLookupCacheMax`;
        `RoleAuthorizationMiddleware.TrustRolesHeader`. The lookup's own
        error maps as a step's does (its name in the Unwrap chain, or a
        part of its message), 503 without a code.
      - Java: `Caller.ApiKeys` gains `roles` (the two-argument
        constructor stays); `Caller.readApiKeysEnv`, `cacheSeconds`,
        `rolesFromClaims`; `LiveRequestContext.roles`;
        `ApiKeyAuthMiddleware` `keyRoles`, `lookupActivity`,
        `cacheSeconds`, `apiKeySha256`, `staticCaller`;
        `ApiKeyLookupFailedException`; `RoleAuthorizationMiddleware`
        trusts the header only once `setRolesHeader` names one. Java's
        direct middleware errors don't apply an `exceptions:` entry's
        code or message, so the lookup builds the mapped error itself.
      - Tests: `go/tests/d31_roles_test.go`, `D31RolesTest.java`; the
        header tests in `role_middleware_test.go` and
        `BlueprintRulesTest` now name the header, and the env tests
        no longer refuse `a=key:role`.
  - [x] The visualizer's approve call, which sends `X-User-Roles`
        (answer 1). No code change: it posts to `/signal/{job}`, which
        matters only for `await_signal` steps, refused at load until D24.
        The header counts where the blueprint names `roles_header`, and a
        reviewer's token carries its own roles; `blueprint-reference.md`'s
        "Roles" says so.
  - [x] The public docs and `blueprint-reference.md`, with the releases
        (correcting "a caller with an API key has none"). A major in each
        SDK (Go stays v1): each "Upgrading to" says the roles header no
        longer counts without `roles_header`, and how to keep a gateway's.
        Prepared 2026-12-19 in the D31 release, below.
- [x] Java: a middleware's `exceptions` entry answers its refusals
      (prepared 2026-12-20, found while implementing D31 in Java). Up to
      6.0.0 only the entry's activity ran: the client got the middleware's
      own code and message, unlike the core, Go and Python. Now
      `MiddlewarePipeline.processPre` answers with the entry's `code`,
      `message` and `headers` (`LiveMiddleware.answered`), and the entry's
      activity sees that answer, as in the core. `MiddlewareExceptionConfig`'s
      `code` defaults to 0 (not given) in place of 400, so an entry without
      one keeps the error's own; a step's failure still answers 400. This
      also fixes D31's lookup: an activity error mapped without a `code`
      answered 400, not 503. Ships in Java 7.0.0, which isn't on Central
      yet. Tests: `MiddlewareExceptionsTest`.
- [x] Publish the D31 release (prepared 2026-12-19; published but for
      Java, checked 2026-12-21). Majors, as for D30: the roles header no
      longer counts without `roles_header`, and new load refusals.
      - Published: the crates and Rust 5.0.0 on 2026-12-20 from `b322652`,
        so they carry #159, #160 and #162 too; PyPI `octopus-core` 0.8.0
        and `octopus-live-wire` 7.0.0 on 2026-12-20; NuGet 6.0.0 on
        2026-12-19 from `4baa924`, before #159, #160 and #162 (so without
        the visualizer's export, the failed end's code or the long form's
        refusal: 7.0.0 brings the first two, and waits); `go/v1.6.0` on
        `d8a7dfc`.
      - Not published: Java 7.0.0, as Central still serves 5.0.0. See
        "Publish Java `octopus-live-wire`" above, which stays open.
      - `octopus-live-core` and `octopus-live-ffi` 0.8.0, and the Python
        binding `octopus-core` 0.8.0: D31 (roles on keys, `OCTOPUS_API_KEYS`
        with roles, the lookup activity and `cache_seconds`, the roles
        header rule, `roles` in the audit and `_injected_roles`), and the
        refusal of `await_signal`'s long form (in the crates and the C
        library only: the PyPI binding 0.8.0 was built before it, and
        Python refuses `await_signal` itself). The C contract stays
        version 1: `octopus_call_route` reads an optional
        `roles`. For the core crate's own users, the API key parser returns
        an `ApiKeys` struct, and `RouteRequest` gains `roles`.
      - Rust SDK `octopus_live_engine` 5.0.0, on core 0.8.0.
      - Python `octopus-live-wire` 7.0.0, pinning `octopus-core==0.8.0`.
      - .NET `OctopusLiveWire` 6.0.0, carrying core 0.8.0's library.
      - Java `octopus-live-wire` 7.0.0 (pom, README, example poms, root
        README); see "Publish Java `octopus-live-wire`" above.
      - Go `go/v1.6.0`. Not v2: a Go major means a new module path.
      Each README's "Upgrading to" section says what can break and what's
      new; `blueprint-reference.md` has "Roles". Lockfiles change only in
      their version lines; `python/uv.lock` is relocked on `octopus-core`
      0.8.0 once it's on PyPI.

      By hand, on `main` after the merge:
      1. crates.io, each needing the one before it:
         ```sh
         cd core && cargo publish -p octopus-live-core && cargo publish -p octopus-live-ffi
         cd ../rust && cargo publish
         ```
      2. PyPI: run `python-wheels` on `main` with `publish`; the `pypi`
         deployment uploads `octopus-core` 0.8.0, then `pypi-wire` uploads
         `octopus-live-wire` 7.0.0. Then relock `python/uv.lock`
         (`uv lock --upgrade-package octopus-core` in `python/`) in a
         follow-up PR. Done 2026-12-20: both on PyPI, and the lock
         relocked on 0.8.0.
      3. NuGet: run `ffi` on `main` with `publish`, then approve the
         `nuget` deployment.
      4. Maven: run `java` on `main` with `publish`, approve the `maven`
         deployment, then press *Publish* at central.sonatype.com (if
         Central's limits allow; otherwise the Java item above stays open).
      5. Go:
         ```sh
         git fetch origin && git tag go/v1.6.0 origin/main && git push origin go/v1.6.0
         GOPROXY=https://proxy.golang.org go list -m github.com/martinkatamba/octopus_live_engine/go@v1.6.0
         ```
         If the proxy times out, retry after a few minutes.
- [x] Publish the Python D24 release (prepared 2026-12-21; published and
      checked 2026-12-21): D24 in Python,
      on the core (#169, merged as `e10ad2a`). A major, as D24 decided: a
      blueprint that waits loads on the core (7.0.0 refused it), and a
      paused request answers `202`.
      - Published: `python-wheels` from `08d504c` (#170), uploads done
        18:01–18:03 UTC. Checked on PyPI: `octopus-core` 0.9.0 with seven
        wheels (macOS x86_64 and arm64, manylinux and musllinux x86_64
        and aarch64, Windows x64), `octopus-live-wire` 8.0.0 (wheel and
        sdist, pinning `octopus-core==0.9.0`), and `octopus-live-engine`
        still 1.3.0. `python/uv.lock` relocked on 0.9.0 in a follow-up PR;
        the SDK's tests pass on the published wheel.
      - Python binding `octopus-core` 0.9.0: built on core 0.9.0 (D24),
        with `Engine.paused_answer`, `call_result`, `call_signal` and
        `call_webhook`. PyPI had 0.8.0; the crates have had 0.9.0 since the
        D24 release.
      - Python `octopus-live-wire` 8.0.0, pinning `octopus-core==0.9.0`.
        Its README's "Upgrading to 8.0.0" says what can break and what's
        new.
      - Not in this release: the old name `octopus-live-engine` stays
        1.3.0 (it requires `octopus-live-wire>=1.3.0`), so its job only
        warns. Go has D24 in `go/v1.7.0`; Java doesn't have it yet, and
        Java 7.0.0 is still the item above.

      By hand, on `main` after the merge:
      1. PyPI: run `python-wheels` on `main` with `publish`; the `pypi`
         deployment uploads `octopus-core` 0.9.0, then `pypi-wire` uploads
         `octopus-live-wire` 8.0.0 (it pins the core exactly, so it waits
         for the first).
      2. Relock `python/uv.lock` on `octopus-core` 0.9.0 (`uv lock
         --upgrade-package octopus-core` in `python/`) in a follow-up PR,
         which also drops "Not released yet" from the README.
- [x] Publish the D24 release (prepared 2026-12-21; published and
      checked 2026-12-21). Majors, as D24 decided: a paused request answers
      `202`, and new load refusals.
      - Published: the crates and Rust 6.0.0 from `bde9a5b` (08:18–08:25
        UTC); NuGet 7.0.0 from the same commit, pushed 08:59 UTC and served
        from 09:06.
      - `octopus-live-core` and `octopus-live-ffi` 0.9.0: D24 (the long
        form of `await_signal`, webhook waits, the paused answer, the
        lookup, signal and webhook routes, `Engine::call_*`), and the
        refusal of a condition or branches on a wait step. The C contract
        stays version 1: `octopus_paused_answer`, `octopus_call_result`,
        `octopus_call_signal` and `octopus_call_webhook` are additions.
      - Rust SDK `octopus_live_engine` 6.0.0, on core 0.9.0.
      - .NET `OctopusLiveWire` 7.0.0, carrying core 0.9.0's library.
      - Not in this release: Python, Go and Java, which don't have D24 yet.
        The Python binding stays `octopus-core` 0.8.0 (its lockfile now
        records core 0.9.0, as it builds from this checkout); don't run
        `python-wheels` with `publish`. Java 7.0.0 is still the item
        above.
      Each README's "Upgrading to" section says what can break and what's
      new. Lockfiles change only in their version lines.

      By hand, on `main` after the merge:
      1. crates.io, each needing the one before it:
         ```sh
         cd core && cargo publish -p octopus-live-core && cargo publish -p octopus-live-ffi
         cd ../rust && cargo publish
         ```
      2. NuGet: run `ffi` on `main` with `publish`, then approve the
         `nuget` deployment.
- [x] Export the visualizer's picture as PNG, SVG or PDF (planned 2026-12-19,
      asked for on the visualizer): the blueprint, and a job's executed
      path when one is open, so it can go into a ticket, a review or a
      document. In the core's page first
      (`core/crates/octopus-core/src/visualizer_template.html`, which the
      core-backed SDKs serve), then Go's and Java's copies
      (`go/pkg/adapters/inbound/visualizer_html.go`,
      `java/src/main/resources/visualizer.html`).
      - Three exports: PNG, SVG and PDF (settled 2026-12-20).
        - PNG and SVG with `@antv/x6-plugin-export`, loaded from the CDN
          as `@antv/x6` 2.18.1 is, so the page stays one file.
        - PDF through the browser's print dialog, with a print stylesheet:
          the picture fitted to the page and the side panels hidden. No
          PDF library.
      - The picture is the canvas as the user has arranged it (settled
        2026-12-20): the orientation they switched to and the steps
        where they dragged them, not a fresh layout. The whole graph is
        exported, so zooming in or panning doesn't cut steps off.
      - A header on the picture: workflow and version, and for a job its
        ID, state, HTTP code and when it ran.
      - The PDF lists each step's timings under the picture, for a job
        (settled 2026-12-20): step, state and `duration_ms`, in the order
        the steps ran, then the compensations that ran and theirs. A
        blueprint's PDF has no list, as nothing ran.
      - No job data in the picture or the list: no inputs, outputs or
        claims, only names, states, timings and the end's code. The
        inspector's panel isn't exported.
      - Tests: `examples/python/visualizer_export` (an order whose card can
        be declined) and its Robot suite, which CI runs on both Python
        engines, so on the core's page and Python's own: each export for a
        blueprint and for a job that rolled back, a switched orientation and
        a dragged step, and no payload in the picture or the sheet. The
        `job` block has a unit test in the core, Go, Java and Python.
      - Built 2026-12-20, in all four pages: the core's, Python's own
        engine's (`workflow_visualizer.py`, which the plan missed), Go's and
        Java's.
        - The timings come from a `job` block the diagram now carries when a
          job is open: `job_id`, `status`, `status_code` (D29's, null before
          the job is answered), `started_at`, `finished_at`, `duration_ms`
          and `timings` (each trace's `step_id`, `status`, `started_at`,
          `duration_ms` and `attempts`, in the order recorded). No
          payloads, errors or claims. Added in the core, Go, Java and
          Python's own engine; an addition, so `CONTRACT_VERSION` stays 1.
        - Only the core records a trace for a compensation
          (`<step>.compensation`), so only the core-backed SDKs list the
          compensations' timings.
        - X6's export plugin (`@antv/x6-plugin-export` 2.1.6) clones and
          styles the SVG; the page drops the zoom from the clone, frames the
          whole graph, adds the background and the header, and draws the
          PNG at twice the size (less for a huge graph). The PDF's picture
          has no header of its own: the sheet's title above it is the
          header.
        - Ships in each SDK's next minor.
      - Not now: an export the server renders (a route returning PNG, for
        CI or docs). It needs a headless browser in every SDK.
- [x] Decide D32, job IDs and repeats (decided 2026-12-22, with the
      proposed answers; see
      [D32 in detail](conformance/decisions.md#d32-job-ids-and-repeats)).
      Found by the tutorial (its issues 13 and 19, below) and reproduced on
      Python 8.0.0: `X-Request-ID` and `X-Correlation-ID` become job IDs,
      so unrelated requests sharing a trace get the first one's answer and
      their work is skipped; a repeat isn't checked against its caller or
      body; and after a restart the same ID runs again and overwrites the
      stored job. Done when "Implement D32" below is.
- [x] Implement D32, in this order:
  - [x] The core (prepared 2026-12-22; see "Implemented in the core"
        under D32): job IDs from `X-Job-ID` and the body's `job_id` only
        (`choose_job_id` and the security audit's dispatch); the caller
        (D30's `auth`, `client_id`, `user_id`) and the payload's SHA-256
        (canonical JSON, before injections) kept with the job, in a hidden
        data key that answers and the visualizer leave out, and that a
        wait's `input` keeps (the tutorial's 34, below, is the same trap
        for `_auth_claims`); the replay
        cache, then the store, checked before a run; `422 JobIdReused`,
        `409 JobIdInUse` and `409 JobInProgress`; a waiting job's paused
        `202` again; failed and rolled-back jobs replayed too (answer 3);
        a stored job never overwritten. The same from code (`execute` /
        `initiate` with a `job_id`), with no caller. Tests in `engine.rs`:
        `a_repeated_job_id_replays_only_for_the_same_caller_and_request`,
        `a_repeat_after_a_restart_is_found_in_the_store_and_never_overwrites_it`,
        `a_failed_job_replays_its_failure`,
        `a_running_job_id_is_refused_and_a_paused_one_answers_202_again`,
        `initiate_checks_a_repeated_job_id_too`,
        `a_wait_that_keeps_only_its_input_still_knows_who_started_it` (the
        tutorial's 34, fixed with it).
  - [x] .NET, Rust and Python on the core (prepared 2026-12-22; see "In
        the hosts" under D32): `X-Job-ID` and the body's `job_id` only,
        read before query and path values are merged in; `/initiate`
        answers a refusal as the routes do; .NET's routes save nothing
        over a replayed or refused job, and .NET's and Python's middleware
        refusals no longer store a failed job over the one `X-Job-ID`
        names. Tests: Rust `test_job_ids_come_only_from_x_job_id_or_the_body`
        and `test_a_repeated_job_id_replays_only_the_same_request`; .NET
        `JobIdTests`; Python `test_job_ids.py`.
  - [x] Go, the Python engine and Java, each in its own pipeline manager
        (prepared 2026-12-22; see "In the other engines" under D32): the
        same candidates, origin, checks and refusals as the core; Java's
        cache scoped by workflow, method and route; Java's
        `CorrelationIdMiddleware` ID no longer a job ID; Go's wait keeps
        `_auth_claims` and the origin (the tutorial's 34; Java and the
        Python engine have no waits). Tests: Go `d32_job_ids_test.go`;
        Python `test_job_ids.py`, now on both engines; Java
        `D32JobIdTest`.
  - [x] Cases where the runner can send headers and a caller (prepared
        2026-12-23): 051, a tracing header that isn't the job ID; 052, a
        changed body (`422`) and another route (`409`); 053, another
        caller (`409`); 054, a repeat after a restart. 021 stays. The
        runners gained the `restart` action and the `options` case key;
        the core runner runs middleware and declared routes, and the Java
        runner sends requests. 054 found .NET's `/execute` recording its
        route after the run (fixed with it).
  - [x] The public docs (prepared 2026-12-23): "Job IDs and repeats" in
        `blueprint-reference.md` (where IDs come from, the answers to a
        repeat, refusals, the store after a restart), the README's job ID
        line, and the job ID text in `declarative-api-guide.md`,
        `architecture.md` and the Go README.
  - [x] The releases: a major in each SDK (Go stays v1). Each
        "Upgrading to" says tracing headers and `?job_id=` no longer pick
        the job, and a repeat can now be refused. Prepared 2026-12-23 in
        "Publish the D32 release", below.
- [x] Publish the D32 release (prepared 2026-12-23). Majors, as D32
      decided: a request carrying only a tracing header now runs instead of
      replaying, a repeat can be refused, and a failed job replays its
      failure.
      **Published 2026-12-23:** crates.io `octopus-live-core` and
      `octopus-live-ffi` 0.10.0 and `octopus_live_engine` 7.0.0, NuGet
      8.0.0 and `go/v1.8.0`. Then the tutorial found issue 36 (a retry with
      a refreshed token refused), so PyPI and Maven were held, and the fix
      is prepared as patches (2026-12-23): core and ffi 0.10.1, Rust
      7.0.1, .NET 8.0.1 and `go/v1.8.1`, with Python 9.0.0 (pinning
      `octopus-core==0.10.1`) and Java 8.0.0 taking it before their first
      release. Patches, not majors: a refusal D32 doesn't call for becomes
      the replay it promises ("before anything is injected"), and nothing
      that worked changes. A job a bearer caller started on a 0.10.0
      engine keeps its old fingerprint, so its retry after the upgrade
      stays `422`. Case 055.
      **The patches, published 2026-12-23:** crates.io
      `octopus-live-core` and `octopus-live-ffi` 0.10.1 and
      `octopus_live_engine` 7.0.1, NuGet 8.0.1, `go/v1.8.1`, and PyPI
      `octopus-core` 0.10.1 and `octopus-live-wire` 9.0.0. `python/uv.lock`
      is relocked on `octopus-core` 0.10.1 and the README no longer says
      "Not released yet" (2026-12-24).
      Maven 8.0.0 published 2026-12-23 from `03b9fe5` (deployment
      `9e44bdd2`); the first round's deployment, from before the fix, was
      dropped. Central's monthly release limit is reached; publishing works
      through its grace period, to 2027-01-11.
      What was prepared for the first round, kept for the record:
      - `octopus-live-core` and `octopus-live-ffi` 0.10.0, and the Python
        binding `octopus-core` 0.10.0: D32 (job IDs from `X-Job-ID` and the
        body only, the origin under `_job_origin`, the claim, cache and
        store checks, the three refusals, a wait's `input` keeping
        `_auth_claims` and the origin), and the visualizer drawing jumps.
        The C contract stays version 1: the FFI is unchanged. For the core
        crate's own users: `request_origin`, `is_job_id_refusal`,
        `job_id_refusal_of` and the `JOB_*` constants.
      - Rust SDK `octopus_live_engine` 7.0.0, on core 0.10.0.
      - Python `octopus-live-wire` 9.0.0, pinning `octopus-core==0.10.0`,
        D32 on both engines. Its README says "Not released yet" until the
        relock.
      - .NET `OctopusLiveWire` 8.0.0, carrying core 0.10.0's library.
      - Java `octopus-live-wire` 8.0.0 (pom, README, example poms, root
        README); see "Publish Java `octopus-live-wire`" above.
      - Go `go/v1.8.0`. Not v2: a Go major means a new module path.
      Each README's "Upgrading to" section says what can break and what's
      new; `blueprint-reference.md` has "Job IDs and repeats". Lockfiles
      change only in their version lines; `python/uv.lock` is relocked on
      `octopus-core` 0.10.0 once it's on PyPI.

      By hand, on `main` after the merge:
      1. crates.io, each needing the one before it:
         ```sh
         cd core && cargo publish -p octopus-live-core && cargo publish -p octopus-live-ffi
         cd ../rust && cargo publish
         ```
      2. PyPI: run `python-wheels` on `main` with `publish`; the `pypi`
         deployment uploads `octopus-core` 0.10.0, then `pypi-wire` uploads
         `octopus-live-wire` 9.0.0 (it pins the core exactly, so it waits
         for the first). Then relock `python/uv.lock` (`uv lock
         --upgrade-package octopus-core` in `python/`) in a follow-up PR,
         which also drops "Not released yet" from the README.
      3. NuGet: run `ffi` on `main` with `publish`, then approve the
         `nuget` deployment.
      4. Maven: run `java` on `main` with `publish`, approve the `maven`
         deployment, then press *Publish* at central.sonatype.com (if
         Central's limits allow; otherwise the Java item above stays open).
      5. Go:
         ```sh
         git fetch origin && git tag go/v1.8.0 origin/main && git push origin go/v1.8.0
         GOPROXY=https://proxy.golang.org go list -m github.com/martinkatamba/octopus_live_engine/go@v1.8.0
         ```
         If the proxy times out, retry after a few minutes.
- [x] Decide D33, what middleware gives activities (decided 2026-12-24,
      as proposed; see
      [D33 in detail](conformance/decisions.md#d33-what-middleware-gives-activities)).
      The tutorial's 14 and 27, below, traced in every engine: a token's
      claims reach the data under their bare names, which a body can also
      send (every engine), and a middleware refusal's activity gets every
      request header, credentials included (Python, both engines, and
      Java). Done when "Implement D33" below is.
- [x] Implement D33, in this order (prepared 2026-12-24; see
      "Implemented" under D33):
  - [x] The core: `apply_injections` writes a mapper's keys as
        `_injected_<name>` only; `apply_caller` adds `_injected_user_id`.
        Test in `engine.rs`:
        `a_tokens_claims_reach_activities_under_injected_names_only`.
  - [x] .NET, Rust and Python on the core: .NET's `InjectAuthContext` and
        the Python router (both engines) stop writing bare names and the
        extra claim copies; Python's `handle_exception` gives a refusal's
        activity the core's input (no `headers`, `query_params`). Tests:
        Python's `test_d33_middleware_values.py` (both engines).
  - [x] Go, Java and Python's own engine: the same injections; Java's
        `LiveMiddleware.handleException` drops `headers`, `query_params`
        and `data`. Tests: Go's `d33_middleware_values_test.go`, Java's
        `MiddlewareExceptionsTest.theEntrysActivityNeverGetsTheCredentials`
        and `InjectionTest`.
  - [x] Conformance: case 056 (claims and the caller under `_injected_*`
        only; a body's `user_id` and `roles` stay the body's).
  - [x] The examples whose activities or conditions read claims under bare
        names, and the reference (what activities get from middleware, and
        what a refusal's activity gets, which is half of the tutorial's
        5). Each README's "Upgrading to" comes with the release.
  - [x] The release: majors (core 0.11.0, Python 10.0.0, .NET 9.0.0, Rust
        8.0.0, Java 9.0.0, `go/v1.9.0`). Prepared 2026-12-24; see
        "Publish the D33 release".
- [ ] Publish the D33 release (prepared 2026-12-24). Majors, as D33 says:
      an activity reading a claim under its bare name reads
      `_injected_<name>` instead, and a refusal's activity loses `headers`
      and `query_params`. It also carries D34 and D35, the load refusals
      (D3's operators, `jump_to`, Python's models and `tooling`) and the
      tutorial's fixes listed under "Fix what the tutorial found".
      - `octopus-live-core` and `octopus-live-ffi` 0.11.0, and the Python
        binding `octopus-core` 0.11.0. The C contract stays version 1:
        `octopus_call_route` takes an optional `user_id`, and nothing else
        in the FFI changes. For the core crate's own users:
        `WorkflowBlueprint::step_mask_config` and `mask_value_for_step_id`,
        `ExecutionState::compensation_failed`, `KNOWN_OPERATORS` and
        `is_known_operator`.
      - Rust SDK `octopus_live_engine` 8.0.0, on core 0.11.0.
      - Python `octopus-live-wire` 10.0.0, pinning `octopus-core==0.11.0`.
        Its README says "Not released yet" until the relock.
      - .NET `OctopusLiveWire` 9.0.0, carrying core 0.11.0's library.
      - Java `octopus-live-wire` 9.0.0 (pom, README, example poms, root
        README). Central's monthly release limit was reached on
        2026-12-23; publishing works through its grace period, to
        2027-01-11 (see "Publish the D32 release").
      - Go `go/v1.9.0`.
      Each README's "Upgrading to" section says what can break and what's
      new. Lockfiles change only in their version lines; `python/uv.lock`
      is relocked on `octopus-core` 0.11.0 once it's on PyPI.

      By hand, on `main` after the merge:
      1. crates.io, each needing the one before it:
         ```sh
         cd core && cargo publish -p octopus-live-core && cargo publish -p octopus-live-ffi
         cd ../rust && cargo publish
         ```
      2. PyPI: run `python-wheels` on `main` with `publish`; the `pypi`
         deployment uploads `octopus-core` 0.11.0, then `pypi-wire` uploads
         `octopus-live-wire` 10.0.0. Then relock `python/uv.lock` (`uv lock
         --upgrade-package octopus-core` in `python/`) in a follow-up PR,
         which also drops "Not released yet" from the README.
      3. NuGet: run `ffi` on `main` with `publish`, then approve the
         `nuget` deployment.
      4. Maven: run `java` on `main` with `publish`, approve the `maven`
         deployment, then press *Publish* at central.sonatype.com.
      5. Go:
         ```sh
         git fetch origin && git tag go/v1.9.0 origin/main && git push origin go/v1.9.0
         GOPROXY=https://proxy.golang.org go list -m github.com/martinkatamba/octopus_live_engine/go@v1.9.0
         ```
- [x] Decide D34 (decided 2026-12-24: #189 merged), what a rollback answers (proposed 2026-12-24, from the
      tutorial's 11 and 12; see decisions.md). Implemented on its branch
      the same night with cases 059 and 060; it ships with the D33
      release.
- [x] Decide D35 (decided 2026-12-24: #191 merged), what isn't retried (proposed 2026-12-24, from the
      tutorial's 8; see decisions.md). Implemented on its branch the same
      night with case 063; it ships with the D33 release.
- [x] Decide D36 (decided: #195 merged), a step's catch-all (proposed
      2026-12-24, from the tutorial's 37; see decisions.md). Implemented on
      its branch the same day with case 065; it ships in the D36 release.
- [x] Decide D37 (decided: #196 merged), what a signal must hold (proposed
      2026-12-25, from the tutorial's 33). In the core and Go with case
      066; it ships in the D36 release.
- [x] Decide D38 (decided: #197 merged), waits kept with the jobs
      (proposed 2026-12-25, from the tutorial's 32). In the core and Go;
      it ships in the D36 release.
- [x] Decide D39 (decided: #198 merged), a timed-out call is stopped where
      it can be (proposed 2026-12-25, from the tutorial's 9). In the core
      and Python; it ships in the D36 release.
- [x] Publish the D36 release (prepared 2026-12-25; published 2026-12-26
      except Java 10.0.0, below). Majors: a step's
      catch-all now answers (D36), a persistent store's paused jobs resume
      after a restart (D38), and Python cancels a timed-out coroutine (D39).
      It also carries D37 (`fields` on a wait) and the tutorial's fixes for
      9, 30, 32, 33 and 37.
      - `octopus-live-core` and `octopus-live-ffi` 0.12.0, and the Python
        binding `octopus-core` 0.12.0. The C contract stays version 1:
        nothing in the FFI changes. For the core crate's own users:
        `IWaitStore` and `IStateStore::waits` (default `None`),
        `deadline::activity_time_left`, `Suspension::to_kept`/`from_kept`
        and its `kept` and `wait_step` fields, `WorkflowStep::source`,
        `SignalWait::fields`, `SignalField`, `SignalWait::check_data` and
        `ERR_SIGNAL_DATA`. The binding adds `activity_time_left()`.
      - Rust SDK `octopus_live_engine` 9.0.0, on core 0.12.0.
      - Python `octopus-live-wire` 11.0.0, pinning `octopus-core==0.12.0`.
      - .NET `OctopusLiveWire` 10.0.0, carrying core 0.12.0's library.
      - Java `octopus-live-wire` 10.0.0 (D36 only; pom, README, example
        poms, root README).
      - Go `go/v1.10.0` (D36, D37, D38).
      Each README's "Upgrading to" section says what can break and what's
      new. Lockfiles change only in their version lines; `python/uv.lock`
      is relocked on `octopus-core` 0.12.0 once it's on PyPI (it still
      pins 0.10.1 until the 0.11.0 relock lands).

      By hand, on `main` after the merge (as for the D33 release):
      1. crates.io: `cd core && cargo publish -p octopus-live-core && cargo
         publish -p octopus-live-ffi`, then `cd ../rust && cargo publish`.
      2. PyPI: run `python-wheels` on `main` with `publish` (`octopus-core`
         0.12.0, then `octopus-live-wire` 11.0.0).
      3. NuGet: run `ffi` on `main` with `publish`, approve `nuget`.
      4. Maven: run `java` on `main` with `publish`, approve `maven`, then
         *Publish* at central.sonatype.com.
      5. Go: `git tag go/v1.10.0 origin/main && git push origin go/v1.10.0`.
- [x] Not published as Java 10.0.0 (D36): folded into the D45 release
      (Java 11.0.0 carries 9.0.0, 10.0.0 and D45; see "Publish the D45
      release" under D45). Was: Publish Java 10.0.0 to Maven Central;
      Central still has 8.0.0.
- [x] Decide D40 (decided: #200 merged), Python refuses the core's open
      SQLite files (proposed 2026-12-26, from the tutorial's 30). In the
      core and the binding; it ships in the D40 release.
- [x] Publish the D40 release (prepared and published 2026-12-26). Python's major: on
      the core, `sqlite3.connect` on the job store the core has open in the
      process is refused with `octopus_core.JobStoreInUse` (D40), where it
      could crash the process. With it, the last of the tutorial's issues
      (30) is fixed.
      - `octopus-live-core` and `octopus-live-ffi` 0.13.0, and the Python
        binding `octopus-core` 0.13.0. The C contract stays version 1. The
        core crate adds `sql_backend::open_sqlite_files()`; the binding
        adds `sqlite_files()` and `JobStoreInUse`.
      - Python `octopus-live-wire` 12.0.0, pinning `octopus-core==0.13.0`.
      - Rust SDK `octopus_live_engine` 9.1.0: on core 0.13.0 (its pin
        `^0.12.0` doesn't take 0.13.0), nothing else changes.
      - .NET, Java and Go don't change: .NET's next release carries the
        new library, and nothing in it changes for .NET.
      `python/uv.lock` is relocked once `octopus-core` 0.13.0 is on PyPI.

      By hand, on `main` after the merge:
      1. crates.io: `cd core && cargo publish -p octopus-live-core && cargo
         publish -p octopus-live-ffi`, then `cd ../rust && cargo publish`.
      2. PyPI: run `python-wheels` on `main` with `publish` (`octopus-core`
         0.13.0, then `octopus-live-wire` 12.0.0).
- [x] Decide D41 (decided: #202 merged), an app's shutdown lets go of
      the job store (proposed 2026-12-26, from the tutorial's 38). In the
      core, the binding and Python; it ships in the D41 release.
- [x] Publish the D41 release (prepared and published 2026-12-26). A minor: on the core,
      an app from `create_api_app` closes the engine's SQLite store at the
      end of its shutdown, and the engine opens it again if it's used
      (D41). With it, the tutorial's 38 is fixed.
      - `octopus-live-core` and `octopus-live-ffi` 0.14.0, and the Python
        binding `octopus-core` 0.14.0. The C contract stays version 1:
        nothing in the FFI changes. The core crate adds
        `IStateStore::close` (default nothing), `SqlBackend::close` and
        `Engine::close_state_store`; the binding adds
        `Engine.close_store()`.
      - Python `octopus-live-wire` 12.1.0, pinning `octopus-core==0.14.0`;
        it adds `engine.close()`.
      - Rust SDK `octopus_live_engine` 9.2.0: on core 0.14.0 (its pin
        `^0.13.0` doesn't take 0.14.0), nothing else changes.
      - .NET, Java and Go don't change.
      `python/uv.lock` is relocked once `octopus-core` 0.14.0 is on PyPI.

      By hand, on `main` after the merge:
      1. crates.io: `cd core && cargo publish -p octopus-live-core && cargo
         publish -p octopus-live-ffi`, then `cd ../rust && cargo publish`.
      2. PyPI: run `python-wheels` on `main` with `publish` (`octopus-core`
         0.14.0, then `octopus-live-wire` 12.1.0).
- [x] Decide D42 (decided: #204 merged), closing waits for the jobs'
      last writes (proposed 2026-12-26, from the rest of the tutorial's 38,
      found on 12.1.0). In the core, the binding and Python; it ships in
      the D42 release.
- [x] Publish the D42 release (prepared and published 2026-12-26). A minor: on the core,
      closing the store (an app's shutdown, `engine.close()`) first waits up
      to 10 s for the work requests left in the background, so their writes
      don't open the file again (D42). It also makes a refused request's
      job ID unique on Python's own engine. With it, the tutorial's 38 is
      fixed.
      - `octopus-live-core` and `octopus-live-ffi` 0.15.0, and the Python
        binding `octopus-core` 0.15.0. The C contract stays version 1:
        nothing in the FFI changes. The core crate adds `CLOSE_WAIT`,
        `Engine::close_state_store_within`,
        `IAsyncActivityDispatcher::wait_idle` (default: doesn't wait) and
        `PipelineManager::wait_idle`; the binding's `close_store` takes a
        `wait` and returns whether the work had finished.
      - Python `octopus-live-wire` 12.2.0, pinning `octopus-core==0.15.0`;
        `engine.close(wait=10.0)` returns a bool.
      - Rust SDK `octopus_live_engine` 9.3.0: on core 0.15.0 (its pin
        `^0.14.0` doesn't take 0.15.0), nothing else changes.
      - .NET, Java and Go don't change.
      `python/uv.lock` was relocked on 0.15.0 with D43's branch.

      By hand, on `main` after the merge:
      1. crates.io: `cd core && cargo publish -p octopus-live-core && cargo
         publish -p octopus-live-ffi`, then `cd ../rust && cargo publish`.
      2. PyPI: run `python-wheels` on `main` with `publish` (`octopus-core`
         0.15.0, then `octopus-live-wire` 12.2.0).
- [x] Decide D43 (decided: #206 merged), a route can take files
      (proposed 2026-12-26). In Python (both engines), with
      `python-multipart` as a new dependency; it ships in the D43 release.
- [x] Publish the D43 release (prepared and published 2026-12-27). A major for Python
      only: a route with `files:` takes `multipart/form-data` and refuses a
      JSON body (415), and a mistake in `files` fails the load (D43).
      - Python `octopus-live-wire` 13.0.0, still pinning
        `octopus-core==0.15.0`; it adds `file_bytes`, `file_path`,
        `discard_file`, `UploadedFile` and `UploadGone`, and requires
        `python-multipart>=0.0.18`.
      - The core, the binding, the FFI, Rust, .NET, Java and Go don't
        change.

      By hand, on `main` after the merge:
      1. PyPI: run `python-wheels` on `main` with `publish`. The `pypi`
         deployment finds `octopus-core` 0.15.0 already there and uploads
         nothing (it warns), then `pypi-wire` uploads `octopus-live-wire`
         13.0.0.
- [x] Decide D44 (decided: #208 merged), a retried upload is the same
      request (proposed 2026-12-27, the tutorial's issue 39). In the core
      and Python; it ships in the D44 release.
- [x] Publish the D44 release (prepared and published 2026-12-27). A minor for the core,
      a major for Python: a retried upload under the same `X-Job-ID` gets
      the first answer instead of `422 JobIdReused`, and a client-sent
      `_uploads` is dropped (D44). With it, the tutorial's 39 is fixed.
      - `octopus-live-core` and `octopus-live-ffi` 0.16.0, and the Python
        binding `octopus-core` 0.16.0. The C contract stays version 1:
        nothing in the FFI changes. The core crate adds
        `pipeline_manager::UPLOADS`.
      - Python `octopus-live-wire` 14.0.0, pinning `octopus-core==0.16.0`.
      - Rust SDK `octopus_live_engine` 9.4.0: on core 0.16.0 (its pin
        `^0.15.0` doesn't take 0.16.0), nothing else changes.
      - .NET, Java and Go don't change.
      `python/uv.lock` was relocked on 0.16.0 after the publish.

      By hand, on `main` after the merge:
      1. crates.io: `cd core && cargo publish -p octopus-live-core && cargo
         publish -p octopus-live-ffi`, then `cd ../rust && cargo publish`.
      2. PyPI: run `python-wheels` on `main` with `publish` (`octopus-core`
         0.16.0, then `octopus-live-wire` 14.0.0).
- [x] Decide D45 (decided: #211, #212 and #213 merged), files on every
      SDK: the core reads `files` at load, takes a route's multipart body
      and keeps the files, for Rust and .NET (cases 067, 068); Go and Java
      read the body themselves. It ships in the D45 release.
- [x] D45 for Go: native multipart, a store, `_uploads` in the
      fingerprint (D44), the OpenAPI form, `FileBytes`/`FilePath`/
      `DiscardFile` and `UploadGone` (410); 067 and 068 pass on Go.
- [x] D45 for Java: the same; 067 and 068 pass on Java, and no engine is
      pending for them. Java's route matching took a named regex group for
      each path parameter, which can't hold `_`, so a `{order_id}` route
      never matched; it uses positional groups now.
- [x] Publish the D45 release (prepared 2026-12-28): partly published.
      crates.io has `octopus-live-core` 0.17.0 and `octopus_live_engine`
      10.0.0, and NuGet has `OctopusLiveWire` 11.0.0. PyPI's `octopus-core`
      0.17.0 and `octopus-live-wire` 14.1.0, and the tag `go/v1.11.0`,
      weren't published (checked 2026-12-29): they're folded into the D46
      release (Python 15.0.0 on `octopus-core` 0.18.0, and `go/v1.12.0`).
      Java 11.0.0 is still to publish; it's in "Publish the D46 release".
      Was: Majors for Rust, .NET
      and Java, a minor for the core and Go: a route with `files:` takes
      `multipart/form-data` and refuses a JSON body (415), and a mistake in
      `files` fails the load, on every SDK (D45).
      - `octopus-live-core` and `octopus-live-ffi` 0.17.0, and the Python
        binding `octopus-core` 0.17.0. The C contract stays version 1: the
        FFI adds `octopus_route_files`, `octopus_upload_take`,
        `octopus_upload_too_large`, `octopus_upload_path`,
        `octopus_upload_discard` and `octopus_call_route_upload`, and
        changes none. The core crate adds the `uploads` module,
        `crypto::random_bytes`, `APIEndpointConfig::files`/`files_error`,
        `RouteRequest::uploads`, `routes::run_upload_route`,
        `routes::upload_refused`, `Engine::upload_owner` and
        `Engine::call_route_upload`.
      - Rust SDK `octopus_live_engine` 10.0.0, on core 0.17.0; it adds
        `file_bytes`, `file_path`, `discard_file`, `UPLOAD_GONE` and
        `RouteConfig::upload_owner`. A struct literal of
        `APIEndpointConfig` or `RouteConfig` needs `..Default::default()`.
      - Python `octopus-live-wire` 14.1.0, pinning `octopus-core==0.17.0`;
        a single file's default `max_count` stays out of the core's
        blueprint. Python's own engine doesn't change.
      - .NET `OctopusLiveWire` 11.0.0, carrying core 0.17.0's library; it
        adds `UploadedFiles`, `UploadedFile` and `UploadGone`.
      - Java `octopus-live-wire` 11.0.0 (D36 and D45, with the route
        matching fix; pom, README, example poms, root README). Its
        README's install snippet said 9.0.0, which was never published.
      - Go `go/v1.11.0`.
      Each README's "Upgrading to" section says what can break and what's
      new. Lockfiles change only in their version lines; `python/uv.lock`
      is relocked on `octopus-core` 0.17.0 once it's on PyPI.

      By hand, on `main` after the merge:
      1. crates.io: `cd core && cargo publish -p octopus-live-core && cargo
         publish -p octopus-live-ffi`, then `cd ../rust && cargo publish`.
      2. PyPI: run `python-wheels` on `main` with `publish` (`octopus-core`
         0.17.0, then `octopus-live-wire` 14.1.0).
      3. NuGet: run `ffi` on `main` with `publish`, approve `nuget`.
      4. Maven: run `java` on `main` with `publish`, approve `maven`, then
         *Publish* at central.sonatype.com.
      5. Go: `git tag go/v1.11.0 origin/main && git push origin go/v1.11.0`.
- [x] The .NET tutorial's open issues (its `OPEN_DOTNET_ISSUES.md`, 20 open
      on `OctopusLiveWire` 11.0.0, 2026-12-29). They ship in the next .NET
      major; each fix has a test in `Octopus.LiveEngine.Tests`.
      - [x] D1: YamlDotNet 18.1.2 (GHSA-r5w3-c3gf-w53h is fixed there). The
        converters take the deserializer reading the file
        (`ReadYaml(parser, type, rootDeserializer)`).
      - [x] D11: engines loading at the same moment no longer share a
        deserializer (the converters kept one in a `static` field).
      - [x] D9: an alias can name an anchor in another route, and merge keys
        (`<<`) work. A file that uses either is expanded once
        (`BlueprintYaml.ExpandAliases`), and the core is given the expanded
        YAML: its reader has no anchors.
      - [x] D8: `LoadBlueprintsFromDirectory` and `LoadBlueprintFile` throw on
        a missing folder or file, a YAML mistake (naming the file and the
        line) and a file without `workflow_name`; a folder with a bad file
        adds none of its blueprints.
      - [x] D5: mounting the routes throws when a route's `input_model` or
        `output_model` names no registered model, as Python's app does.
      - [x] D14: a blueprint's middlewares guard every workflow's routes
        (proposed D46). The routes run the core's one chain, every
        blueprint's declarations in load order, through
        `BuildEngineMiddlewarePipeline`; the core, Go and Python keep each
        declaration, and run an exact repeat once.
      - [x] D15: on a refusal, the middlewares before the one that refused run
        their `after` step (D15's onion order), so an audit listed first
        records the `401`.
      - [x] D16: a post-request entry honours `includes` on the core and Go,
        as on Python and Java.
      - [x] D12: the reference says only Python records a refusal as a job.
      - [x] D6: a declared route's body that isn't a JSON object is `400
        MalformedJsonException` before any job, as on Go and Rust (Python's
        routes without `input_model` too).
      - [x] D7: the global handler answers an error no entry matched with
        empty `details`.
      - [x] D3: the timeline's steps use Python's names (`step_id`,
        `activity`, `duration_ms`, `input`, `output`, `error`, ...).
      - [x] D2: `EngineOptions.JsonSerializerOptions`, by default the app's
        JSON options, writes the records activities return and names the
        registered models' fields in the API docs.
      - [x] D19: `EngineOptions.ApiDocs` sets the docs' title, version,
        description and contact.
      - [x] D20: a route that can wait lists `202` and the paused body, and
        the workflow's `result`, `signal` and `webhook` routes are in the
        docs (the core's route list says which routes can wait,
        `can_wait`).
      - [x] D13: `EngineOptions.JwtSecret`, `ApiKeys` and `Environment`, and
        `OctopusLiveEngine.SetCoreEnvironmentVariable`, set what the core
        reads as its environment variables (`octopus_set_env`; the core's
        `env::var` checks them before the process's).
      - [x] D17: `EngineOptions.StorePath`, a SQLite file over every
        blueprint's `persistence:`, which keeps waits
        (`octopus_set_state_store`).
      - [x] D18: `StorePath`'s docs and the README say not to open the store
        in the app's process (the reference already did).
      - [x] D4: a body that doesn't fit the `input_model` (its DataAnnotations
        and its nested models' too) answers `422 {"detail": [{type, loc,
        msg, input}]}` before any job, and an answer that doesn't fit the
        `output_model` fails the job with a plain 500 (`OutputModelError`),
        as in Python.
      - [x] D10: an activity's `CancellationToken` is cancelled when its
        step's `timeout_seconds` runs out (`octopus_activity_time_left`).
- [x] Decide D46 (decided: #216 merged, and #220 to `main`), middlewares
      are the app's: every declaration applies where its paths say, on any
      workflow's route; two set up differently are two middlewares; an
      exact repeat runs once; a post-request entry keeps to its `includes`.
      In the core, Go and Python's own engine; it ships in the D46 release.
- [x] Publish the D46 release (prepared and published 2026-12-29). Majors for Python,
      Rust and .NET, a minor for the core and Go: a request can be refused
      or recorded by a middleware another blueprint declared, or by a
      second declaration that was dropped (D46), and .NET fixes the
      tutorial's 20 open issues (a load that throws, models that check the
      body, a non-object body answering `400`, ...).
      - `octopus-live-core` and `octopus-live-ffi` 0.18.0, and the Python
        binding `octopus-core` 0.18.0. The C contract stays version 1: the
        FFI adds `octopus_set_state_store`, `octopus_set_env` and
        `octopus_activity_time_left`, adds `workflow` and `entry` to each
        link of `octopus_middleware_chain` and `can_wait` to each route of
        `octopus_declared_routes`, and changes none. The core crate adds
        the `env` module, `routes::route_can_wait`,
        `ChainLink::source` and `ResponseAuditMiddleware::includes`.
      - Rust SDK `octopus_live_engine` 11.0.0, on core 0.18.0; its API
        doesn't change.
      - Python `octopus-live-wire` 15.0.0, pinning `octopus-core==0.18.0`;
        it carries 14.1.0, which didn't reach PyPI.
      - .NET `OctopusLiveWire` 12.0.0, carrying core 0.18.0's library.
      - Go `go/v1.12.0`, carrying `go/v1.11.0` (D45), which wasn't tagged.
      - Java: nothing new; 11.0.0 (D36, D45) was published with it.
      Each README's "Upgrading to" section says what can break and what's
      new; the reference's "from its release after 11.0.0" now says
      12.0.0. Lockfiles change only in their version lines;
      `python/uv.lock` was relocked on 0.18.0 after the publish.

      By hand, on `main` after the merge:
      1. crates.io: `cd core && cargo publish -p octopus-live-core && cargo
         publish -p octopus-live-ffi`, then `cd ../rust && cargo publish`.
      2. PyPI: run `python-wheels` on `main` with `publish` (`octopus-core`
         0.18.0, then `octopus-live-wire` 15.0.0).
      3. NuGet: run `ffi` on `main` with `publish`, approve `nuget`.
      4. Maven (Java 11.0.0): run `java` on `main` with `publish`, approve
         `maven`, then *Publish* at central.sonatype.com.
      5. Go: `git tag go/v1.12.0 origin/main && git push origin go/v1.12.0`.
- [x] Publish the D47 release (prepared and published 2026-12-30; Java
      12.0.0 is its own item, below). Majors for Python,
      Rust, .NET and Java, a minor for the core and Go: `?raw=1` on a
      declared route answers raw only to a tooling caller (D47), a refused
      request is a job of its own (D48), stored jobs keep an entry's
      `headers` (the tutorial's D26), and .NET fixes the tutorial's second
      list (the models, D21–D24; the 504 on a cancelled activity, D25).
      - `octopus-live-core` and `octopus-live-ffi` 0.19.0, and the Python
        binding `octopus-core` 0.19.0. The C contract stays version 1 and
        the FFI doesn't change. The core crate adds `RecordsRefusals`,
        `REFUSAL_STEP` and `PipelineManager::state_store`; its SQL and
        DuckDB stores gain the `error_headers` column.
      - Rust SDK `octopus_live_engine` 12.0.0, on core 0.19.0; its API
        doesn't change.
      - Python `octopus-live-wire` 16.0.0, pinning `octopus-core==0.19.0`.
      - .NET `OctopusLiveWire` 13.0.0, carrying core 0.19.0's library.
      - Java `octopus-live-wire` 12.0.0 (D47; pom, README, example poms,
        root README).
      - Go `go/v1.13.0`.
      Each README's "Upgrading to" section says what can break and what's
      new; the reference's "from its release after 12.0.0" now says
      13.0.0. Lockfiles change only in their version lines;
      `python/uv.lock` was relocked on 0.19.0 after the publish.

      By hand, on `main` after the merge:
      1. crates.io: `cd core && cargo publish -p octopus-live-core && cargo
         publish -p octopus-live-ffi`, then `cd ../rust && cargo publish`.
      2. PyPI: run `python-wheels` on `main` with `publish` (`octopus-core`
         0.19.0, then `octopus-live-wire` 16.0.0).
      3. NuGet: run `ffi` on `main` with `publish`, approve `nuget`.
      4. Maven (Java 12.0.0): run `java` on `main` with `publish`, approve
         `maven`, then *Publish* at central.sonatype.com.
      5. Go: `git tag go/v1.13.0 origin/main && git push origin go/v1.13.0`.
- [x] Publish the D49 release (prepared and published 2026-12-31). A major for .NET
      only: on a route with `files` no middleware is given the body and the
      payload check's size limit no longer refuses an upload the route
      allows (D49), and a files route's `input_model` checks the form's
      fields (the tutorial's D28); the docs list the form's fields and the
      route's refusals (D30).
      - .NET `OctopusLiveWire` 14.0.0, carrying core 0.19.0's library,
        which doesn't change. No other SDK changes.
      The .NET README's "Upgrading to 14.0.0" says what can break; the
      reference's "from its release after 13.0.0" now says 14.0.0.

      By hand, on `main` after the merge: run `ffi` on `main` with
      `publish`, approve `nuget`.
- [x] Publish the visualizer fix (prepared and published 2027-01-01). Patches: the
      diagram draws a refused request with the guards failed (the .NET
      tutorial's D31, the Python tutorial's #40; #232). No answer changes.
      - `octopus-live-core` and `octopus-live-ffi` 0.19.1, and the Python
        binding `octopus-core` 0.19.1. The C contract stays version 1 and
        the FFI doesn't change.
      - Rust SDK `octopus_live_engine` 12.0.1, requiring core 0.19.1.
      - Python `octopus-live-wire` 16.0.1, pinning `octopus-core==0.19.1`.
      - .NET `OctopusLiveWire` 14.0.1, carrying core 0.19.1's library.
      - Go `go/v1.13.1`.
      - No Java release: its check has no effect until Java records
        refusals, and it goes out with Java's next release.
      Each README's "Upgrading to" section says what's fixed. Lockfiles
      change only in their version lines; `python/uv.lock` was relocked
      on 0.19.1 after the publish.

      By hand, on `main` after the merge:
      1. crates.io: `cd core && cargo publish -p octopus-live-core && cargo
         publish -p octopus-live-ffi`, then `cd ../rust && cargo publish`.
      2. PyPI: run `python-wheels` on `main` with `publish` (`octopus-core`
         0.19.1, then `octopus-live-wire` 16.0.1).
      3. NuGet: run `ffi` on `main` with `publish`, approve `nuget`.
      4. Go: `git tag go/v1.13.1 origin/main && git push origin go/v1.13.1`.
- [ ] Java 12.0.0 on Maven Central (D47). Its `java` publish run started
      2026-12-31; it's out once *Publish* is clicked at central.sonatype.com
      and Central lists 12.0.0 (it listed 11.0.0 when the rest went out).
- [x] The .NET tutorial's second list (its `OPEN_DOTNET_ISSUES.md` on
      `OctopusLiveWire` 12.0.0, 2026-12-30): the models. They ship in .NET
      13.0.0, each with a test in `ModelChecksTests`.
      - [x] D21: mounting the routes throws for a route's model
        System.Text.Json can't build (`CheckRouteModelsCanBeRead`), and the
        check catches every exception, so such a model never fails an
        answer after the steps have run.
      - [x] D22: the steps get the checked `input_model`, written with the
        app's JSON options (Python's `model_dump()`).
      - [x] D24: a field the model can't be built without (a constructor
        parameter without a default, a `required` member, `[JsonRequired]`)
        is `missing` when a body or an answer leaves it out.
      - [x] D23: the docs list the `422` (`HTTPValidationError`) and the
        models' `required` fields and DataAnnotations as JSON Schema.
      - [x] D18: the reference, the README and `StorePath` say to read the
        jobs through `engine.StateStore`.
- [ ] Java takes a body that isn't JSON as no fields unless it starts with
      `{` or `[` (`readJsonBody`); the other SDKs answer `400
      MalformedJsonException` for any body that isn't a JSON object.
- [ ] Java's middlewares are the app's (D46): Java still builds a pipeline
      per blueprint, so a blueprint's middleware doesn't guard another
      workflow's route, as .NET's didn't up to 11.0.0.
- [ ] The core's YAML reader has no anchors or aliases, so a Rust app's
      blueprint can't use them (.NET expands them before the core sees
      them). Python, Go and Java read them.
- [ ] Python's `load_blueprints_from_directory` prints a file it can't read
      and goes on, and returns quietly for a folder that isn't there, as .NET
      did before its D8 fix.
- [x] The .NET tutorial's second list (`OctopusLiveWire` 12.0.0,
      2026-12-30): stored jobs and timeouts. They ship in core
      0.19.0, .NET 13.0.0, Python 16.0.0 and `go/v1.13.0`.
      - [x] D26: an `exceptions` entry's `headers` are kept with the job
        (`error_headers`, a JSON object) in the core's SQL stores (all four
        dialects) and DuckDB, Go's SQL stores and Python's own SQL,
        SQLite, DuckDB and Redis stores. A database from before the column
        gets it when a store opens it.
      - [x] D25: on .NET, an attempt whose token has fired fails as the
        core's `ActivityTimeout` (504), whatever the activity threw.
- [ ] Java's SQL store keeps an `exceptions` entry's `headers` with the job
      (D26): `RelationalSqlStateStore` has no column for them, so a repeated
      job ID replayed from the store answers without them.
- [ ] Close the core's other stores' files too (D41): DuckDB keeps its
      file open until the engine is dropped. Its connection would need to
      reopen on use, as SQLite's does.
- [x] A raw answer needs the tooling rule (D47, decided by #224, from
      the .NET tutorial's D27 on `OctopusLiveWire` 12.0.0): a declared
      route answers `?raw=1` only for a caller the tooling rule lets in, in
      Rust, .NET, Python's two engines, Go and Java; anyone else gets the
      normal answer. It ships in Python 16.0.0, Rust 12.0.0, .NET 13.0.0,
      Java 12.0.0 and `go/v1.13.0`.
- [ ] .NET's own SQLite next to the core's (D40): `Microsoft.Data.Sqlite`
      on the job store in the engine's process has the hazard Python's
      `sqlite3` had, with no hook to refuse it. The reference warns.
- [x] A refusal is a job (D48, decided by #226, from the .NET tutorial's
      D12 on `OctopusLiveWire` 12.0.0): the core (so Rust, .NET and Python
      on the core) and Go record a request a blueprint's middleware refuses
      as a failed job `job-mw-...`, answer with its `X-Job-ID` and give it
      to the audit; Python's own engine files it under the route's
      workflow. It ships in core 0.19.0, Python 16.0.0, Rust 12.0.0, .NET
      13.0.0 and `go/v1.13.0`.
- [ ] Java records a refusal as a job (D48): `job-mw-...`, `FAILED` at
      `ingress_guards`, listed with the route's workflow, with `X-Job-ID`
      on the answer and the job ID in the audit.
- [x] The .NET tutorial's third list (its `OPEN_DOTNET_ISSUES.md` on
      `OctopusLiveWire` 13.0.0, 2026-12-31): file uploads. They ship in .NET
      14.0.0, each with a test in `UploadChecksTests`.
      - [x] D29: a route with files reads its own body (D49, decided by #230). Of
        the core's built-ins only the payload check is given a body, and on
        a route with `files` none is; the route sets its cap before the
        middlewares run. A caller they refuse is answered without the body
        being read, and a body over the cap isn't read.
      - [x] D28: a files route's `input_model` checks the form's text
        fields (422 before any job, the files let go), taking a number or a
        bool from its text as pydantic does, and the steps get the checked
        model. The docs' form lists the model's fields before the files.
      - [x] D30: the docs list a files route's `400`, `413` and `415`
        (`UploadRefused`, the shape they're answered with), and its `422`
        with an `input_model`.
- [ ] A files route's body isn't the payload check's (D49) in Python's two
      engines, Rust, Go and Java: they still give it the multipart body, so
      its size limit and `require_json_body` apply to an upload.
- [ ] Python's docs list a files route's `400`, `413` and `415`, as .NET's
      do (the tutorial's D30).
- [x] The visualizer draws a refused request with the guards failed (the
      .NET tutorial's D31, the Python tutorial's #40, both on core 0.19.0).
      A refusal's job has one step, `ingress_guards`, failed (D48), but
      the diagram drew the guards passed: it marked them failed only when
      an `exceptions` entry's name was in the job's error message, and a
      rate limit's "Rate limit exceeded. Quota: ..." names none. The core
      now marks them failed when the trace has `ingress_guards` failed,
      and Go and Java do the same (Java once it records refusals);
      Python's own engine already did (a `job-mw-` job). Pinned by
      `a_refused_request_draws_the_guards_failed` (core),
      `TestARefusedRequestDrawsTheGuardsFailed` (Go) and
      `A_refusal_is_a_job_of_its_own` (.NET). Ships in core 0.19.1, Rust
      12.0.1, Python 16.0.1, .NET 14.0.1 and Go v1.13.1.
- [ ] Waits in a host's own store (D38): Python's store objects and
      .NET's `IStateStore` keep jobs but not waits. They would need wait
      callbacks across the binding and the C ABI.
- [ ] Java's background steps (`async: true`) ignore `retry_policy` and
      `timeout_seconds`: they go to the dispatcher, which calls the
      activity once. The core, Go and Python retry them. Found
      2026-12-24 while writing D35.
- [ ] Cancel a timed-out call on the core (the tutorial's 9): the core
      abandons it, so a Python coroutine, a Rust activity or a .NET one
      runs to its end. Needs a cancel hook through the C ABI (the
      activity callback gets a token it can check, or the host gets a
      "cancel" call). Documented in the reference meanwhile.
- [ ] Fix what the tutorial found (36 issues, 32 open). 1–31 were found with
      `octopus-live-wire` 7.0.0 and `octopus-core` 0.8.0, triaged
      2026-12-21 against `main`, and checked again by the tutorial on
      8.0.0, where each one its lessons pin still reproduces. 32–34 are
      about signals, new in 8.0.0, found in its Lesson 17 and triaged
      2026-12-22 by reading the code. The tutorial checked 9.0.0
      (built from source, 2026-12-23): 13, 19 and 34 are fixed, 35 is
      another signal issue, and 36 came with D32. On 9.0.0 with core
      0.10.1 (2026-12-24) 36 is fixed too, and of the 32 still open, 23
      reproduce; 1, 3–5, 15–17, 29 and 30 weren't checked again (their
      tests are in an archived version that no longer runs, or they have
      none). The open ones are in `OPEN_ISSUES.md` next to the full
      list, `octopus_live_wire_tutorials/python/LIBRARY_ISSUES.md`, in
      the tutorials folder next to this repo (not in it), with the lesson
      and test that pins each one; `ep01/octopus_live_wire_example/octopus-live-wire-issues.md`
      there has nine earlier ones that overlap. Go and Java weren't checked.
      Numbers are the tutorial's.
      - **Open on 12.1.0 (2026-12-26), prepared after it:**
        - [x] 38's rest (Python on the core), as D42 decided: an app shut
              down within about 0.3 s of a request let go of the store,
              then the request's background work (an async step, a
              post-request activity) wrote and opened it again. Closing
              now waits for that work, up to 10 s.
      - **Found on 12.0.0 (2026-12-26), prepared after it:**
        - [x] 38 (Python on the core), as D41 decided: an app's shutdown
              closes the core's SQLite store, which FastAPI's cache of
              inspected endpoints had kept open for the life of the
              process; `engine.close()` does it without an app.
      - **Open on 11.0.0 (2026-12-26), prepared after it:**
        - [x] 30 (Python on the core), as D40 decided: `sqlite3.connect`
              on the job store the core has open in the process is refused
              with `octopus_core.JobStoreInUse`, where it could crash the
              process. With it, none of the tutorial's issues is open.
      - **Found on 10.0.0 (2026-12-24), prepared after it:**
        - [x] 37 (every engine), as D36 proposes: a step's catch-all entry
              answers before the middlewares' entries and the global
              handler; it was never used. Case 065.
        - [x] 33 (core, Go), as D37 proposes: a person's wait can declare
              `fields`, checked before the wait is taken; data that doesn't
              fit answers `422 SignalDataInvalid` and the job keeps waiting.
              Case 066.
        - [x] 32 (core, Go), as D38 proposes: a paused job's wait is kept
              in the job store and read back when an engine starts, so a
              restart no longer strands it; taken once across engines.
        - [x] 9 (Python on the core), as D39 proposes: a timed-out
              `async def` activity is cancelled, as on Python's own engine.
        - [x] 30 (Python, docs): two copies of SQLite in one process can't
              share a file safely, which the library can't change; the
              README now shows the engine's read API (`get_execution_state`
              with traces, `list_execution_states`, `list_jobs`) and warns
              off `sqlite3` in-process, as the reference does.
      - **Prepared on `main` (2026-12-24, for the D33 release):**
        - [x] 14 and 27 (D33 above).
        - [x] 21, 22 and 25 (Python): an unmapped error answers 500
              whatever its message says (`error_status_code` no longer
              guesses, and the router answers with the code the job
              recorded); an answer that doesn't fit `output_model` fails
              the job (`FAILED`, 500, `error_type: OutputModelError`) and
              answers a plain 500 with that job's ID, never the data or
              the validation errors, with or without middlewares. Tests:
              `python/tests/test_unmapped_failures.py` (both engines).
        - [x] 1, 2 and 4 (every engine): a failure's answer carries the
              headers of the `exceptions` entry or global handler that
              mapped it (recorded on the job as `error_headers`; the SQL
              stores don't keep them, as the answer is built from the
              run); Python answers a failed job with the documented body
              (`error`, `detail`, `status_code`, `job_id`, `status`); a
              catch-all and the global handler record the error's own
              type and give it to their activity, not `*`. Case 057;
              `python/tests/test_error_answers.py` (both engines).
        - [x] 23 and 24 (the core, Go, Java; Python's own engine already
              mapped 23): a loop step's failed item fails the step with
              the item's own error, which its `exceptions`, the
              middlewares' and the global handler map as any step's (the
              core and Go wrapped it as "loop step '...' failed at item
              N: ...", which nothing matched); a loop step's
              `compensation` runs when a later step fails (no engine ran
              it). Case 058.
        - [x] 11 and 12, as D34 decides:
              a `compensate` step's `status_code` (400–599) is its answer,
              `error: Compensated` with the `reason` shown (the core and
              Go hid it); a failed compensation makes the job
              `compensation_failed: true` in its answer and the job lists,
              read from its `<step>.compensation` traces, which Go, Java
              and Python's own engine now record as the core does. Java
              and .NET no longer turn a stored `ROLLED_BACK` into
              `FAILED`. Cases 059 and 060; `python/tests/test_d34_rollback.py`.
        - [x] 6 and 7 (every engine): an operator no engine knows, in a
              `condition` or a `conditions` group, is refused at load, as
              D3 decided; a `jump_to` that names no step of its flow is
              refused at load (both used to load, then be false or
              ignored). Cases 061 and 062.
        - [x] 3 and 18 (Python): building the app refuses a route whose
              `input_model` or `output_model` names no registered model
              (it took any body); `OctopusLiveEngine(tooling=...)` raises
              `ValueError` naming the four modes for anything else (it
              behaved as `local`). Tests: `python/tests/test_load_refusals.py`,
              `python/tests/test_tooling_access.py`.
        - [x] 8, as D35 decides: an error
              an `exceptions` entry naming its type maps to a 4xx `code`
              isn't retried, in every engine (case 063). Python's own
              engine now runs a loop step's items under the step's
              `retry_policy` and `timeout_seconds`, as the others do.
        - [x] 10 (Python): the timeline shows each step's `attempts`, as
              every other host's did.
        - [x] 5 and 9 (docs): the reference shows what a step's entry's
              or the global handler's `activity` gets, and what a timeout
              stops in each engine (cancelling on the core is an item of
              its own above). Tests: `python/tests/test_d35_retries.py`,
              `go/tests/d35_retries_test.go`, Java's `RetriesTimeoutsTest`.
        - [x] 16 and 17 (every engine): a field a step masks is masked
              in every step's live events, not only that step's (each
              event was masked with its own step's fields alone); the
              step's own `mask_value` stays on its trace (the stored job
              re-masked every trace with the blueprint's), and a masking
              block without a `mask_value` no longer resets the blueprint's
              to `********`. Tests in each engine
              (`python/tests/test_step_masking.py`, both engines).
        - [x] 15 (docs): the Python and Go READMEs said an engine API key
              guards only the tooling; it guards `/execute`, `/initiate`
              and the declared routes too, in every SDK, as Java's README
              already said. The code is unchanged: loosening it would open
              routes that teams may rely on the key to close.
        - [x] 20 (the core, so Rust and Python on the core; Python's own
              engine): a store set in code wins over a blueprint's
              `persistence:` store, as the reference says. The core's
              `set_state_store` now marks the store as the host's, as
              `set_host_state_store` (which .NET uses) did; Python's own
              engine kept jobs in memory when `sqlite_path=` came without
              `store`. `python/tests/test_code_store_wins.py`.
        - [x] 28 (Python): middleware entries are matched by name, so a
              `post-request` hook listed first no longer swallows a
              `ResponseAuditMiddleware` entry.
        - [x] 29 (the core, Go, Java, Python's own engine): the
              visualizer's rate-limit label is built from the middleware's
              `limit` and `window_seconds` ("Quota: 5 req/30s").
        - [x] 30 (docs): the reference warns against reading a core-written
              SQLite store with another SQLite library in the same process.
              A read API for the store isn't added.
        - [x] 31 (Python): the API docs list the bearer and the API key
              schemes when both middlewares are there, as alternatives
              under `auth: any` and together under `auth: all`, with the
              engine key required beside them.
              `python/tests/test_host_fixes.py` covers 26, 28, 29 and 31.
        - [x] 26 (Python, both engines): the engine's auth check's refusals
              (no credential, 401; two, 400) are stored and listed like
              any middleware's refusal. The check was built without the
              engine's stores.
        - [ ] Only Python stores a middleware's refusal as a failed job.
              Go, Java, .NET and Rust answer it with an `X-Job-ID` and
              store nothing. Store them everywhere, or document that only
              Python does.
        - [x] 35 (the core, so Rust, .NET and Python; Go): a job's own
              webhook URL for a job the store doesn't have answers `404
              NotFound` and keeps nothing. Conformance `064`. Java and
              Python's own engine have no webhook waits.
        - [x] 32, the docs: the reference said only the in-memory stores
              lose paused jobs; it now says every store loses the waits
              (the job stays, `202` for ever, `404 NoSuspension`).
        - [ ] 32, the engines: keep waits (and kept early signals) in the
              job store and start their timers again when the engine
              starts. Needs a decision: the wait store for each store kind
              (SQLite, Postgres, Redis, the hosts' own), and which engine
              of several sharing a store restarts a timer. Marking stranded
              jobs `FAILED` at start-up instead would fail the jobs another
              engine sharing the store still holds.
        - [ ] 33: a signal's data isn't checked before the wait is taken.
              Needs a decision on where the check lives. Python checks a
              route's `input_model` with pydantic in the host; the core and
              Go only carry the name. Checking a signal in the host, before
              the core's call, would answer `422` (and show the model) to a
              caller the wait's `roles` refuse, since the core checks the
              caller and takes the wait in one call. Options: a core call
              that checks the caller and the open wait without taking it,
              then the host's model check, then the take; or a small field
              schema in the blueprint (`signal_fields: {approved: bool}`)
              the core checks itself, on every engine.
      - **Security first:** 13 and 19 (D32 above); 14, token claims copied
        into the data under bare names (`sub`, `roles`) that a body can
        also set (every engine, D33 above); 27, a middleware's
        `exceptions` activity gets every request header, `Authorization`
        and `X-API-Key` included (Python and Java, D33 above); 25, with
        any middleware an `output_model` failure is answered with every
        validation error, the data included (Python); 21, an unmapped error's code guessed from words
        in its message where the core answers 500 (Python).
      - **The core (so Rust, .NET and Python on the core), found in the
        code:** 1, `exceptions[].headers` and `global_handler.headers`
        parsed but never sent; 4, the global handler's activity gets
        `error_type: "*"`; 6, an unknown operator loads and is false (D3
        already decided to refuse it at load; prepared above); 7, a `jump_to`
        to a missing step loads and is ignored (prepared above); 23, a loop step's failure
        skips its `exceptions` and the global handler, and its wrapped
        message reaches the client; 29, the visualizer's rate-limit label
        says "60 req/min" whatever the limit (also in Python's own
        engine's page); 11, `compensate: true` always answers 500 (a
        `status_code` on it, as D29 gave `settle`, needs a decision).
      - **The core, likely (not traced yet):** 9, a timed-out attempt
        runs on; 12, a failed compensation leaves the job `ROLLED_BACK`;
        16, a field masked on one step shows in the live stream after it;
        17, a step's own `mask_value` is ignored; 24, a loop step's
        `compensation` never runs; 26, the engine's own auth refusals get
        an `X-Job-ID` but aren't in `/api/jobs`.
      - **Signals (D24), the core, found in the code:**
        - 32, a restart strands every paused job, even in SQLite: the job
          record survives (`result/` still answers `202`), but its wait,
          its timeout and any kept early webhook signal don't, so a signal
          gets `404 NoSuspension`, the timeout never fires, and a late
          webhook is accepted and dropped. The core and Go ship only an
          in-memory suspension store (`MemorySuspensions`), no SDK sets a
          durable one, and nothing calls `restore_suspensions` at start.
          D24 keeps waits "in the suspension store", and the reference's
          "with the in-memory stores, a restart loses every paused job" is
          true of every store today. Needs suspensions and early signals
          in each job store (SQLite, Postgres, MySQL, SQL Server, Redis),
          re-armed at start; until then the reference should say waits
          are lost on every store.
        - 33, a signal's data isn't checked before the wait is taken: a
          misspelled field (`{"aproved": true}`) is taken as the decision,
          and a second signal gets `404 NoSuspension`. A model on the wait,
          checked first, answering `422` and leaving the job waiting, needs
          a decision.
        - 34, with `input:` on a wait, whoever started the job gets `403`
          from `result/` once it's done: `started_by` (`routes.rs`) reads
          `_auth_claims` from the job's data, and the resumed job keeps
          only the `input` fields and `job_id`. The `allow_self` check
          reads the same. Fix: the wait's `input` keeps the engine's own
          hidden keys (`_auth_claims`, D32's key), which D32 needs too.
          Fixed in the core with D32 (prepared 2026-12-22), and in Go
          with D32 in the other engines (prepared 2026-12-22).
        - 35, a webhook to a job's own URL
          (`/webhook/<name>/<job_id>`) is answered `202` and kept as an
          early signal for a job that doesn't exist, so a callback URL
          built wrong fails silently. Fix: on a job's own URL, keep an
          early signal only for a job the store has, else `404`.
      - **D32's own:** 36, a retry under the same `X-Job-ID` with a
        refreshed token was `422 JobIdReused`: the fingerprint took in the
        claims a bearer middleware copies under their bare names (`iat`
        and `exp` change with every token). Fixed in every engine by
        leaving out what middleware recorded: core 0.10.1 and the patches,
        published 2026-12-23, with Python 9.0.0 and Java 8.0.0 (see
        "Publish the D32 release" above).
      - **The Python SDK only:** 2, error bodies are `{"detail"}` where
        the core answers `{error, detail, status_code, job_id, status}`;
        3, an unregistered `input_model`/`output_model` checks nothing;
        10, attempts aren't in `/timeline`; 15, `get_fastapi_app(api_key=...)`
        guards the routes too, not only the tooling; 18, a misspelled
        `tooling` is read as `local`; 22, a response failing
        `output_model` answers 500 but the job records 200; 28, a hook
        listed before `ResponseAuditMiddleware` swallows it; 31, with a
        bearer and an API key middleware, OpenAPI lists only the bearer.
      - **Docs:** 5, the handler activity's input; 8, what stops a retry
        (a 4xx `status_code` on the exception); 30, reading the job store
        with Python's `sqlite3` in the engine's process can crash it; and
        15's README sentence, unless the code changes.
      - **Unclear:** 20, a store set in code loses to the blueprint's,
        though the reference says the code's wins.
      - Order: D32 first, with 34 (the same hidden keys), then D33 (14 and
        27), then the rest of the security group (25, 21), then 32 (waits
        that a restart loses), then the wrong answers (1, 2, 11, 22, 23),
        then typos that load (3, 6, 7, 18: load refusals, so majors), then
        the docs. 11 and 33 need decisions first.
- [ ] Draw jumps in the visualizer (found 2026-12-22 on the tutorial's
      shop, a `jump_to` in a `then` branch). The engine jumps, but no
      visualizer drew `jump_to`: the core's (so Rust, .NET and Python on
      the core) drew the jump step as an ordinary step linked to the next
      one, and dimmed it, since a step that only jumps leaves no trace. So
      the lit path stopped at the branch and started again at the target.
      Python's own engine reads `jump_to_step` (no such key) and
      `jump_to_step_index`; Go's and Java's pages only register the jump
      shape.
      - [x] The core (prepared 2026-12-22): a step with `jump_to`,
            `jump_to_step_index` or `rewind_to_step_index` (resolved as the
            engine does; a missing target is no jump) gets a dashed edge to
            its target, also back to an earlier step, and none to the next
            step. A step that only jumps is drawn with the jump shape, with
            `jump_to` in its data, and counts as run when the step before
            it ran and the job reached the target. A step with a condition
            or `settle` never jumps, as in the engine. Tests:
            `a_jump_is_drawn_to_its_target_and_lit_when_taken`,
            `a_jump_back_and_a_jump_to_nowhere_are_drawn_as_the_engine_runs_them`.
            No answers change: ships in each SDK's next minor.
      - [ ] Go's, Java's and the Python engine's pages, the same way.
