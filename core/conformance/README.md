# Conformance suite

Language-neutral cases that define how a live engine behaves. Every engine
runs the same blueprints with the same scripted activities, and one checker
compares the results with the expectations. The core (`../crates/octopus-core`)
must pass every case before it replaces an engine.

```
./run.sh            # Go, Rust, Python (both engines), .NET, Java and the core; writes results/report.md
./run.sh --strict   # exit 1 if any documented case fails (for CI)
```

Running it needs Go, Cargo, Python 3.11+, the .NET 8 SDK, and a JDK 17+
with Maven. The Python runner uses the repository's `.venv` when there is
one; set `PYTHON=...` to pick another interpreter, and `MVN=...` to pick
another Maven.

Java has its own engine. Its runner compiles against the SDK built from
`../../java`, and is gated like the others since it conforms (2026-12-13;
before then it was `check.py --report-only java`).

The .NET SDK runs on the core through its C ABI (`dotnet-core`), which
checks the binding as well.

The Python SDK runs twice: on its own engine (`python`), and on the core
(`python-core`, `run.py --engine core`, from 2026-12-21), which checks the
PyO3 binding and the SDK's routes as well. The second needs `octopus_core`
built from this checkout in the same Python (`cd ../bindings/python &&
maturin develop`); CI builds it. It had its own engine until 2026-11-29, when
that engine was dropped.

## Layout

```
cases/NNN_name/blueprint.yaml   an ordinary live-engine blueprint
cases/NNN_name/case.json        activity scripts, inputs and expectations
runners/{go,rust,python}/       one small program per engine (python: either of the SDK's engines)
runners/dotnet/                 the .NET SDK, on the core
runners/java/                   the Java SDK, on its own engine
runners/core/                   the core directly; requests go to the engine's route answers
check.py                        compares the runners' output with the cases
run.sh                          runs everything
```

## case.json

```json
{
  "description": "What the case shows.",
  "decision_needed": "Optional. Set when the behaviour is undocumented; see below.",
  "workflow": "workflow_name from blueprint.yaml",
  "activities": {
    "Flaky": [{"fail": "transient"}, {"return": {"ok": true}}],
    "Echo":  [{"echo": {"saw_amount": "amount"}, "return": {"done": true}}]
  },
  "runs": [
    {"input": {"amount": 5}, "expect": {"status": "COMPLETED", "data": {"ok": true}}}
  ]
}
```

**Activity scripts.** Each activity has a list of entries. Call *n* uses
entry *n*, and the last entry repeats once the list runs out. An entry
either fails or produces output:

- `fail`: the activity fails with this message. With `error_type` (and
  optionally `error_bases`, most specific first), it fails with an error of
  that type, in the language's own form: a Python class with those base
  classes, a .NET exception class deriving from them, a Go
  `OctopusMiddlewareError` with that `Cause` chain, or
  `[Type,Base,...:0] message` for the core.
- `echo`: `{output_key: input_field}` copies fields of the activity's input
  into its output. A missing field becomes `null`.
- `return`: fixed output. It is merged after `echo`.
- `delay_ms`: wait this long before failing or returning (to show that
  async steps are not awaited, for example).

**Runs.** Each run uses a fresh engine, unless the case sets
`"shared_engine": true`. Then all runs share one engine, and call counts
accumulate across runs. That is how cases test what happens when the same
`job_id` is sent twice.

For each run, the runner loads `blueprint.yaml`, registers the scripted
activities, and calls the engine's sync execute with `input`. It then reads
the job back from the state store, which gives the *stored* state that
history and the visualizer show. With `"wait_async": true` on a run, it waits
(up to 5 s) until no step is still `ASYNC_DISPATCHED` before reading.

With `"events": true`, the runner subscribes to the job's live events before
the run (the run's `input` must give a `job_id`) and records them. With
`"diagram": true`, the run executes nothing: the runner asks the visualizer
for the workflow's graph with no job, route or method named.

**Expectations.** Every key is optional:

| Key | Passes when |
|---|---|
| `status` | the final state's status equals it |
| `data` | every listed key is in the job data with that value (nested objects are compared as subsets; `1` equals `1.0`) |
| `data_absent` | none of these keys are in the job data |
| `lengths` | each key is a list of exactly this length |
| `traces` | the state has exactly this many traces, and each listed field matches, in order (`attempts` defaults to 1) |
| `calls` | each activity was called exactly this many times |
| `fields` | top-level state fields match (e.g. `{"error_code": 402}`) |
| `sequence` | the activities were called in exactly this order (all of them) |
| `error_contains` | the execute error, the state's `error`, or a trace's `error_message` contains this text |
| `text_absent` | none of these strings appear anywhere in the state (for masking) |
| `load_fails` | the blueprint is refused when it loads (no other key is checked) |
| `fields_match` | each top-level state field matches this regular expression in full (e.g. a job ID's format) |
| `events` | the job's events have exactly these names, in order, and each listed `data` matches as a subset |
| `diagram_nodes` | (a `diagram` run) the graph has nodes with these IDs |
| `diagram_nodes_absent` | (a `diagram` run) the graph has no nodes with these IDs |
| `stored` | the same keys, checked against the stored state instead of the state execute returned |
| `http_status`, `http_headers`, `http_headers_match`, `http_body`, `http_body_absent` | (a `request`) see [Signals, time and HTTP](#signals-time-and-http-d24) |

In `traces`, an object value such as `input_payload` is compared as a subset.

## Signals, time and HTTP (D24)

A paused job is checked by what happens to it next, so a run can list
actions to take after its execute (`then`), and before it (`before`). Each
action has its own `expect`, with the same keys as a run's. They run in
order, on the run's engine, and act on the run's job.

```json
{"input": {"amount": 120},
 "expect": {"status": "AWAITING_SIGNAL"},
 "then": [
   {"signal": {"name": "manager_approval", "data": {"approved": true}},
    "expect": {"status": "COMPLETED", "data": {"signal": {"name": "manager_approval"}}}},
   {"request": {"method": "GET", "path": "/api/v1.0.0/conf_x/result/{job_id}",
                "headers": {"X-API-Key": "conf-key"}},
    "expect": {"http_status": 200}}
 ]}
```

**Actions.**

- `signal`: `{"name", "data", "by"}` sends the job a signal through the
  engine's own API, as code would (no HTTP). `data` and `by` default to
  `{}`.
- `advance_clock_s`: lets this many seconds pass, for a wait's
  `timeout_seconds`. A runner moves the engine's clock if it has one that
  can move, and otherwise sleeps (so cases keep it under 2). It then reads
  the job once it is no longer `AWAITING_SIGNAL`, waiting up to 5 s.
- `request`: `{"method", "path", "headers", "query", "body"}` or
  `"raw_body"` instead of `body`, sent to the engine's HTTP host. The host
  runs in the runner's process; a socket is optional. `raw_body` is sent
  byte for byte, which a signed webhook needs (`verify.hmac_sha256` signs
  the raw body, and each language serializes JSON its own way). With
  `"settle": true` on the action, the runner then reads the job once it is
  no longer `AWAITING_SIGNAL` (up to 5 s), for a signal that resumes the
  job in the background.
- `restart`: `true` starts a new engine on the same state store, as after
  a process restart: the blueprint loaded and the activities registered
  again, with no replay cache, no claimed job IDs and a new HTTP host.
  Call counts carry on. Its entry has `state: null` and the run's job as
  `stored`. A runner gives the engines of a case that restarts a store
  of its own (an SDK's in-memory store) where the engine's own can't be
  handed on.

A run can also start with a `request` instead of `input`: the job then
starts through the HTTP host, as a client would start it.

The core has no HTTP host: its runner sends a request to the engine's route
answers (`Engine::call_execute`, `call_route` for a declared `api:` route,
`call_result`, `call_signal`, `call_webhook`), which the hosts build on,
checking the API key and running the blueprints' middleware chain
(`Middleware::before`) as a host would, and handing the route what the
middleware recorded about the caller. The Rust and Go runners send it
through the SDK's router, in process; the .NET and Java runners through
the SDK's own HTTP server, on a loopback port. The Java SDK has no
signals yet (D24), so its runner reports `signal` and `advance_clock_s`
as unsupported.

**`{job_id}`.** In a request's `path`, `headers`, `query` and body, and in
any expected string, `{job_id}` stands for the run's job: the `job_id` its
`input` names, else the one the engine made (the state's `job_id`, or the
answer's `X-Job-ID`). An action in `before` needs the job ID from `input`.

**Case keys.** `api_key` is the engine API key, for routes that need it.
`env` lists environment variables the runner sets before the engine loads,
for `verify.secret_env` (the values are test secrets, nothing real).
`options` sets engine options before it loads; the one used so far is
`{"allow_client_job_ids": true}`, which the Go, Rust and core runners
turn on (`AllowClientJobIDs`, `allow_client_job_ids`) so their engines
take a client's `X-Job-ID`, as Python, .NET and Java do by default (D32).

**Expectations** for a `request`, besides the usual keys (`stored` reads
the job back as usual):

| Key | Passes when |
|---|---|
| `http_status` | the answer's status code equals it |
| `http_headers` | each listed header (name in any case) has this value |
| `http_headers_match` | each listed header matches this regular expression in full |
| `http_body` | every listed key is in the answer's JSON body with that value (a subset, as `data`) |
| `http_body_absent` | none of these keys are in the answer's body |

`text_absent` also looks in the answer's body.

A runner whose engine or host can't do an action yet records
`{"unsupported": "<action>"}` for it, which fails like any mismatch; so
does an action missing from its `before` or `then` list.
Who calls a route with verified claims (a wait's `roles`, `allow_self`)
needs a test caller the runners can present; until the contract has one,
each SDK's own tests cover it.

## Runner contract

A runner takes the cases directory as its only argument and prints one JSON
object on stdout. It decides nothing; `check.py` does all the comparing.

```json
{"engine": "go", "cases": {"001_sequential_merge": [
  {"state": {"status": "COMPLETED", "data": {}, "traces": []},
   "stored": {"status": "COMPLETED", "data": {}, "traces": []},
   "error": null, "calls": {"StepA": 1}, "sequence": ["StepA"]}
]}}
```

The list has one entry per run. `state` is the engine's execution state,
serialized the way its REST API would serialize it. `error` is the execute
call's error, if there was one. Where a failed run throws instead of
returning its state (the .NET SDK), `state` is the job the engine stored. `stored` is the job read back from the state
store by its `job_id` (`null` if it isn't there). `calls` counts the calls of
each activity, and `sequence` lists every call in order. `events` lists a
run's `{"event", "data"}` when the run asked for them. If the blueprint fails
to load, the entry is `{"load_error": "..."}` instead, and a `diagram` run's
entry is `{"diagram": {"nodes": [node IDs]}}`.

A run with `before` or `then` adds a list of the same name, one entry per
action, each like a run's entry: `state`, `stored`, `error`, `calls` and
`sequence` (counted from the engine's start, so they grow), plus `http`
for a request: `{"status", "headers", "body"}`. For `advance_clock_s`, and
for a run that started with a `request`, `state` is the stored job.

A runner for another language only needs to produce this output.

The Java SDK, like .NET, throws when a run fails; its runner then reports
the job the engine stored as `state`. Java can't make an exception class at
run time without a library, so the runner compiles each scripted
`error_type` (with its `error_bases` as superclasses) with the JDK's
compiler. The engine's own output goes to stderr.

## Undocumented behaviour

A case with `decision_needed` covers behaviour that the docs
(`octopus_workflow_docs/docs/09-live-engine/overview.md`) don't define, where
the engines disagree. The same applies to a row of the docs' "Differences
between the SDKs" table: the core has to pick one behaviour. Its expectations are a proposal, not a rule. A mismatch
shows as ⚠️, is not counted as a failure, and is listed under "Needs a
decision" in the report.

Once the behaviour is decided:

1. Set the expectations to match the decision.
2. Delete `decision_needed`.
3. Document the behaviour.

From then on, a mismatch is a ❌.

## Pending cases

A decided behaviour that some engines don't implement yet has `pending`:

```json
"pending": {"until": "D24", "engines": ["go", "rust", "python", "dotnet-core", "java", "core"]}
```

For an engine in `engines`, a mismatch shows as ⏳ and doesn't count as a
failure; an engine not in the list is gated as usual. The engines are named
as their runners name them. An SDK that ships the behaviour takes itself
off the list in the same change, and the last one deletes `pending`. The
report lists an engine that already passes a case it is pending on, so it
can come off.

## Adding a case

1. Create `cases/NNN_short_name/`, using the next free number.
2. Write `blueprint.yaml` with a `workflow_name` no other case uses.
3. Write `case.json`. Assert what the docs promise and nothing incidental,
   such as timings or generated IDs.
4. Run `./run.sh`. If the engines disagree and the docs are silent, add
   `decision_needed`.
