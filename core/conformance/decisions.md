# Behaviour decisions

Rules for behaviour that the live engine docs left open, or where the docs'
"Differences between the SDKs" table showed the engines disagreeing. They
were decided on 2026-10-26; D10 onwards carry their own dates.

Each rule is enforced by the cases listed beside it. The core implements these
rules, and every SDK is held to them. Once an engine conforms, the rule moves
into the public docs (`octopus_workflow_docs/docs/09-live-engine/`).

| # | Rule | Cases | Engines to change |
|---|---|---|---|
| D1 | A step with both an `activity` and a `condition` runs its activity only when the condition holds. A false condition skips the step; the steps around it still run. | 002 | — |
| D2 | `rule:` expressions support `and`, `or`, `==`, `!=`, `<`, `<=`, `>`, `>=`. A rule that does not parse is refused when the blueprint loads; it is never evaluated as true or false. | 005, 029 | — |
| D3 | Live and Temporal blueprints share one condition language: `condition` (`field`/`variable`, `operator`, `value`, `then_steps`/`else_steps`), `branching_step`, `conditions` groups with `match: all` or `any`, `then`/`else`, and the Temporal engines' operator list (long names, with the short forms such as `gt` and `eq` as aliases). | 004, 015, 016, 018 | — |
| D4 | A compensation's output is merged into the job data, so the final state shows what was undone. | 014 | — |
| D5 | A field listed under `masking` is hidden everywhere the engine records or shows a job: the state that execute returns, the stored job's data and output, step traces, history, events, the visualizer, and the generic `/execute`, signal and error responses. Two things get the real value: activities, and the response of a declared `api:` route, which the engine passes to the host separately from the state (refined 2026-10-28, so a login route can return the token it issues). | 019, 020 | .NET |
| D6 | Sending the same `job_id` again replays the stored result of the first run; the steps do not run again. | 021 | — |
| D7 | The stored job records each async step's outcome: `ASYNC_COMPLETED`, or `ASYNC_FAILED` with the error. | 022, 023 | — |
| D8 | An `exceptions` entry matches an error by its type name or by a case-insensitive substring of its message. | 026 | — |
| D9 | `pivot: true` is supported and documented. Once a pivot step has run, the steps before it are no longer compensated if a later step fails. | 028 | — |
| D10 | When a step fails, only the steps that completed before it are compensated, newest first. The failed step's own compensation does not run: a step that fails part-way cleans up inside its own activity. Decided 2026-10-28. | 009, 027, 030 | — |
| D11 | The built-in middlewares behave as the core's do, in every SDK. The core gains what only Python had: `RoleAuthorizationMiddleware`, `require_json_body`, a 10 MB default body limit, `query:<name>` cache keys, and `tenant_id`/`username` claims as rate-limit keys. The client IP is the one the host derives, which honours `X-Forwarded-For` only from trusted proxies; a client can no longer pick its own IP. Decided 2026-10-29. | — (middleware has no cases yet) | Python |
| D12 | The visualizer's graph JSON and its page are the core's, in every SDK. Decided 2026-10-29. | — | Python |
| D13 | `mode: hybrid` sends async steps to Temporal while the job runs, through the core's Temporal adapter, and stores jobs in the blueprint's `persistence:` store. Python's after-the-run replication is not carried over: Temporal holds the async steps and the `persistence:` store holds the job. Decided 2026-10-29, confirmed 2026-10-31. | — (needs Temporal) | Python (its engine is retired in phase 7) |
| D14 | An `exceptions` entry also matches an error whose base type it names (D8 otherwise unchanged). A host sends the type and its base types, most specific first, as `[Type,Base,...:code] message`; Python sends the class's MRO, Go the `OctopusMiddlewareError` names in the error's `Unwrap` chain. Decided 2026-10-31. | 031 | — |
| D15 | Live events are the core's: `workflow_started`, `workflow_completed`, `workflow_failed`, `workflow_rolled_back`, `workflow_suspended` and `workflow_resumed` carry the job's masked state; `step_started` carries `step_id`, `activity`, `index` and `total_steps`; `step_completed` carries the step's trace. Decided 2026-10-31. | 032 | — |
| D16 | A job started without a `job_id` gets `job_` and a version 4 UUID. Job IDs are opaque: nothing may parse them. Decided 2026-10-31. | 033 | — |
| D17 | A step's declared `timeout_seconds` bounds each attempt of its activity; past it the step fails with `ActivityTimeout` (504). A step that declares none has no limit: there is no default. Decided 2026-10-31. | 034 | — |
| D18 | With no job, route or method named, the visualizer draws the first declared route that has steps; with no routes, the top-level steps. Decided 2026-10-31. | 035 | — |
| D19 | A loop step's trace output has `iterations`, `results` and `failures`, the lists empty rather than missing or null. An item that fails fails the step, unless the loop sets `continue_on_error`: then the item adds `{"_error", "_index"}` to the results and `item <i>: <error>` to the failures, and the loop goes on. Decided 2026-11-01. | 036 | — |
| D20 | A condition is traced when it decides a step that has no work of its own, or skips a step that has. The trace's activity is `condition`; its input holds every field the condition names, keyed by the path as written, whether or not a short-circuited `and`/`or` reached it (null when missing, masked like any payload); its output holds `result`, `branch` (`then`, `else` or `skip`) and, when the step's own work did not run, `skipped: true`. Engines may add keys of their own to the output. Decided 2026-11-01. | 037 | — |
| D21 | A step with an activity (or loop), a condition and branches runs its own work first when the condition holds, then the `then` branch, then the next step; the branch sees the work's output. When the condition is false the work is skipped (D1) and the `else` branch runs. Decided 2026-11-01. | 038 | — |
| D22 | A loop with `collect: <field>` puts each item's outcome in that data field when the loop ends: `{"total", "succeeded": [{"index", "item", "output"}], "failed": [{"index", "item", "error"}]}`, in item order, the lists empty rather than missing. `total` counts the items run; `error` is the item's message as in its `_error`. Without `continue_on_error`, the field is written before the step fails, with the failed item in `failed`. `<step_id>_results` and the trace are unchanged. Decided 2026-12-11. | 039, 040 | — |
| D24 | **Proposed 2026-12-12, not decided.** A step with `await_signal` pauses the job until a signal arrives, from a person (`source: human`) or another system (`source: webhook`). The request that reached the wait answers `202` with the job's reference and a lookup URL; the signal resumes the job. A webhook signal is verified by signature, finds its job from the body, may carry one of several event names, is answered at once, and is safe to deliver twice or early. An SDK that doesn't implement D24 refuses `await_signal` and `human_step` at load. See [D24 in detail](#d24-waiting-for-a-signal). | 042–048 (planned) | all |
| D25 | A background step (`async: true`) with `input` gets only those fields, plus `job_id`, as they are: listing a masked field is the opt-in. Without `input` it gets all the data except the fields masked anywhere in the blueprint (also as `_injected_<field>`), and a masked field deeper in the data is masked, as in a stored job. Decided 2026-12-13. | — (the runner can't see what an activity gets; each SDK's own tests cover it) | — |
| D26 | A job started by `POST /initiate` records the request's path as its `route`, its `method` and the client, as a declared route's job does, from the first save to the last. A job started from code (`initiate_async` with no route) records none. Decided 2026-12-13. | — (needs the HTTP-level runner contract; each SDK's own tests cover it) | — |

"Engines to change" lists the engines that still don't conform. Rust has
conformed to all nine rules since 2026-10-26, and Go and Python since
2026-10-28. On D14–D18 the core, Rust, Go and Python conform since
2026-10-31, and on D19–D21 since 2026-11-01. On D22 the core, Go, Python and Java
conform since 2026-12-11 (Java, which has no runner, by its own tests; it
also adopted D19 then). Java conforms to D4, D5, D7, D9, D14, D16 and D18
since 2026-12-13 (cases 014, 019, 020, 022, 023, 028, 031, 033 and 035 by
its runner), so it passes every case. D9 still needs documenting in the public docs. On D25 and D26 every engine conforms
from 2026-12-13, by its own tests: Java from 4.0.0, and the core (so Rust,
.NET and Python on the core), Go and the Python engine from their next
releases. The conformance report shows the current state.

## D24: waiting for a signal

**Proposed 2026-12-12; not decided.** Open questions are at the end.

**Why.** Tested on 2026-12-12 with a blueprint that waits for
`manager_approval` between `RequestExpense` and `PayExpense`:

- The core and Go pause with `AWAITING_SIGNAL` and resume on the signal.
- Rust has the signal route, on the core.
- Python 2.0.0 (both engines) and Java 2.3.0 drop the key, so
  `PayExpense` runs without approval and the job is `COMPLETED`.
- .NET pauses but has no way to send a signal, so the job waits forever.

Both kinds of signal matter: a person approving, and another system's
webhook (a payment confirmation, an identity check, a carrier update).

### The blueprint

```yaml
# Short form: a person sends the signal (today's meaning).
- id: step_wait_approval
  await_signal: manager_approval          # alias: human_step
  timeout_seconds: 86400

# Long form.
- id: step_wait_approval
  await_signal:
    name: manager_approval
    source: human                         # the default
    roles: [finance_manager]              # who may send it
  timeout_seconds: 86400

- id: step_wait_payment
  await_signal:
    name: payment_result
    source: webhook
    events: [payment.succeeded, payment.failed]
    event_field: type                     # body path of the event name
    correlate:
      body: data.object.metadata.order_id # body path of the value to match
      job_field: order_id                 # job data field it must equal (default: job_id)
    verify:
      hmac_sha256: {header: X-Signature, secret_env: PAYMENT_WEBHOOK_SECRET}
  timeout_seconds: 1800
```

| Key | Kind | Meaning |
|---|---|---|
| `name` | both | The wait's name. Required. |
| `source` | both | `human` (default) or `webhook`. |
| `roles` | human | The signal is accepted only from a caller whose verified claims hold one of these roles (as `RoleAuthorizationMiddleware`, D11). Without it, the signal route needs the engine API key, as today. |
| `events` | webhook | Event names that end the wait. Default: `[name]`. |
| `event_field` | webhook | Where the event name is in the body. Without it, the event is `name`. |
| `correlate` | webhook | How a signal sent to the shared webhook URL finds its job: the value at `body` must equal the job's `job_field` (default `job_id`). Without it, only the job's own URL works. |
| `verify` | webhook | Required. `hmac_sha256: {header, secret_env}` (hex HMAC-SHA256 of the raw body), or `api_key: {header, secret_env}`. |

`timeout_seconds` and `input` keep their meaning on the step.

Refused at load, like D2:

- unknown keys in the map;
- a webhook wait without `verify`;
- `roles`, `events`, `event_field` or `correlate` on the wrong kind;
- `await_signal` with `async` (refused already).

### The paused response

The request that reaches the wait, on `/execute` or a declared route,
answers `202 Accepted`, with `Location: <status_url>`, `X-Job-ID` and
`X-Execution-Status: AWAITING_SIGNAL`:

```json
{
  "job_id": "job_5f0c…",
  "status": "AWAITING_SIGNAL",
  "waiting_for": "manager_approval",
  "expires_at": "2026-12-13T19:30:00Z",
  "status_url": "/api/v1/refunds/result/job_5f0c…"
}
```

- `expires_at` is null without `timeout_seconds`.
- The body never includes a signal URL: whoever started the job mustn't be
  handed the means to approve it.
- In code, `execute_sync` still returns the state with `AWAITING_SIGNAL`.

### Looking a job up

`GET /api/v<version>/<workflow>/result/<job_id>`:

| Job state | Answer |
|---|---|
| Waiting | `202` with the paused body. |
| Completed | `200` with the body the original request would have returned. |
| Failed, or rolled back | The route's error response. |
| Unknown job | `404`. |

Masked fields stay masked (D5). Who may call it:

- whoever started the job, by the verified `sub` recorded when it started;
- a caller with the wait's `roles`;
- the engine API key.

### A person's signal

`POST /api/v<version>/<workflow>/signal/<job_id>`, as today:

- The name comes from `?signal=` or the body's `signal`.
- The body is the signal's `data`.
- `by` is the caller's verified claims.

The job resumes inside the request, which answers `200` with `{job_id,
status, output}` as today, so the approver sees the outcome. Other answers:

| Case | Answer |
|---|---|
| Wrong name | `409 SignalMismatch`, as today. |
| The wait is over (signalled, or timed out) | `404 NoSuspension`, as today. |
| Caller without the wait's `roles` | `403`. |
| A failed or rolled-back job after resuming | The route's error response, as today. |

### A webhook's signal

There are two URLs; the provider uses whichever it supports.

- **The job's own URL**, `POST /api/v<version>/<workflow>/webhook/<name>/<job_id>`,
  for providers that take a callback URL per request.
  - Activities before the wait find it in the job's data as
    `_signal_paths.<name>` (a path; the host adds its public base URL).
- **The shared URL**, `POST /api/v<version>/<workflow>/webhook/<name>`, for
  providers with one fixed webhook URL.
  - The job is found with `correlate`.

Either way, in this order:

1. **Verify** the raw body against `verify` with a constant-time compare.
   Failure answers `401` and keeps nothing.
2. **Read the event** from `event_field`. An event not in `events` answers
   `200 {"ignored": true}`, so the provider doesn't retry it.
3. **Find the job.** No job matches yet: see early signals, below.
4. **Take the wait** from the suspension store. Taking is atomic, so the
   job resumes at most once. Answer `202 {"job_id", "status": "accepted"}`
   at once; the job resumes in the background.
5. **A second delivery** of a signal whose wait is already taken, or has
   timed out, answers `200 {"status": "already_received"}`. Nothing runs.

The job's data gets the same `signal` as a person's signal:

- `name` is the event;
- `data` is the parsed body, masked like any payload;
- `by` is `{"source": "webhook", "name": <wait name>}`.

**Early signals.** A signal that arrives before its job reaches the wait is
kept, keyed by its job or correlation value, and delivered when the job
gets there; the wait then ends at once. It answers `202`. One kept past its
retention period (open question 3) is dropped and logged.

### Timeouts and restarts

- When `timeout_seconds` passes, the job resumes with `signal` set to
  `{name, data: {}, by: {}, timed_out: true, received_at}`, as today.
- Waits and their deadlines are kept in the suspension store (the core and
  Go have `ISuspensionStore` and `restore_suspensions`).
- With the in-memory stores, a restart loses every paused job. The docs
  say so, and an SDK logs a warning when a blueprint with `await_signal`
  loads without a persistent store.

### Branching on the answer

The steps after the wait read `signal`:

```yaml
- id: step_decide
  condition:
    rule: "signal.name == 'payment.succeeded'"
    then_steps:
      - {id: step_ship, activity: ShipOrder}
    else_steps:
      - {id: step_cancel, activity: CancelOrder}   # failed, or timed out
```

### Cases (planned)

| Case | What it covers |
|---|---|
| 042 | A person: pause, lookup while waiting, signal, lookup after. |
| 043 | Wrong name; a second signal after the wait is over. |
| 044 | Timeout resumes with `timed_out`. |
| 045 | Webhook on the shared URL: correlation, an event in `events`, an ignored event. |
| 046 | Webhook delivered twice. |
| 047 | Webhook delivered before the job reaches the wait. |
| 048 | Refused at load: webhook without `verify`, an unknown key. |

The runner contract needs:

- a `signal` action in a run, and a clock it can move for timeouts;
- an HTTP contract for the `202`, the lookup, `roles`, `verify` and the
  `200`/`202`/`401` answers (also wanted for D5's route rule).

Until then, each SDK's own tests cover the HTTP parts.

### Open questions

1. **A job started without a verified identity.** May anyone holding its
   `status_url` look it up (the job ID is a random UUID, D16), or only the
   engine API key?
2. **Self-approval.** Should a person's signal be refused when its `sub` is
   the one that started the job?
3. **Early signals.** How long are they kept: `timeout_seconds`, a fixed
   hour, or a blueprint key?
4. **Names.** The route paths (`result/`, `webhook/`) and the keys
   (`correlate.body`, `correlate.job_field`, `verify.hmac_sha256`).
5. **Signature schemes.** Is hex HMAC-SHA256 of the raw body enough to
   start with? Some providers sign `timestamp.body` and send both in one
   header; that would be a second scheme with a replay window.
6. **Versions.** Answering `202` instead of `200` changes Go's and Rust's
   paused response. Major or minor?
