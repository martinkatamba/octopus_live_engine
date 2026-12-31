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
| D3 | Live and Temporal blueprints share one condition language: `condition` (`field`/`variable`, `operator`, `value`, `then_steps`/`else_steps`), `branching_step`, `conditions` groups with `match: all` or `any`, `then`/`else`, and the Temporal engines' operator list (long names, with the short forms such as `gt` and `eq` as aliases). An operator name not on that list is refused when the blueprint loads, as D2 refuses a rule that doesn't parse; until 2026-12-14 the live engines treated it as false and the Temporal engines as `equals` (decided 2026-12-14). | 004, 015, 016, 018, 061 | — (unknown operators refused from core 0.11.0, prepared 2026-12-24) |
| D4 | A compensation's output is merged into the job data, so the final state shows what was undone. With `compensation_mode: async` the compensations run after the job has returned, so the returned state doesn't have their output; it is merged into the stored job when they finish (decided 2026-12-14). | 014 | all (async mode) |
| D5 | A field listed under `masking` is hidden everywhere the engine records or shows a job: the state that execute returns, the stored job's data and output, step traces, history, events, the visualizer, and the generic `/execute`, signal and error responses. Two things get the real value: activities, and the response of a declared `api:` route, which the engine passes to the host separately from the state (refined 2026-10-28, so a login route can return the token it issues). | 019, 020 | .NET |
| D6 | Sending the same `job_id` again replays the stored result of the first run; the steps do not run again. Narrowed by D32 (2026-12-22): only for the same caller sending the same request, and job IDs come only from `X-Job-ID` or the body. | 021 | — |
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
| D23 | Loops are checked at load, and a loop can run a body of steps per item. Refused at load: a `loop` or `for_each` with neither `activity` nor `steps`; one with both; and a loop step whose `condition`/`conditions`, or any step in its `then_steps`/`else_steps`, names the item variable (`item_variable`, default `item`), `_item` or `_index`, which are never in scope there. `loop.steps` runs once per item with the item in scope; see [D23 in detail](#d23-loop-checks-and-loop-bodies). An SDK that ships the checks takes a major version. Decided 2026-12-14. | planned | all |
| D24 | **Decided 2026-12-14** (proposed 2026-12-12). A step with `await_signal` pauses the job until a signal arrives, from a person (`source: human`) or another system (`source: webhook`). The request that reached the wait answers `202` with the job's reference and a lookup URL; the signal resumes the job. A webhook signal is verified by signature, finds its job from the body, may carry one of several event names, is answered at once, and is safe to deliver twice or early. An SDK that doesn't implement D24 refuses `await_signal` and `human_step` at load. See [D24 in detail](#d24-waiting-for-a-signal). | 042–050 (pending) | all |
| D25 | A background step (`async: true`) with `input` gets only those fields, plus `job_id`, as they are: listing a masked field is the opt-in. Without `input` it gets all the data except the fields masked anywhere in the blueprint (also as `_injected_<field>`), and a masked field deeper in the data is masked, as in a stored job. Decided 2026-12-13. | — (the runner can't see what an activity gets; each SDK's own tests cover it) | — |
| D26 | A job started by `POST /initiate` records the request's path as its `route`, its `method` and the client, as a declared route's job does, from the first save to the last. A job started from code (`initiate_async` with no route) records none. Decided 2026-12-13. | — (needs the HTTP-level runner contract; each SDK's own tests cover it) | — |
| D27 | What trusted middleware sets wins over the request, on `/execute`, `/initiate` and declared routes. Before injecting, the engine drops every `_injected_*` key and `_auth_claims` the client sent; then each injected value is set under its own name and as `_injected_<key>`, and the verified claims as `_auth_claims`. `client_ip` and `client_host` are the address the host derives (D11): a client can't set them. Answers (the `/execute` body, `?raw=1`, and a declared route that falls back to the job data) leave out `_injected_*` and `_auth_claims`. Decided 2026-12-14. | — (the runner can't see what an activity gets; each SDK's own tests cover it) | — |
| D28 | The engine API key is read from the `X-API-Key` header. The query (`?api_key=`) counts only when the host opts in (Go's and Rust's `AllowAPIKeyInQuery`, Python's `allow_api_key_in_query`, .NET's `EngineOptions.AllowApiKeyInQuery`; Java reads only the header), since URLs end up in logs. Decided 2026-12-14. | — (each SDK's own tests cover it) | — |
| D29 | **Decided 2026-12-17.** A `settle` step may set `status_code`: the HTTP code a declared route answers when the job settles there. Without it the route's own `status_code` applies (200 by default), as today. Only 2xx codes are allowed: `settle` means the job completed, so any other code is refused when the blueprint loads, naming the step. Also refused at load: `status_code` on a step that doesn't settle, and a `settle` step with a condition or branches (the engine settles before checking them, so they never took effect). The visualizer's end for that step shows the code. The stored job records the HTTP code its request was answered with (202 for a job that waited for a signal, kept when it resumes), and every SDK's job list reports that code instead of working it out. Added 2026-12-18: `POST /initiate` answers 202 Accepted in every SDK (it answered 200), the code its job records. See [D29 in detail](#d29-a-status-code-for-settle). | — (needs the HTTP-level runner contract; each SDK's own tests) | all |
| D30 | **Decided 2026-12-18** (proposed the same day). The response audit says who called and how: `auth` (`api_key`, `jwt` or null) and `client_id` join `user_id`. API keys can be named (`api_keys` as a map of name to key); the key's name, or for an unnamed key a fingerprint, is the caller's `client_id`, and the key itself is never recorded. A `fields` setting declares the audit payload (`job_id`, `route`, `user_id`, `claim:<name>`, `header:<name>`, ...); without it every engine sends the same default set, with the real `job_id`. `customer_tier` is no longer sent unless `fields` names it (answered 2026-12-18). A top-level `auth: any` lets one valid credential of several do (`all`, today's rule, stays the default), and wherever an auth middleware covers a path the engine itself refuses a request with no caller. See [D30 in detail](#d30-who-called-and-how). | — (each SDK's own tests) | all |
| D31 | **Decided 2026-12-19** (proposed the same day). An API key caller can have roles, and `RoleAuthorizationMiddleware` reads them as it reads a token's. A named key gets roles in the blueprint (`partner-acme: {key: ..., roles: [partner]}`) or in `OCTOPUS_API_KEYS` (`name=key:role1|role2`). An `activity` on `ApiKeyAuthMiddleware` looks a key up per request: it gets the key's SHA-256, never the key, and returns the caller (`client_id`, `roles`) or null; found callers may be cached for `cache_seconds`. Wherever an auth middleware authenticated the caller, roles come only from its credential, never from the `X-User-Roles` header the client can set; where nobody authenticated, the header counts only when the blueprint sets `roles_header` itself. See [D31 in detail](#d31-roles-for-api-keys-and-keys-from-an-activity). | — (each SDK's own tests) | all |
| D32 | **Decided 2026-12-22** (proposed 2026-12-21). A job ID comes only from the `X-Job-ID` header or the body's `job_id`, in the engines that take a client's ID as today (Python, .NET and Java; Go and Rust with `AllowClientJobIDs`): the tracing headers `X-Request-ID` and `X-Correlation-ID`, and `?job_id=`, never become job IDs. A repeated job ID replays the first answer (D6) only for the same caller sending the same request; another caller's request is refused with `409`, the same caller's different request with `422`, and a request while the job runs with `409`, and nothing runs. A failed or rolled-back job replays its failure too. Repeats are found in the job store too, so they survive a restart, and a new run never overwrites a stored job. See [D32 in detail](#d32-job-ids-and-repeats). | 021 (unchanged), 051–055 | all |
| D33 | **Decided 2026-12-24** (proposed the same day). What middleware sets reaches activities only under names a client can't send. What a bearer middleware's claims mapper returns (by default every claim) goes under `_injected_<name>` only, never under its bare name, and the raw claims under `_auth_claims`; no engine copies a claim into the data under its own name. The caller's `user_id` (D30) is given as `_injected_user_id`, beside `_injected_auth`, `_injected_client_id` and `_injected_roles`. An activity an `exceptions` entry runs for a middleware's refusal gets the refusal, the request's path, method and address, and the caller's claims: never its headers, query string or body. See [D33 in detail](#d33-what-middleware-gives-activities). | 056 | all |
| D34 | **Decided 2026-12-24** (proposed the same day; #189 merged). A `compensate` step may set `status_code` (400–599, default 500): the code its rollback answers. Its answer is `error: "Compensated"` with the step's `reason` as `detail`, which every engine shows (the core and Go hid it). A compensation that fails marks the job `compensation_failed: true`, which its failure answer and the job lists show; the status stays `ROLLED_BACK`. See [D34 in detail](#d34-what-a-rollback-answers). | 059 | all |
| D35 | **Decided 2026-12-24** (proposed the same day; #191 merged). A failed attempt isn't retried when an `exceptions` entry that names the error's type (the step's, then a middleware's; not a catch-all or the global handler) gives it a 4xx `code`, as an error carrying its own 4xx status already isn't. A declined card mapped to 402 is charged once, not `max_attempts` times. See [D35 in detail](#d35-what-isnt-retried). | 063 | all |
| D36 | **Decided** (#195 merged; proposed 2026-12-24). A step's catch-all entry (`exception` of `*`, `exception` or `error`) answers an error none of the step's named entries match, before the middlewares' entries and the global handler. The order is: the step's named entries, its catch-all, each middleware's named entries, a middleware's catch-all, the global handler. A catch-all is never matched by name or message, and it still doesn't stop retries (D35). See [D36 in detail](#d36-a-steps-catch-all). | 065 | all |
| D37 | **Decided** (#196 merged; proposed 2026-12-25). A person's wait can declare `fields`, the data its signal must hold (types, required or optional, allowed values). The data is checked after the caller and the open wait, and before the wait is taken: data that doesn't fit, or a field not listed, answers `422 SignalDataInvalid` and the job keeps waiting. A webhook wait has no `fields`. See [D37 in detail](#d37-what-a-signal-must-hold). | 066 | core, Go |
| D38 | **Decided** (#197 merged; proposed 2026-12-25). A paused job's wait is kept in the job store with the job (a table `octopus_waits`; Redis: a hash), on every persistent store of the core's and Go's. An engine reads the waits back when its store is set and starts their timers, so a restart no longer strands a paused job; a wait is taken once, however many engines share the store. A host's own store keeps no waits unless it implements `IWaitStore`. See [D38 in detail](#d38-waits-kept-with-the-jobs). | — (engine tests) | core, Go |
| D39 | **Decided** (#198 merged; proposed 2026-12-25). A timed-out call is stopped where the host language can stop it: Python cancels an `async def` activity on the core too, as on its own engine (Go cancels its `ctx`, Java interrupts). The core tells a host the time a call has left (`activity_time_left`); Rust and .NET still abandon the call. See [D39 in detail](#d39-a-timed-out-call-is-stopped-where-it-can-be). | — (SDK tests) | core, Python |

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
releases. On D28 every engine conforms from 2026-12-15, by its own tests:
Go, Rust and Java already did, and Python (4.0.0) and .NET from their next
releases. On D27 every engine conforms from 2026-12-16, by its own tests:
Java from 5.0.0, .NET from 4.0.0, and the core (`?raw=1` on a declared
route), the Rust SDK and Go (`?raw=1` traces) from their next releases.
D23, D24, and the 2026-12-14 additions to D3 and D4, are decided but not yet implemented everywhere; "Engines to change" says
where. The conformance report shows the current state.
D29 is in every engine from the D29 release (core 0.6.0, Python 5.0.0, .NET 4.0.0,
Rust 3.0.0, Java 5.0.0, `go/v1.4.0`).
D30 is in every engine from the D30 release (core 0.7.0, Python 6.0.0, .NET 5.0.0,
Rust 4.0.0, Java 6.0.0, `go/v1.5.0`), by each SDK's own tests.
D31 is in every engine from the D31 release (core 0.8.0, Python 7.0.0, .NET 6.0.0,
Rust 5.0.0, Java 7.0.0, `go/v1.6.0`), by each SDK's own tests.
D24 is in the core from the D24 release (core 0.9.0), so in Rust 6.0.0 and
.NET 7.0.0, and in Go from `go/v1.7.0`; Python has it on the core from
8.0.0; Python's own engine and Java don't (042–050 stay pending for them).
D32 is in every engine from the D32 release (core 0.10.0, Python 9.0.0,
.NET 8.0.0, Rust 7.0.0, Java 8.0.0, `go/v1.8.0`), by cases 051–055 and each
SDK's own tests. Core 0.10.0, .NET 8.0.0, Rust 7.0.0 and `go/v1.8.0` took a
token's claims, copied into the data, into the request's fingerprint, so a
retry with a refreshed token was `422` (the tutorial's issue 36); core
0.10.1, .NET 8.0.1, Rust 7.0.1 and `go/v1.8.1` leave them out, as Python
9.0.0 and Java 8.0.0 do (case 055).
D33 is in every engine on `main` from 2026-12-24 (case 056 and each SDK's own
tests), and ships in the D33 release (core 0.11.0, Python 10.0.0, .NET 9.0.0,
Rust 8.0.0, Java 9.0.0, `go/v1.9.0`).
D34 is decided (2026-12-24, #189) and in every engine (case 059); it ships
with D33 in core 0.11.0, Python 10.0.0, .NET 9.0.0, Rust 8.0.0, Java 9.0.0 and
`go/v1.9.0`.
D35 is decided (2026-12-24, #191) and in every engine (case 063); it ships
with D33 in core 0.11.0, Python 10.0.0, .NET 9.0.0, Rust 8.0.0, Java 9.0.0 and
`go/v1.9.0`.
D36 is decided (#195) and in every engine (case 065); it ships in core 0.12.0, Python 11.0.0, .NET 10.0.0, Rust 9.0.0, Java 10.0.0 and `go/v1.10.0`.
D37 is decided (#196) and in the core and Go (case 066); it ships in core 0.12.0, Python 11.0.0, .NET 10.0.0, Rust 9.0.0 and `go/v1.10.0`. Java and Python's own engine have no signal waits.
D38 is decided (#197) and in the core and Go, with engine tests (a conformance case would need a runner that restarts); it ships in core 0.12.0, Python 11.0.0, .NET 10.0.0, Rust 9.0.0 and `go/v1.10.0`.
D39 is decided (#198) and in the core and Python, with Python tests (what a call does after its timeout isn't an HTTP answer a case can check); it ships in core 0.12.0 and Python 11.0.0.
D40 is decided (#200) and in the core and the Python binding, with Python tests (a guard in the host's process isn't an HTTP answer); it ships in core 0.13.0 and Python 12.0.0.
D41 is decided (#202) and in the core, the Python binding and Python, with core and Python tests; it ships in core 0.14.0 and Python 12.1.0.
D42 is decided (#204) and in the core, the Python binding and Python, with core and Python tests; it ships in core 0.15.0 and Python 12.2.0.
D43 is decided (#206) and in Python, with Python tests (both engines; the core ignores `files`); it ships in Python 13.0.0.
D44 is decided (#208) and in the core and Python, with core and Python tests (both engines); it ships in core 0.16.0, Python 14.0.0 and Rust 9.4.0.
D45 is decided (#211, #212, #213) and in every engine (cases 067 and 068, and each SDK's own tests); it ships in core 0.17.0, Python 14.1.0, Rust 10.0.0, .NET 11.0.0, Java 11.0.0 and Go v1.11.0.
D46 is decided (#216, #220) and in the core (so Rust, .NET and Python on the core), Go and Python's own engine, with each SDK's own tests; it ships in core 0.18.0, Python 15.0.0, Rust 11.0.0, .NET 12.0.0 and Go v1.12.0. Java still builds a pipeline per blueprint.
D47 is decided (#224) and in every engine that answers `?raw=1` on a declared route (Rust, .NET, Python's two engines, Go and Java), with each SDK's own tests; it ships in Python 16.0.0, Rust 12.0.0, .NET 13.0.0, Java 12.0.0 and Go v1.13.0. The core's route answer is unchanged: the host decides `RouteRequest.raw`.
D48 is decided (#226) and in the core (so Rust, .NET and Python on the core), Go and Python's own engine, with each SDK's own tests; it ships in core 0.19.0, Python 16.0.0, Rust 12.0.0, .NET 13.0.0 and Go v1.13.0. Java doesn't record refusals yet.
D49 is decided (#230) and in .NET, with .NET tests; it ships in .NET 14.0.0. Python, Rust, Go and Java still give the payload check a files route's body.

## D49: a route with files reads its own body

**Decided** (#230 merged; proposed 2026-12-31), from the .NET tutorial's
issue D29 (found on OctopusLiveWire 13.0.0). Merging that PR decided it.

**Why.** On .NET every `POST`, `PUT` and `PATCH` body was read whole, as
text, before any middleware decided, to hand it to each of them. A photo
sent with no credentials was read before the `401`, and one over the
route's cap before the `413`; by then the route couldn't lower the
server's limit, so only Kestrel's (30 MB by default) bounded the read. The
reference says a body over a files route's cap that says so in
`Content-Length` isn't read, and Python's engine answers a caller with no
credentials without reading the photo.

**Rule.**

- A middleware is given a request's body only if it checks the body: of
  the built-ins, the payload check (`PayloadValidationMiddleware`). The
  others decide on the method, the path, the headers and the caller, so a
  request they refuse is answered without reading its body.
- On a route with `files`, no middleware is given the body. The route
  reads it after the middlewares, with its cap (each file at its largest,
  plus 1 MB) set before anything can read, so a body over the cap is
  refused (`413`) without being read past it, or at all when its
  `Content-Length` says so.
- So on a route with `files` the payload check checks the required
  headers only. What the body may hold is what the route's `files` say
  (`max_size`, `max_count`, `types`), and its text fields are the
  `input_model`'s to check.

**Not covered.** A host's own middleware (code registered with the SDK)
reads what it likes. Python, Rust, Go and Java still give the payload
check a files route's multipart body, so its `max_body_size_bytes` applies
there; they follow as their own item. Rust's server reads every body
before routing, up to the largest a route takes.

**Versions.** A files route's upload is no longer refused by the payload
check's size limit: a major for .NET.

## D48: a refusal is a job

**Decided** (#226 merged; proposed 2026-12-30), from the .NET tutorial's
issue D12 (found on OctopusLiveWire 10.0.0, still open on 12.0.0). Merging
that PR decided it.

**Why.** On Python's own engine a request a middleware refuses is recorded
as a job of its own (`job-mw-...`), with the guard's error and status code,
in the jobs list. On the core and Go a refused request left no job: the
answer had no `X-Job-ID`, `/api/jobs` didn't list it, and since D46 an
audit listed first recorded the refusal without a job ID. The reference
promised neither, so it was a difference between the SDKs: refusals
couldn't be found where the other jobs are, nor tied to their audit
entries.

**Rule.** A request a blueprint's middleware refuses (it answers `400` or
above itself) is a job of its own:

- its ID is `job-mw-` and a random part, new for each refusal; it never
  takes the client's job ID, so a corrected retry under that ID runs as
  usual (D32);
- it's `FAILED` at the step `ingress_guards`, whose activity is the
  middleware's name; its `error`, `error_type` and `error_code` (and
  `status_code`) are the refusal's message, error name and code; its data
  is the error, code, path, method and client;
- its workflow is the one whose route the path is (a declared route, else
  `/api/v<version>/<workflow>/...`), else the blueprint that declared the
  middleware, and it's listed with that workflow's jobs;
- the answer carries its ID in `X-Job-ID`, and the request's context gets
  it as `job_id`, so an audit listed before the guard records it (D46).

A store that fails to save it leaves the refusal unrecorded: the answer
never changes because of the store. Python's own engine names the workflow
the same way (it went by the path's segments before).

**Not covered.** A host's own middleware (code registered with the SDK
rather than declared in a blueprint) records nothing unless it raises the
engine's middleware errors. Java still records no refusals; it follows as
its own item. Every refused request writes a job, so a flood of refusals
fills the store as a flood of requests does: the in-memory store's limit
applies, and a persistent store keeps them until they're cleaned up.

**Versions.** A refused request now answers with `X-Job-ID` and is listed
with the jobs: a minor for the core, a major for Rust, .NET and Python, and
a minor for Go (which stays v1). The core's `PipelineManager` gains
`state_store()`, and the engine's middleware chain wraps each built-in in
`RecordsRefusals`.

## D47: a raw answer needs the tooling rule

**Decided** (#224 merged; proposed 2026-12-30), from the .NET tutorial's
issue D27 (found on OctopusLiveWire 12.0.0). Merging that PR decided it.

**Why.** On any declared route, `?raw=1` (or `?raw=true`) answered with the
job's `data` and every step's trace instead of the route's answer, and
skipped the `output_model` check. Any caller could add it, so a customer's
order showed how many mugs were left, the reservations, the charge and
shipment ids, the caller's roles and address: everything the route's
`output_model`, or its choice of output step, keeps from the client.
Masked fields stayed masked (D5), and what middleware set stayed out
(D27), but the rest was the job's internals. The tutorial's app had to drop
`raw` from the query before the engine saw it.

**Rule.** A declared route answers `?raw=1` only for a caller the tooling
rule lets in: the rule that guards the visualizer, job history and API
docs (`tooling`, the tooling authorizer and the engine API key). By
default that's a caller on the engine's own machine; with an engine API
key, a caller that carries it; with `tooling: open`, anyone; with
`tooling: disabled`, no one. Every other caller gets the route's normal
answer, checked against its `output_model`, as if it hadn't asked: not an
error, so a client can't probe the rule. The engine decides without
answering for the tooling routes, so a refused raw view is never a `401`,
`403` or `404`.

**Not covered.** `/execute?raw=1` is unchanged: `/execute` answers with the
job's data anyway, and is guarded by the engine API key. An upload route
answers raw on the same terms where it answers raw at all (Rust; .NET's
upload routes never did).

**Versions.** A declared route that answered raw to anyone now answers raw
only to a tooling caller: a major for Python, Rust, .NET and Java, and a
minor for Go (which stays v1). The core's code doesn't change; its
`RouteRequest.raw` is what the host decided.

## D46: middlewares are the app's

**Decided** (#216 merged, and #220 to `main`; proposed 2026-12-29), from
the .NET tutorial's open issues 14, 15 and 16 (found on OctopusLiveWire
11.0.0). Merging those PRs decided it.

**Why.** Each engine scoped a blueprint's `middlewares` its own way. The
core's chain and Go's router took every blueprint's entries, but kept only
the first of a name, so a second blueprint's `ApiKeyAuthMiddleware` (its
keys and paths) was dropped. Python merged the second entry's paths into
the first one's, which could narrow a middleware that had no `includes` or
open one blueprint's paths to the other's keys. .NET and Java ran a
blueprint's middlewares only on its own routes, so a guard written for
`/api/orders*` in one blueprint didn't cover a route another blueprint
declared there. The same YAML answered differently by SDK, and by the
order the files loaded.

**Rule.** Middlewares are the app's, as routes are.

- Every declaration applies where its `includes` and `excludes` say, on any
  workflow's route, whichever blueprint declared it.
- Two declarations of one middleware set up differently (settings, paths,
  exceptions, or the blueprint's `auth`) are two middlewares, each guarding
  its own paths, in the order the blueprints loaded.
- An exact repeat runs once; Go logs it as "declared again". This holds
  within one blueprint too.
- A post-request entry (`ResponseAuditMiddleware`, `type: post-request`)
  honours `includes` as well as `excludes`. The core and Go ignored
  `includes`; Python and Java honoured them.
- A refusal is seen by the `after` step of the middlewares before the one
  that refused (D15's onion order), so an audit listed first records the
  `401` of the guard after it. .NET ran no `after` step on a refusal.

**Not covered.** Java still builds a pipeline per blueprint; it follows as
its own item. Recording a refusal as a job (`job-mw-...`) stays Python's
own.

**Versions.** A route can now be refused by another blueprint's middleware,
and a second declaration that was dropped now runs: a minor for the core, a
major for Rust, .NET and Python, and a minor for Go (which stays v1). The
FFI's `octopus_middleware_chain` gains `workflow` and `entry` on each link.

## D45: files on every SDK

**Decided** (#211, #212 and #213 merged; proposed 2026-12-28), on request
after D43 and D44: a route with `files` took JSON on Go, Java, .NET and
Rust, so a blueprint written for Python's uploads answered differently on
the other SDKs. Merging those PRs decided it.

**Why.** D43 left the other SDKs for later, because the core ignored
`files`. A blueprint is meant to answer the same on every SDK, and the
retry rule of D44 only holds where the engine that takes the files lists
them.

**Rule.** D43 and D44 as written, on every SDK. The core reads `files`
when a blueprint loads and refuses the same mistakes Python does, with the
same messages (case 068). It takes a route's multipart body, keeps the
files and answers what it refuses, so Rust and .NET (and Python on the
core, which keeps its own reader) give the same answers, descriptors and
OpenAPI form (case 067). Each SDK reads a file the same way: Rust's
`file_bytes`, `file_path` and `discard_file`, and .NET's
`UploadedFiles.ReadBytes`, `GetPath` and `Discard`, and Go's
`octopus_live.FileBytes`, `FilePath` and `DiscardFile`; reading a file that
isn't kept any more raises `UploadGone` (410), and Java's
`UploadedFiles.fileBytes`, `filePath` and `discardFile`. Go and Java read
the body themselves, with the same rules and messages.

**Not covered.** As D43: the bytes don't outlive the process. On .NET, a
blueprint built in code rather than loaded from YAML carries no `files`
(the model has no such field), so such a route takes JSON. The Go engine
has no close, and stopping Java's server leaves background activities
running, so their files go when their `keep` runs out or are discarded.

**Versions.** A route with `files` answered a JSON body and now refuses it
(415), and a mistake in `files` that loaded now fails: a minor for the
core, a major for Rust, .NET and Java, and a minor for Go (which stays v1). Rust's `APIEndpointConfig` gains
`files` and `files_error`, so code that builds it as a struct literal
needs `..Default::default()`. Python's engine doesn't change; Python on the
core needs the core's release, and leaves a single file's default
`max_count` out of the blueprint it hands the core.

## D44: a retried upload is the same request

**Decided** (#208 merged; proposed 2026-12-27), from the tutorial's issue 39 (found with Lesson
19 on 13.0.0: ana attaches `broken-mug.png` under `X-Job-ID: photo-1` and
gets `201`; she sends the same photo, with the same note, under the same ID
and gets `422 JobIdReused`). Merging that PR decided it.

**Why.** D32 answers a repeat of the same request from the same caller with
the first answer, so a client whose first try timed out can send it again
safely. D43 gives each upload a new descriptor `id`, and the descriptor sits
in the data under the file's name, where the fingerprint counts it. So an
upload never repeats: the retry is refused, and the client's only way on is
a new job ID, which attaches the file twice if the first try got through.

**Rule.** The SDK that took a request's files lists the ids it gave them in
the data under `_uploads`. The fingerprint counts a value whose `id` is
listed there (a descriptor, or one in a list of them) without that `id`: by
its `filename`, `content_type`, `size` and `sha256`, which is what the client
sent. A repeat that runs nothing, the first answer again or a refusal,
discards the files it sent at once. A client can't send `_uploads`: the
engine drops it, as it drops `_injected_*` (on the core, `apply_injections`).

**Not covered.** An object a client sends itself keeps its `id` in the
fingerprint, even one shaped like a descriptor: only the ids the engine gave
are left out.

**Versions.** A retried upload was answered `422` and now gets the first
answer, and a client-sent `_uploads` no longer reaches the activities: a
minor for the core, a major for Python. Rust and .NET get the core's change;
they take no files.

## D43: a route can take files

**Decided** (#206 merged; proposed 2026-12-26), on request: the tutorial's
Lesson 16 lists file uploads among what Octopus doesn't do, as a route took
a JSON body only. Python first; Go, Java, .NET and Rust later. Implemented
on its branch the same day; merging that PR decided it.

**Why.** A route's body becomes the job's data, which the job store keeps,
the traces and the visualizer show, and replays and resumes read back. A
file's bytes in it (base64) would make every store write as large as the
file, put the file in front of whoever can see the visualizer, and hold it
for as long as the job is kept.

**Rule.** A `POST`, `PUT` or `PATCH` route with `files` takes
`multipart/form-data`. Each entry names a form field, with `max_size` (10
MB), `types` (any), `required` (true), `multiple` (false), `max_count`
(10) and `keep` (1 hour). Text fields join the data as a JSON body's fields
would, and the route's `input_model` checks them. Each file is copied to a
private temporary directory in the process, and the data gets its
descriptor: `id` (128 random bits), `filename`, `content_type`, `size` and
`sha256`, set after the query and path values so neither replaces it. A
step reads the bytes with `file_bytes(f)` or `file_path(f)`, which need the
descriptor's `id` and its `sha256` both. The bytes go when `keep` runs out,
when a step calls `discard_file(f)`, or when the engine closes, after its
background work (D42); after that, or in another process, reading raises
`UploadGone` (410, not retried). A request the route can't take is answered
before a job starts, with no job: 415 for a body that isn't multipart or a
type not listed, 413 for a file over its size or a body over what the
files allow together (plus 1 MB), 400 for a missing file, a file the route
doesn't name, text in a file's field or too many files. A mistake in
`files` fails the load.

**Not covered.** The bytes don't outlive the process, so a job resumed
after a restart, on another worker, or later than `keep` can't read its
file; a step that needs the file later copies it to the host's storage. The
type is what the client says; the bytes aren't checked. The core ignores
`files`, so on Go, Java, .NET and Rust such a route takes JSON for now.

**Versions.** A route with `files` answered a JSON body and now refuses it
(415), and a mistake in `files` that loaded now fails: a major for Python.
The core doesn't change.

## D42: closing waits for the jobs' last writes

**Decided** (#204 merged; proposed 2026-12-26), from the rest of the tutorial's issue 38 (found
checking 12.1.0: with Lesson 15's app shut down within about 0.3 s of
placing an order, `jobs.db` was let go of and then opened again, and
`sqlite3.connect` was refused for the rest of the process). Implemented on
its branch the same day; merging that PR decided it.

**Why.** A request's answer doesn't wait for everything it starts: an
`async: true` step (the order's receipt), an async compensation, a
`post-request` activity (the audit), and a 202's whole job run on
background threads, and each records its outcome in the job store when it
ends. D41 closed the store at shutdown whatever was still running, so the
first of those writes opened the file again, and nothing closed it after.

**Rule.** Closing the store first waits for the work in flight in this
process to finish, its writes included, then closes: a 202's job, a
webhook's resume, and what the async dispatcher was handed (async steps,
compensations and post-request activities; the dispatcher's
`wait_idle`, which a dispatcher of the host's own may implement and which
by default doesn't wait). It waits up to 10 seconds
(`Engine::close_state_store`), or as long as asked
(`Engine::close_state_store_within`, Python's `engine.close(wait=...)`),
and says whether the work had finished; the store closes either way, and
work still running then opens it again when it writes. Python's app
shutdown waits off the event loop, as its async activities run on it.

**Not covered.** A paused job's timer fires when it's due, however long
after; it opens the file again. With Temporal, an activity started on the
server is waited for until its workflow has started, not until it ends.

**Versions.** Closing can take longer, by at most the wait; nothing a host
did breaks, so a minor for Python and the core.

## D41: an app's shutdown lets go of the job store

**Decided** (#202 merged; proposed 2026-12-26), from the tutorial's issue 38 (found checking
12.0.0: after Lesson 15's app shut down and was deleted, `jobs.db` was still
open, `sqlite_files()` listed it, and `sqlite3.connect` was refused).
Implemented on its branch the same day; merging that PR decided it.

**Why.** FastAPI (0.141) caches the endpoint functions it has inspected, up
to 4096 of them, for the life of the process. An app's routes are closures
over its engine, so the engine, its core and the core's SQLite connection
outlived the app however it was deleted. Nothing closed the store: the
lifespan's shutdown stopped the worker only, and the engine had no
`close()`.

**Rule.** A store can let go of its files (`IStateStore::close`, default
nothing; `Engine::close_state_store` in Rust). The core's SQLite store
closes its connection, and the file leaves `open_sqlite_files()`. The
engine still works: the next use opens the file again, so an app started
twice (two `TestClient` blocks on one app) keeps its jobs. An in-memory
SQLite database isn't closed, as that would lose it. Python's
`engine.close()` calls it (`Engine.close_store()` in `octopus_core`), and an
app from `create_api_app` calls `engine.close()` at the end of its
shutdown, after the app's own shutdown handlers.

**Not covered.** The core's other stores keep their connections (a
server's pools, Redis), and DuckDB keeps its file. Python's own engine,
whose store is Python's `sqlite3`, and a store object passed in code are
the host's to close.

**Versions.** An app's shutdown now closes the store, which it reopens if
used: nothing a host did breaks, so a minor for Python and the core.

## D40: Python refuses the core's open SQLite files

**Decided** (#200 merged; proposed 2026-12-26), from the tutorial's issue 30 (documented in
11.0.0, still open: reading the job store with `sqlite3` in the engine's
process ended Lesson 15's tests with a bus error). Implemented on its
branch the same day; merging that PR decided it.

**Why.** The core writes SQLite with the copy of SQLite compiled into it.
Python's `sqlite3` is another copy, and POSIX file locks belong to the
process: each copy takes the other's locks for its own. Opening a WAL
database it thinks no one else has open, Python's copy resets the shared
memory file the core has mapped, and the core's next read is a bus error;
closing its file can drop the core's locks too, which can corrupt the
file. The documentation said so, but the failure was still a crash.

**Rule.** The core lists the SQLite files its stores have open in this
process, resolved (`open_sqlite_files()` in Rust,
`octopus_core.sqlite_files()` in Python). Importing `octopus_core` adds an
audit hook that refuses `sqlite3.connect` on one of them, by any name (a
relative path, a link, a `file:` URI), with `octopus_core.JobStoreInUse`,
a `RuntimeError` whose message says what to do instead: read jobs through
the engine, or run the SQL from another process. Other files, in-memory
databases, other processes and Python's own engine (which writes with
`sqlite3` itself) are unaffected. Everything built on `sqlite3.connect`
is covered: `aiosqlite`, SQLAlchemy's SQLite dialect, pandas.

**Not covered.** A file opened with `sqlite3` before the core opened it is
already open; the core can't see it. .NET has no such hook:
`Microsoft.Data.Sqlite` brings its own SQLite too, and the reference
warns about it. DuckDB isn't SQLite and isn't checked.

**Versions.** A call that used to run (and could crash) is now refused:
Python's major. The core adds a function: a minor.

## D39: a timed-out call is stopped where it can be

**Decided** (#198 merged; proposed 2026-12-25), from the tutorial's issue 9 (reproduced on Python
10.0.0, Lesson 18: a slow gateway still charged the card after the `504`).
Implemented on its branch the same day; merging that PR decides it.

**Why.** Past `timeout_seconds` the core stopped waiting and failed the
attempt, but it can't stop a host's call: an `async def` activity ran to
its end, its side effects happened, and with `retry_policy` the next
attempt could start while it still ran. Python's own engine, Go and Java
already stopped the call (cancel, `ctx`, interrupt).

**Rule.** The core sets, on the thread that runs a step with
`timeout_seconds`, the deadline of that call (`activity_time_left()`:
`octopus_core::deadline` in Rust, `octopus_core.activity_time_left()` in
Python). Python's SDK awaits an `async def` activity for that long (plus half a
second, so the core's `504 ActivityTimeout` always answers first) and
cancels it then, on the server's loop or its own, so the
coroutine gets `CancelledError` at its next `await`. A plain function
can't be stopped and runs on, as on Python's own engine. Rust and .NET
activities are abandoned, as before; an activity can read its time left
and give its own client call a timeout.

**Not in the C ABI yet.** .NET would need the deadline across the C ABI
(a function the activity callback can call) and a `CancellationToken` for
its async activities.

**Versions.** A coroutine that used to run on is now cancelled: Python's
major (it ships with D36's).

## D38: waits kept with the jobs

**Decided** (#197 merged; proposed 2026-12-25), from the tutorial's issue 32 (reproduced on
Python 10.0.0 with `sqlite_path`). Implemented on its branch the same day;
merging that PR decides it.

**Why.** Waits were held in the engine's memory. On a persistent store a
restart kept the paused job (`GET result/<job_id>` answered `202` with
the old `expires_at`) but lost its wait: `POST signal/<job_id>` answered
`404 NoSuspension`, the timeout never fired, and a webhook for it was kept
as an early signal no wait would take. Nothing could close the job.

**Rule.**

1. When a job pauses, its wait is kept in the job store with it, when the
   store can keep waits: the core's SQLite, Postgres, MySQL, SQL Server,
   DuckDB and Redis stores, and Go's relational and Redis stores. A table
   `octopus_waits (job_id, workflow_name, body, taken)` holds it; Redis
   holds it in the hash `<prefix>:waits`. The body is the wait as JSON,
   with the steps still to run as the maps they were read from, so a
   blueprint changed since doesn't change a job already paused.
2. An engine reads the kept waits back whenever its store is set (a
   `persistence:` block, `set_state_store`, Python's `sqlite_path`), and
   starts their timers. A timeout that passed while no engine ran fires a
   few seconds (3) after the engine starts, and not before the wait's
   blueprint is loaded, so the host has registered its activities.
3. A wait is taken once. The SQL stores claim it with a token
   (`UPDATE ... SET taken = <token> WHERE taken IS NULL`), Redis with
   `HDEL`; of several engines on the store, the one whose claim held
   resumes the job, and the others answer `404 NoSuspension`. A signal
   can go to any engine on the store, not only the one that paused the
   job, on the job's own URL.
4. A wait that was taken but not used (the wrong name, data that doesn't
   fit its `fields`, D37) is kept again.
5. A store that fails to keep a wait leaves it in memory, as before, and
   says so on stderr; a store that is down when a wait is taken falls back
   to the copy in memory.

**Not kept.** In-memory stores (a restart loses the jobs too); a host's
own store set in code (a Python store object, a .NET `IStateStore`),
unless it implements `IWaitStore` (Rust, Go); early signals, which only a
job that was running when the engine stopped can be owed, and that job
doesn't resume either. The shared webhook URL (`correlate`) finds the
waits an engine holds: those it paused and those it read back at start.

**Who fires a timeout.** Every engine on the store restores every wait
and starts its timer; whichever fires first claims the wait, so it times
out once. An engine that stops early leaves its waits to the others or to
the next one that starts.

**Versions.** Behaviour changes on a persistent store (a paused job now
resumes after a restart, and a timeout that passed fires), so it ships
with the majors D36 already needs; Go in a minor.

## D37: what a signal must hold

**Decided** (#196 merged; proposed 2026-12-25), from the tutorial's issue 33 (in
`octopus_live_wire_tutorials/python/OPEN_ISSUES.md`, reproduced on Python
10.0.0). Implemented on its branch the same day with case 066; merging that
PR decides it.

**Why.** A route checks its body against `input_model` before any step
runs. A signal had nothing like it: `POST <prefix>/signal/<job_id>` took
the wait first, and the steps after it got `signal.data` as sent. A member
of staff who sent `{"aproved": true}` got `200`, the job went on without
`approved`, a condition read it as false and the refund was declined; a
second signal answered `404 NoSuspension`, so the decision couldn't be
corrected.

**Where the check lives.** In the engine that holds the wait (the core, so
.NET, Rust and Python; Go), not in a host. A model in the host (pydantic,
say) would have to run before the core's call, which checks the caller and
takes the wait in one step, so it would answer `422`, and show the model,
to a caller the wait's `roles` refuse. `input_model` names a host's class
that only Python can check; `fields` is in the blueprint, so every engine
with signal waits checks it the same way.

**Rule.** A person's wait may have `fields`, a map of field names to types:

- `string`, `number`, `integer`, `boolean`, `object`, `array` or `any`;
- a type ending in `?` is optional; every other field is required;
- the long form `{type, required, enum}`: `required` defaults to true,
  `enum` lists the values the field may take.

The signal route checks, in order: the caller (`401`/`403`), the open wait
(`404 NoSuspension`), the name (`409 SignalMismatch`), then the data. Data
that doesn't fit (a required field missing, a value of the wrong type or
not in `enum`, a field not listed) answers `422 SignalDataInvalid` with
every problem in `detail`, `job_id` and `status: AWAITING_SIGNAL`; the wait
stays open, so a signal that fits can still be sent. A body's `signal` key
(the name) isn't data. From code, `signal()` fails the same way
(`SignalDataInvalid: ...`). A timeout has no data and isn't checked.
`fields` on a webhook wait is refused at load: a provider's body has
fields of its own.

**Versions.** Additive: a blueprint without `fields` works as before. A
release can carry it in a minor, but it ships with D36's majors.

## D36: a step's catch-all

**Decided** (#195 merged; proposed 2026-12-24), from the tutorial's issue 37 (in
`octopus_live_wire_tutorials/python/OPEN_ISSUES.md`, found on Python
10.0.0). Implemented on its branch the same day with case 065; merging that
PR decides it.

**Why.** The reference describes a catch-all (`*`, `exception` or `error`)
only on a middleware, and every engine looked for one only there. On a
step, `{exception: '*', code: 418}` loaded without a warning and never
matched: the global handler answered instead. `exception` and `error` did
match, but only by accident, when the error's message (or, in Java and on
Python's own engine, its type's name or base types) held the word, so the
same entry answered one error and not another. A loop step's catch-all was
skipped the same way.

**Rule.** For a failed step, the engine tries:

1. the step's named entries: the error's type or a base type (D14), or a
   word of its message (D8);
2. the step's catch-all;
3. each middleware's named entries, in the order the middlewares are
   listed;
4. a middleware's catch-all;
5. the global handler.

A catch-all is never matched as a name. A named entry beats a catch-all
wherever it's listed. `*`, `exception` and `error` are catch-alls in every
engine (Java takes `throwable` too); Python's own engine took only `*` and
`exception` on a middleware, and Java not `error`.

**Retries.** D35 is unchanged: an error is retried unless a named entry, on
the step or a middleware, gives it a 4xx `code`. A step's catch-all coming
before the middlewares doesn't hide a middleware's named entry from that
check.

**Majors.** A blueprint with a step catch-all answers with its code where
the global handler answered, so the release that carries D36 is a major in
each SDK (Go stays v1).

## D35: what isn't retried

**Decided 2026-12-24** (#191 merged; proposed the same day), from the tutorial's issue 8 (in
`octopus_live_wire_tutorials/python/OPEN_ISSUES.md`). Implemented on its
branch the same night so the decision can be judged with the code; merging
the PR decides it, and a change of mind is a change to that PR.

**Why.** The reference said "an error with a 4xx status isn't retried",
and every engine meant a status the error carries itself (a
`status_code` or `code` on the raised exception, an
`OctopusMiddlewareError`'s code). An `exceptions` entry that answers the
same error with `code: 402` didn't count: the step was retried to
`max_attempts` and then answered 402. A card the bank declined was
charged `max_attempts` times. The blueprint already says what the error
means; the retry loop ignored it.

**The rule.** A failed attempt isn't tried again when:

1. the error carries a 4xx status of its own (as before), or
2. an `exceptions` entry that names the error's type, or a base type, or
   a word of its message (the step's own entries first, then a
   middleware's, as the failure is mapped, D8 and D14) gives it a 4xx
   `code`.

A catch-all (`*`, `exception`, `error`) and the global handler don't stop
retries, even with a 4xx code: they say how to answer whatever went
wrong, not that this error is the client's. An entry without a `code`
answers 400, as before, but doesn't stop retries either: only a code the
blueprint gives counts. Background steps and a loop's items follow the
same rule wherever they follow the step's `retry_policy` (Java's
background steps don't retry at all yet; a separate item).

**Majors.** Part of the D33 release's majors: a blueprint whose entry maps
an error to a 4xx now runs its activity once where it ran it up to
`max_attempts` times.

## D34: what a rollback answers

**Decided 2026-12-24** (#189 merged; proposed the same day), from the tutorial's issues 11 and 12 (in
`octopus_live_wire_tutorials/python/OPEN_ISSUES.md`). Implemented on its
branch the same night so the decision can be judged with the code; merging
the PR decides it, and a change of mind is a change to that PR.

**Why.**

- **A deliberate rollback can only answer 500** (issue 11). A step with
  `compensate: true` and a `reason` (a fraud check that rejects the order,
  say) compensates the completed steps and answers 500. No `exceptions`
  entry or global handler applies: nothing raised. A client can't tell a
  rejection from a crash, and alerts that count 5xx fire. The core and Go
  also hid the `reason` behind "An internal error occurred (reference
  …)", since the job had no error type; Python and Java showed it.
- **A failed compensation is invisible** (issue 12). When a compensation
  raises, its trace is `FAILED` and the others still run, which is right.
  But the job reads `ROLLED_BACK` and answers the original failure, so a
  client can be told "you haven't been charged" while the refund failed,
  and finding such jobs means reading every timeline.

**The rule.**

1. A `compensate` step (aliases `rollback`, `trigger_compensation`) may set
   `status_code`, from 400 to 599: the code its answer has. Without it,
   500, as before. Outside 400–599 the blueprint is refused at load, as a
   `settle` step's outside 200–299 is (D29); `status_code` on any other
   step is still refused.
2. Its answer is `{"error": "Compensated", "detail": <reason>,
   "status_code": <code>, "job_id", "status": "ROLLED_BACK"}`. The job
   records `error_type: "Compensated"`, `error: <reason>` and that code as
   `error_code` and `status_code` (D29). The reason is the blueprint's own
   text, so every engine shows it, as an `exceptions` entry's `message`.
3. A job whose compensation failed (a `<step>.compensation` trace that is
   `FAILED`) is `compensation_failed: true`. It's read from the traces,
   which every store keeps, so no store needs a new column. The job's
   failure answer and the job lists (`/api/jobs`, a workflow's `jobs`)
   show it. The status stays `ROLLED_BACK`, so code that switches on
   statuses keeps working; a new status was the alternative, and is left
   for later. With `compensation_mode: async` the answer goes before the
   compensations run, so only the job lists show it, once they have.

**Majors.** Part of the D33 release's majors: a `compensate` step that set
`status_code` loaded nowhere before, and the core's and Go's answer now
shows the reason where it hid it.

## D33: what middleware gives activities

**Decided 2026-12-24** (proposed the same day). Found by the tutorial
(issues 14 and 27 in `octopus_live_wire_tutorials/python/OPEN_ISSUES.md`,
reproduced on Python 9.0.0 with core 0.10.1) and traced in every engine.
It extends D30's rule for the caller ("never under the bare names") to
everything middleware sets.

**Why.** Two ways a request's trust boundary leaks into activities:

- **Claims under bare names.** Every engine's injection step writes each
  key the bearer middleware's claims mapper returns twice: under its bare
  name and as `_injected_<name>` (the core's `apply_injections`, Go's
  `extractInjections`, Java's `applyInjections`, .NET's
  `InjectAuthContext`, the Python router). The default mapper returns
  every claim, so `sub`, `roles`, `exp` and the rest reach the data under
  their own names. Python also copies `user_id`, `customer_tier` and
  `tenant_id` from the claims when the mapper leaves them out, and .NET,
  with no mapper, `user_id` (else `sub`), `customer_tier`, `roles` and
  `email`. Those are names a request body can send too. With a token that
  has the claim, the token's value wins; with a token that lacks it, or
  an API key caller (who injects nothing), the body's value reaches the
  activity as if middleware had set it. So `if "admin" in data["roles"]`
  is safe for one caller and not another. The claims also show in the
  job's data, in `/execute` answers and in the visualizer, which leave
  `_injected_*` and `_auth_claims` out.
- **A refusal's activity gets the caller's credentials.** An `exceptions`
  entry on a middleware can run an `activity` when the middleware refuses.
  In Python (both engines: on the core, Python hands the core's refusal to
  its own `handle_exception`) that activity gets `headers`, every request
  header with `Authorization` and `X-API-Key` among them, and
  `query_params`; Java gives the same and the request body as `data`. The
  audit refuses to record those headers (D30) and `masking:` doesn't
  apply here, so an activity that logs its input whole stores the token.
  The core (so Rust and .NET) and Go give none of them.

### Rules

- **Injections.** What a claims mapper returns, the default one (every
  claim) or one given in code, goes into the data as `_injected_<name>`
  only. The verified claims go under `_auth_claims`, as today. No engine
  writes a claim, or a mapper's key, under its bare name, and the extra
  copies Python and .NET make go. A bare name in the data is always what
  the client sent.
- **The caller.** Activities get the caller D30 records as
  `_injected_auth`, `_injected_client_id`, `_injected_user_id` (new) and
  `_injected_roles`. Nothing else changes about them: a client can't send
  `_injected_*` or `_auth_claims` (they're dropped), and answers and the
  visualizer leave them out.
- **A refusal's activity** gets, in every engine: `exception`, `error`,
  `message`, `original_error`, `status_code`, `details`, `path`, `route`,
  `method`, `client_ip`, `client_host`, and `auth_claims` when a bearer
  middleware before it verified a token. Never `headers`, `query_params`
  or the body. This is what the core and Go give today.
- **D32 is unchanged.** Its fingerprint leaves out a bare key holding what
  middleware recorded (case 055); from D33 no engine writes one, so that
  rule only matters for data stored before.

### Versions

An activity that reads a claim under its bare name (`data["user_id"]`,
`data["customer_tier"]`) reads `_injected_<name>` instead, and a refusal's
activity loses `headers` and `query_params`, so the release that carries
D33 is a major in each SDK (Go stays v1): core 0.11.0, Python 10.0.0,
.NET 9.0.0, Rust 8.0.0, Java 9.0.0 and `go/v1.9.0`. The examples whose
activities read claims under bare names (`auth_portal_api`,
`order_fulfillment_api`, `checkout_tax_api`, `enterprise_settlement_api`
in the SDKs that have them) change with it.

### Implementing it

The core first (`apply_injections`, `apply_caller`), then the hosts on it
(.NET's `InjectAuthContext`, the Python router for both engines), then Go,
Java and Python's own engine. The refusal activity's input changes in
Python's `handle_exception` and Java's `LiveMiddleware`; the core and Go
already conform. Case 056: a bearer caller's activity sees `_injected_sub`
and `_injected_user_id` and no bare `sub`, and a body's `user_id` and
`roles` stay the body's, for a bearer caller whose token lacks them and
for an API key caller. The refusal activity's input is checked by each
SDK's own tests, as the runners can't see it.

### Implemented (2026-12-24)

- **The core**: `apply_injections` writes a mapper's keys as
  `_injected_<key>` only; `apply_caller` takes the caller's `user_id` and
  writes `_injected_user_id`. `RouteRequest` has a `user_id`, which the C
  ABI's `octopus_call_route` (a new optional field; the contract stays
  version 1), the Python binding's `call_route`, the Rust SDK's host and
  the core's runner pass on.
- **The hosts**: .NET's `InjectAuthContext` and the Python router (both
  engines) write `_injected_*` only, and no longer copy claims when there's
  no mapper (.NET) or the mapper leaves them out (Python); both add
  `_injected_user_id`. Go's `extractInjections` and Java's
  `applyInjections` do the same.
- **A refusal's activity**: Python's `handle_exception` (which a refusal on
  the core comes back to) and Java's `LiveMiddleware.handleException` give
  the core's input; `route` and `client_ip` are added where they were
  missing, and Java adds `original_error` and `details`.
- **Conditions** read the data as activities do, so a condition on a claim
  (`variable: customer_tier`) names `_injected_customer_tier` now; the
  examples' auth portals and checkout do. An activity that runs both on a
  token-protected route and after a login step (the Rust examples' top-level
  flows) reads `_injected_<key>`, else the step's output.
- **Answers** no longer carry the token's claims: they were in the job data
  under their bare names, which `/execute`, `?raw=1` and the visualizer
  showed.

## D32: job IDs and repeats

**Decided 2026-12-22** (proposed 2026-12-21); the open questions were
settled as listed below. Found by the tutorial (issues 13 and 19 in
`octopus_live_wire_tutorials/python/LIBRARY_ISSUES.md`, written against
Python 7.0.0) and reproduced on Python 8.0.0 on the core. It narrows D6
and D16; neither changes for a client that sends its own `X-Job-ID` and
the same request again.

**Why.** D6 makes a job ID an idempotency key: sending it again replays
the first run's answer, and no step runs. Three things make that unsafe
today:

- **Tracing headers become job IDs.** Every engine that takes a client's
  job ID takes it from `X-Job-ID`, then `X-Request-ID`, then
  `X-Correlation-ID` (the core's `choose_job_id`, the Rust SDK's
  `job_id_candidates`, Go's REST handler, the Python router's line 44,
  .NET's `ExtractOrCreateJobId`, Java's `extractOrCreateJobId`, which also
  takes the `CorrelationIdMiddleware`'s ID). Gateways, service meshes and
  tracing SDKs set those headers and pass them along unchanged, often one
  value for a whole chain of calls. So two unrelated requests that share
  a trace get one job: the second caller's order is never placed, and
  they're shown the first caller's order, which can belong to someone
  else. Python, .NET and Java always take the client's ID; Go and Rust
  only with `AllowClientJobIDs` / `allow_client_job_ids`, which their own
  examples turn on.
- **A repeat isn't checked against who sent it or what they sent.** The
  replay cache is keyed by workflow, method, route and job ID (Java's by
  the job ID alone, so a reused ID can replay another workflow's
  answer). A different caller, or the same caller with a different body,
  gets the first answer.
- **Repeats are remembered in memory only** (10 000 jobs for an hour in
  the core and Go). After a restart, or once the entry expires, the same
  ID runs the work again, and the new run's record **overwrites** the
  stored job, so the history loses the first request. From reading the
  code, two requests with the same ID at once both run too: a run enters
  the cache only when it completes.

Reproduced on `octopus-live-wire` 8.0.0 (`octopus-core` 0.9.0) with a
declared route and a SQLite store: a request with `X-Correlation-ID: t-1`
placed ada's order; a second with the same header and zed's body, and a
third with `X-Request-ID: t-1` and eve's, both got ada's order back, and
no step ran. After a restart, `X-Job-ID: t-1` with bob's body placed a
second order, and the stored job `t-1` now holds bob's.

### Rules

- **Where a job ID comes from.** The `X-Job-ID` header, else the body's
  `job_id`, in the engines that take a client's ID (answer 1: Python,
  .NET and Java; Go and Rust with `AllowClientJobIDs` /
  `allow_client_job_ids`); otherwise a new one (D16). `X-Request-ID`, `X-Correlation-ID`, the
  correlation middleware's header and `?job_id=` are never read as a job
  ID. The correlation middleware still reads, generates and echoes its
  header as today; it just isn't the job. The same goes for the core's
  security audit dispatch, which uses the request's job ID.
- **What a repeat is.** A request whose job ID the engine already has, for
  the same workflow, method and route (as today; Java gets the scoping
  too). With it the engine keeps who sent the first request (the caller as
  D30 records it: `auth`, `client_id`, `user_id`) and a fingerprint of
  what was sent: the SHA-256 of the payload the client sent, as canonical
  JSON (sorted keys, no spaces), before anything is injected.
- **How a repeat is answered.** Nothing runs in any of these cases:
  - The same caller and the same request: the first answer, as D6 says,
    with the code the job recorded (D29), whether the job completed,
    failed or rolled back (answer 3).
  - The same caller and a different request: `422 JobIdReused`, naming
    neither request's data.
  - Another caller: `409 JobIdInUse`, saying nothing about the job.
  - The job is still running: `409 JobInProgress`. A job waiting for a
    signal (D24) answers its paused `202` again, as `result/<job_id>` does.

  Where no auth middleware covers the route, every caller is the same
  anonymous caller, so only the fingerprint tells two requests apart.
- **Repeats survive a restart.** The engine looks a job ID up in the
  replay cache, then, with a `persistence:` store, in the store, and
  answers a stored job by the same rules. The caller and fingerprint are
  kept with the stored job, in a hidden key of its data that answers and
  the visualizer leave out (as `_signal_paths`), so no store needs a new
  column. A new run never overwrites a stored job. Without a store the
  cache is all there is, and the docs say so.
- **From code.** `execute`/`initiate` called with a `job_id` follow the
  same rules, with no caller (the host is trusted) and the payload's
  fingerprint.

### The open questions, as decided

1. **Each SDK keeps its default** for taking a client's ID: Python, .NET
   and Java take `X-Job-ID` and the body's `job_id`; Go and Rust only with
   `AllowClientJobIDs` / `allow_client_job_ids`. The rules above make
   taking it safe, and the README's job ID line stays true.
2. **Another caller's ID is refused** with `409 JobIdInUse`. The client
   asked for that ID, so running its request under another would break
   its retries.
3. **A failed or rolled-back job replays its failure,** as a completed
   job replays its answer: one rule for every finished job, and the
   record is never overwritten. A client that wants to try again sends a
   new ID. Today such a repeat runs again (only completed runs are
   cached).
4. **The codes** are the IETF `Idempotency-Key` draft's: `422` for the
   same ID with a different request, `409` while the first one runs.
5. **`?job_id=` is dropped**: URLs end up in logs, and only the core,
   Rust and Go read it.

### Implementing it

The core first: where IDs come from, the caller and fingerprint kept with
the job, the store lookup before a run, the three refusals, and the
in-progress check. The Rust SDK and .NET read IDs through their own hosts
(`job_id_candidates`, `ExtractOrCreateJobId`), so they change with it;
the Python SDK's router chooses the ID itself, for both engines. Go, Java
and the Python engine do the same in their own pipeline managers. Java's
cache gets the workflow and route scoping.

Cases: 021 still holds (one caller, one request, twice). New cases send
requests through each engine's HTTP host (the contract D24 added): 051,
tracing headers, the correlation middleware and `?job_id=` never name a
job; 052, the same body replays, a changed one is `422` and another route
`409`; 053, another API key's caller is `409`, and a request the
middleware refuses leaves the job alone; 054, a repeat after a restart
(the `restart` action) is found in the store. Each SDK's own tests cover
the rest.

Versions: a request carrying only a tracing header now runs instead of
replaying, and a repeat can be refused, so the release that carries D32
is a major in each SDK (Go stays v1). That release is core 0.10.0, Python
9.0.0, .NET 8.0.0, Rust 7.0.0, Java 8.0.0 and `go/v1.8.0`. Java skips 7.0.0
on Maven Central if it is still unpublished then; 8.0.0 carries D30, D31
and D32.

### Implemented in the core (2026-12-22)

In `pipeline_manager.rs` (`claim_job_id`, `request_origin`) and
`routes.rs`. Details the rules left open:

- **The origin** is kept under `_job_origin` in the job's data:
  `{caller: {auth, client_id, user_id}, sha256}`. The caller comes from
  what the host injected (`_injected_auth`, `_injected_client_id`, the
  verified claims' `sub`). The fingerprint covers the client's fields:
  every key but `job_id`, `client_ip`, `client_host` and those starting
  with `_`, which the engine and its middleware own, so the same request
  from another address still replays. `public_data` and the visualizer's
  payloads leave it out; activities see it, as they see `_auth_claims`.
- **The check** runs before every run, under a lock: the job IDs this
  process is running (claimed until the run ends or pauses), then the
  replay cache, then the store. So it costs one store read per request
  (by key), also for a new ID. A stored job from another workflow or
  route, or one stored before D32 (no origin), is `409 JobIdInUse`.
- **A refusal** saves nothing. Its answer has the `job_id` the client sent
  and no `status` (body) or `X-Execution-Status` (header)
  (`is_job_id_refusal`). `/initiate` gets it as its error,
  `"<type>: <message>"`; `job_id_refusal_of` gives hosts the type and
  code.
- **A replay from the store** (after a restart) answers what the store
  has, masked fields masked; the replay cache, within a process, keeps the
  real output (D5).
- **A job left `RUNNING` in the store** by a process that stopped is
  `409 JobInProgress` from then on; a client uses a new ID.
- **Candidates**: `choose_job_id` still takes the first valid candidate;
  hosts now pass only `X-Job-ID` and the body's `job_id` (the core's
  FastAPI helper and its runner do; the SDKs' hosts are the next step).
  The security audit's dispatch no longer reads tracing headers.
- **A wait's `input`** keeps `_auth_claims` and `_job_origin`, which fixes
  the tutorial's issue 34 (the starter's lookup refused once the job was
  done).

### In the hosts (2026-12-22)

The .NET, Rust and Python hosts on the core:

- **Candidates**: `X-Job-ID`, then the body's `job_id`, on `/execute`,
  `/initiate` and declared routes. A declared route reads the body's
  `job_id` before it merges in query and path values, so `?job_id=` or a
  `{job_id}` path segment never names a job.
- **`/initiate`** answers a refusal as the routes do: `409` or `422`,
  `{error, detail, status_code, job_id, status: null}`, the job ID in
  `X-Job-ID` and no `X-Execution-Status`. Python turns the core's error
  into the same unsaved refusal state `execute` returns.
- **.NET** re-saves a job after the core runs it (to add the route, the
  client and the duration). It reads the store first when the client sent
  a job ID, and saves nothing when that job exists: a replay, its replayed
  failure and a refusal leave the stored job as it was.
- **Middleware refusals**: .NET and Python stored a failed job for a
  request their own middleware refused, under the job ID the client sent.
  They now take only `X-Job-ID` (not `X-Request-ID` or
  `X-Correlation-ID`) and store nothing when that job exists.
- **.NET's `/execute`** hands the core its route and method (as Python
  does), so the core records them itself. It used to add them after the
  run, so after a restart the stored job's route didn't match the one the
  core compares and the client's own repeat was `409 JobIdInUse`; case
  054 found it (2026-12-23).

### In the other engines (2026-12-22)

Go, Python's own engine and Java, each in its own pipeline manager, as the
core does it:

- **Candidates**: `X-Job-ID`, then the body's `job_id`. Go and Java no
  longer take `X-Request-ID`, `X-Correlation-ID` or Java's
  `CorrelationIdMiddleware` ID; declared routes read the body's `job_id`
  before query and path values are merged in. Go's security audit takes
  `X-Job-ID` only.
- **The origin**: the caller and the payload's SHA-256, computed as the
  core does (canonical JSON without `job_id`, `client_ip`, `client_host`
  and `_` keys), kept under `_job_origin`; answers and the visualizer
  leave it out. "Before anything is injected" is read from the data: a key
  holding what middleware recorded for it, under `_injected_<key>` or in
  `_auth_claims`, is left out too, so the claims a bearer middleware
  copies under their bare names (`iat` and `exp` among them) don't make a
  retry with a refreshed token another request (from core 0.10.1; the
  tutorial's issue 36, case 055). A field the client sent that differs
  from what middleware recorded still counts.
- **The check**: a claim on the ID first, then the replay cache, then the
  store, with the core's rules for the place, the caller, the request and
  the job's status. Java's replay cache is now keyed by workflow, route,
  method and job ID. `/initiate` checks before it starts the job.
- **Refusals** are never saved. Java's routes and `/execute` save nothing
  after a replay, its replayed failure or a refusal, and Java's
  middleware refusals store nothing when the job `X-Job-ID` names exists.
- **Waits**: Go's wait with `input` keeps `_auth_claims` and the origin
  (the tutorial's 34). Java and Python's own engine have no waits yet.
- **Query values** are part of the request, as everywhere: a repeat that
  adds or drops one (`?raw=1` included) is `422 JobIdReused`.

## D31: roles for API keys, and keys from an activity

**Decided 2026-12-19** (proposed the same day); the open questions were
settled as listed at the end. It follows D30's answers 6 (keys from the
environment, prepared in #151) and 12 (roles for named keys, left for
later).

**Why.** Three things an API taking calls from partners and systems can't
do today:

- **A key caller has no roles of its own.** `RoleAuthorizationMiddleware`
  reads roles from a verified token's `roles` (or `role`) claim. An API key
  carries no claims, so a route guarded by roles can't tell a partner's key
  from a back office's.
- **Worse, the caller can name its own roles.** Without a token's claims,
  every engine reads roles from the `roles_header` header (`X-User-Roles`
  by default), and nothing removes it from a client's request (from reading
  the code: the core's `caller_roles`, Go's `middleware_roles.go`, Java's
  and the Python engine's `RoleAuthorizationMiddleware`; the core's test
  `role_authorization_reads_claims_before_the_header` passes a role that
  way). So any caller with a valid API key, or none where no auth
  middleware covers the path, passes a role check by sending
  `X-User-Roles: admin`. The header suits a gateway that sets it and
  strips the client's copy, but the engine can't know there is one.
  `blueprint-reference.md` says "a caller with an API key has none", which
  isn't so.
- **Keys must be known when the blueprint loads**, from the blueprint or
  the environment. Keys kept in a database, issued and revoked while the
  API runs, need a restart, and every key sits in memory as written.

### The blueprint

```yaml
middlewares:
  - name: ApiKeyAuthMiddleware
    activity: VerifyApiKey        # gets the presented key's SHA-256; returns the caller, or null
    config:
      cache_seconds: 60           # optional: how long a found caller is kept
      api_keys:                   # optional: static keys, checked first
        back-office: {key: "k-2c71d0", roles: [admin]}
        checkout-web: "k-7f3a9c"  # no roles, as today
  - name: RoleAuthorizationMiddleware
    includes: [/api/v1/partner/*]
    config:
      required_roles: [partner, admin]
```

```python
@engine.activity("VerifyApiKey")
def verify_api_key(data):
    row = db.find_key(sha256=data["key_sha256"])          # store hashes, not keys
    return {"client_id": row.name, "roles": row.roles} if row else None
```

The same roles from the environment:

```sh
export OCTOPUS_API_KEYS="back-office=k-2c71d0:admin, partner-acme=k-91be42:partner|billing"
```

### Rules

- **A named key's roles.** In a map, a key's value may be a map with `key`
  and `roles` (a list of strings) in place of the key itself. In
  `OCTOPUS_API_KEYS`, an entry is `name=key` or `name=key:role1|role2`
  (#151 already refuses `:` and `|` in a key, so this adds no ambiguity).
  Refused at load, naming the key and never showing it: `roles` that isn't
  a list of strings, an empty role, a role holding `,`, `:` or `|`, and
  any other setting next to `key` and `roles`. A key in a list, or a named
  key given as a bare string, has no roles.
- **The caller's roles join the context.** Every auth middleware records
  them next to `auth`, `client_id` and `user_id` (D30): the API key
  middleware from the key (or the activity), the JWT middleware from the
  token's `roles` or `role` claim, as the role check reads it today. A
  middleware registered in code as auth (D30's answer 11) may set them too.
- **`RoleAuthorizationMiddleware` reads the caller's roles.** Wherever an
  auth middleware authenticated the caller, the roles come from its
  credential and nothing else: never from the header. A validator or role
  extractor registered in code still wins, as today.
- **The lookup activity.** `activity` on an `ApiKeyAuthMiddleware` names an
  activity it runs when a request's key matches no static key:
  - It gets `key_sha256` (the key's SHA-256, 64 lowercase hex digits),
    `header` (the header the key came in) and `route` and `method`. Never
    the key.
  - It returns the caller: `client_id` (a non-empty string) and optionally
    `roles` (a list of strings). Null, or an empty result, means the key is
    unknown: 401, as for a wrong key today.
  - An activity that fails (raises, or times out) is not an unknown key:
    the request is answered 503 so the client retries, and the failure is
    logged without the hash. The middleware's `exceptions` can map the
    activity's own exceptions (an expired key's 401 with its message, say).
  - The call is never a job or a step: it leaves no trace, and neither the
    hash nor the result is logged or stored.
  - `cache_seconds` (0, the default: no cache) keeps a found caller for
    that long, by hash, in the engine's memory. An unknown key is never
    cached, so a key issued a moment ago works at once; a revoked key works
    until its cached caller expires.
- **Static keys and the activity together.** Static keys (from the
  blueprint, or else from `OCTOPUS_API_KEYS`) are checked first, in
  constant time; the activity only when none matches. With an `activity`
  and no keys in the blueprint, the environment's keys still count.
- **Nothing else changes.** A request without a key goes on under
  `auth: any` or `allow_anonymous`, as D30 says, without running the
  activity. The audit's default fields stay as they are.

### The open questions, as decided

1. **The roles header** counts only where nobody authenticated, and only
   when the blueprint sets `roles_header` itself, for a gateway that sets
   the header and strips the client's. Without it, such a caller has no
   roles. This refuses requests that pass today with the header. The
   visualizer, which sends `X-User-Roles` when a reviewer approves a human
   step, needs the setting or the reviewer's token.
2. **The activity gets the hash only** (`key_sha256`), never the key, which
   steers applications to store hashes. One whose keys are stored as
   written hashes them once.
3. **An API key never sets `user_id`**, as D30 says: the activity returns
   `client_id` and `roles`, nothing else.
4. **A failing activity answers 503**, not 401, so clients retry and an
   outage doesn't pass for wrong keys.
5. **Only found callers are cached**, for `cache_seconds` (default 0, no
   cache), at most 10 000 of them, dropping the oldest. Unknown keys are
   never cached; rate limiting is what stops a client hammering wrong keys.
6. **The environment's keys still count** with an `activity`, checked
   before it, like keys in the blueprint.
7. **`roles`** is an audit field a blueprint can list in `fields`, not in
   the default set. Activities get it as `_injected_roles` only, as D30's
   answer 3 does for `auth` and `client_id`.
8. **The settings** are `activity` on the middleware entry, as the audit
   has, and `cache_seconds` in its `config`.
9. **A missing activity** (named but never registered) refuses each
   request with 503 and is logged once, as a step whose activity is
   missing fails when it runs. Blueprints still load before activities are
   registered, as today.

### Implementing it

The core first: roles on named keys and their load checks, the roles in
the context, the role check reading them, the lookup activity with its
cache, and answer 1's roles header. Then the hosts that build their own
middleware: Go, Java and the Python engine; .NET and the Rust SDK get it
from the core, and the Python SDK hands the core what its middleware read,
as for D30. The visualizer's approve call follows answer 1.
Each SDK's own tests cover it, as the conformance runner can't see
middleware.

Versions: roles for keys and the lookup activity are additions. Answer 1
refuses requests that pass today, so the release that carries D31 is a
major in each SDK (Go stays v1), and its upgrade notes say how to keep a
gateway's header (`roles_header`).
`blueprint-reference.md`'s "a caller with an API key has none" is
corrected with it.
That release is core 0.8.0, Python 7.0.0, .NET 6.0.0, Rust 5.0.0, Java 7.0.0
and `go/v1.6.0`. Java skips 6.0.0 on Maven Central if 6.0.0 is still
unpublished then; 7.0.0 carries D30 and D31.

## D30: who called, and how

**Decided 2026-12-18** (proposed the same day); the open questions were
settled as listed at the end.

**Why.** `ResponseAuditMiddleware` runs an activity after each response with
the caller's `user_id` and `customer_tier`. A caller that authenticates
with an API key comes out as nobody. Found on the tutorial's checkout, which
uses `ApiKeyAuthMiddleware`:

```
{'customer_tier': None, 'duration_ms': 197.55, 'job_id': 'job_13c9...',
 'method': 'POST', 'route': '/api/v1/checkout/orders', 'status_code': 201,
 'user_id': None}
```

The API key middleware only checks that the key is in a list
(`valid_keys`/`api_keys`), so it knows nothing about who sent it. The audit
can't tell an API-key caller from an anonymous one, or one key's caller from
another's, so a leaked key can't be traced to its holder.

The audit also differs from one engine to the next (from reading the code,
2026-12-18):

- **The core** (Python on the core, .NET, the Rust SDK) sends `job_id`,
  `route`, `method`, `status_code`, `duration_ms`, `user_id` and
  `customer_tier`. It reads the last two from the request's context, which
  the Python and .NET hosts fill from a JWT's claims. The Rust SDK's host
  doesn't seem to, so there they would always be null. A test with a JWT
  on Python (core engine) recorded `user_id` and `customer_tier`.
- **Go** sends the same fields, read from Gin context keys that nothing
  sets, so `user_id` and `customer_tier` would always be null.
- **The Python engine** sends a request ID of its own (`req_...`) as
  `job_id`, which matches no job. It adds `client_ip` and `timestamp`, and
  defaults to `"anonymous"` and `"STANDARD"`.
- **Java** sends `workflow_name`, `client_ip` and `status`, every claim of
  the token as `auth_claims`, and the response body as `response_data`. It
  leaves `user_id` and `customer_tier` out when the token lacks them.

`customer_tier` is one application's claim built into a general-purpose
middleware: most blueprints have no tier, and others want `tenant_id` or
`role` instead, which they can't get.

And an API can't take both people and systems on one route. With a JWT
middleware and an API key middleware on the same path, each refuses a
request without its own credential, so a request needs both. Today the only
way to accept either is to serve the workflow on two paths, one per kind of
caller.

### The blueprint

```yaml
middlewares:
  - name: ApiKeyAuthMiddleware
    config:
      api_keys:                    # a name for each key
        checkout-web: "k-7f3a9c"
        partner-acme: "k-91be42"
  - name: ResponseAuditMiddleware
    config:
      activity: WriteAuditLog
      fields:                      # what the activity gets; without it, the default set
        - job_id
        - route
        - status_code
        - duration_ms
        - auth
        - client_id
        - user_id
        - claim:tenant_id          # from the caller's token
        - header:X-Request-ID      # from the request
        - query:channel            # from the query string
```

A list of keys (`api_keys: ["k-7f3a9c"]`) keeps working.

### Rules

- **Named keys.** `api_keys` (or `valid_keys`) may be a map from a name to a
  key. Refused at load: an empty name or key, and the same key under two
  names. Keys are compared as today, in constant time.
- **The API key middleware records the caller** when a key matches:
  `auth: "api_key"` and `client_id`, the key's name. For a key given in a
  list, `client_id` is `key:` and the first 8 hex digits of the key's
  SHA-256: enough to tell keys apart and to see which one to rotate. The
  key itself never reaches the context, the audit, the job or a log.
- **The JWT middleware records** `auth: "jwt"`, `user_id` (the `user_id`
  claim, else `sub`) and `client_id` (the `client_id` claim, else `azp`, as
  OAuth client-credentials tokens carry; else null).
- **Without an auth middleware**, or on a path it excludes, `auth`,
  `client_id` and `user_id` are null.
- **`fields` declares the audit payload.** The activity gets exactly the
  fields listed, and nothing else. A field is one of:
  - a name: `job_id` (the job the request ran, else null), `route`,
    `method`, `status_code` (the code the client got), `duration_ms`,
    `client_ip` (as the host derives it, D11), `auth`, `client_id` or
    `user_id`;
  - `claim:<name>`: a claim of the caller's token;
  - `header:<name>`: a request header, matched case-insensitively;
  - `query:<name>`: a query parameter's first value.

  This is the syntax the cache middleware's `key_strategy` already uses. A
  field arrives under the part after its prefix (`claim:tenant_id` as
  `tenant_id`), and is null when the request has no value for it, so the
  payload's shape never changes.
- **Without `fields`**, the default set, the same in every engine:
  `job_id`, `route`, `method`, `status_code`, `duration_ms`, `auth`,
  `client_id` and `user_id`. `customer_tier` is no longer sent unless
  `fields` names it: `claim:customer_tier` gives it back.
- **Refused at load**, naming the field: an unknown name or prefix; two
  fields that would arrive under the same name; and a header that carries
  credentials (`Authorization`, `Cookie`, `Proxy-Authorization`, and the
  header the API key middleware reads). An audit log is the last place a
  token or a key should end up.
- **No job data.** `fields` can't name the job's data (a `data:<path>`):
  it would have to honour masking (D5), and there is no job when a
  middleware refuses the request. An activity that needs the order's
  details belongs in a step.
- **`user_id` is for people.** An API key identifies an application, so its
  name goes in `client_id`, never in `user_id`.
- **Activities** get the caller as `_injected_auth` and
  `_injected_client_id`, like other injected values (D27), but not under
  the bare names, so they never overwrite a `client_id` field the request
  sends.

### Either credential

```yaml
auth: any        # one valid credential is enough; all (the default) is today's rule

middlewares:
  - name: BearerAuthAndClaimsMiddleware
    includes: [/api/v1/checkout/*, /api/v1/account/*]
    excludes: [/api/v1/checkout/quote]
    config: {jwt_secret: "change-me"}
  - name: ApiKeyAuthMiddleware
    includes: [/api/v1/checkout/*, /api/v1/partner/*]
    config: {api_keys: {partner-acme: "k-91be42"}}
```

| Path | Covered by | No credentials | Accepted |
|---|---|---|---|
| `/api/v1/checkout/orders` | JWT and API key | 401 | either |
| `/api/v1/checkout/quote` | API key (the JWT middleware excludes it) | 401 | an API key |
| `/api/v1/account/me` | JWT | 401 | a JWT |
| `/api/v1/partner/orders` | API key | 401 | an API key |
| `/api/v1/catalog` | none | 200 | anyone, as today |
| `/health` | none (never checked) | 200 | anyone, as today |

- **`auth`**, at the top of a blueprint, says how the auth middlewares
  that cover a path combine: `all` (the default, today's rule) or `any`.
  Any other value is refused at load. Auth middlewares are
  `BearerAuthAndClaimsMiddleware`, `ApiKeyAuthMiddleware`, and one
  registered in code as auth.
- **What covers a path** is decided as each middleware decides it today:
  never `/health*`, `/favicon.ico`, `/favicon.png` or `/robots.txt`; with
  `includes`, only a path that matches one; and never a path that matches
  one of its `excludes` (excludes win). There's no second list to keep in
  step.
- **With `all`**, every auth middleware covering a path must pass, as
  today.
- **With `any`**, an auth middleware whose credential is missing lets the
  request on, and one valid credential among those covering the path is
  enough. A credential that is present but wrong (a bad signature, an
  expired token, an unknown key) is refused, as today: only a missing one
  can be made up for by another.
- **The engine checks that someone authenticated.** After the last auth
  middleware, on a path that at least one of them covers, a request with
  no caller (`auth` null) is refused: 401 `UserNotAuthenticated`, naming
  what that path accepts ("send an Authorization bearer token or an
  X-API-Key header"), mapped by `exceptions` like other refusals. With
  `all` the check never fires, as each middleware already refuses a
  missing credential. Nobody declares it: with an auth middleware on a
  path, a caller is required there. A path no auth middleware covers stays
  open, as today.
- **`allow_anonymous: true`** on an auth middleware lets a request without
  its credential through on its paths, for an API that only personalizes
  its answer for a signed-in caller. Where every auth middleware covering
  a path allows anonymous callers, nothing is required there, and the audit
  shows `auth: null`. A wrong credential is still refused.
- **Two credentials in one request** (a token and a key) are refused, 400,
  as ambiguous, under `any`. Under `all` both are required, as today.
- **Roles.** `RoleAuthorizationMiddleware` reads roles from the token, so
  a caller with an API key has none and is refused on a role-guarded path.

### The open questions, as decided

1. **Field names** are `auth` and `client_id`.
2. **A key given in a list** gets a fingerprint as its `client_id`: `key:`
   and the first 8 hex digits of its SHA-256.
3. **Activities** get the caller as `_injected_auth` and
   `_injected_client_id` only, never under the bare names, so a `client_id`
   in the request's body is never overwritten.
4. **`customer_tier`** leaves the payload now, with D30, rather than at the
   next major round: the SDKs have few users yet, so it's cheaper to
   change before more activities read it. A blueprint that wants it lists
   `claim:customer_tier` in `fields`.
5. **Java's extra fields**, `auth_claims` and `response_data`, go. They
   aren't fields a blueprint can declare: every claim and the whole
   response body are more than an audit should carry, and `claim:<name>`
   gives the claims that matter.
6. **Keys from the environment** are a follow-up, not part of D30. Named
   keys sit in the YAML, as keys do today. Prepared 2026-12-19 for the
   release after D30's: an API key middleware with neither `api_keys` nor
   `valid_keys` reads `OCTOPUS_API_KEYS` when the blueprint loads, as
   `jwt_secret` falls back to `OCTOPUS_JWT_SECRET`. It holds `name=key`
   pairs separated by commas, so every key from it is named; an entry
   without a name, an empty key, a key with `:` or `|` (kept for roles), a
   name given twice or one key under two names is refused at load, and the message never shows a key. Keys in
   the blueprint win, even an empty list.
7. **A field's name** is always the part after its prefix
   (`claim:tenant_id` arrives as `tenant_id`); two fields that would arrive
   under the same name are refused at load. No renaming for now.
8. **Job data** can't be named in `fields`.
9. **The setting's name** is `auth` (`auth: any`).
10. **Two credentials under `auth: any`** are refused, 400: it's almost
    always a client's mistake, and refusing leaves nothing to guess.
11. **Auth middleware registered in code** counts as auth only when it's
    registered as auth, with a flag on `register_middleware` (and each
    SDK's equivalent).
12. **Roles for named keys** are left for later.

### Implementing it

The core first: named keys and the load checks, the caller in the context,
`fields` with its load checks, the default payload, the top-level `auth`,
the engine's check that someone authenticated, and `allow_anonymous`. Then
the hosts: the Rust SDK and Go fill
`user_id` (a fix), the Python engine sends the real `job_id` and drops its
defaults, and Java's payload matches. Each SDK's own tests cover it, as the
conformance runner can't see middleware.

Versions: named keys, the `auth` and `client_id` fields, `fields`, the
top-level `auth` and `allow_anonymous` are additions, and `auth: all` keeps
today's behaviour.
Dropping `customer_tier` from the payload breaks an audit activity that
reads it, so each release that carries D30 says so in its upgrade notes,
with `claim:customer_tier` in `fields` as the fix. Java dropping
`auth_claims` and `response_data` (answer 5) breaks the same way.

## D29: a status code for `settle`

**Decided 2026-12-17** (proposed the same day); the open questions were
settled as listed at the end.

**Why.** A blueprint that settles early, such as an order with nothing to
pay, answers with the route's code, the same as an order that went all the
way through. A route that answers `201` for a placed order answers `201` for
an order it settled without placing anything, and a client can't tell the
two apart from the code. Found in the tutorial's checkout (episode 5), where
`step_finish_zero_order` settles a zero-total order.

The jobs list has the same gap. Each SDK works out a job's code from its
state instead of recording the code it answered: Rust and Python list every
`COMPLETED` job as 200, so a route that answers 201 shows 200, and Python
lists a job that is still running as 200. A settle code would be misreported
the same way.

### The blueprint

```yaml
api:
  - route: /api/v1/checkout/orders
    method: POST
    status_code: 201              # a placed order
    steps:
      - id: step_settle_zero_order
        condition:
          field: total_amount
          operator: less_than_or_equal
          value: 0
          then_steps:
            - id: step_mark_settled
              activity: SettleZeroOrder
              is_output: true
            - id: step_finish_zero_order
              settle: true
              status_code: 200    # nothing was placed
              reason: "Order total is 0; settled without payment or email."
      # ... the steps that place the order
```

### Rules

- `status_code` on a `settle` (or `terminate`) step is the code a declared
  route answers when the job settles at that step. The body is unchanged:
  the `is_output` step's output, or the job data (D27). `?raw=1` answers
  with the same code.
- Without it, the route's `status_code` applies, which is 200 by default.
  Blueprints that don't set it answer exactly as today.
- Only 200–299. Any other value is refused when the blueprint loads, naming
  the step: a settled job is `COMPLETED`, and failures already have
  `exceptions` for their codes.
- `status_code` on a step without `settle` or `terminate` is refused when
  the blueprint loads, naming the step: it would do nothing there.
- A `settle` or `terminate` step with a `condition`, `conditions`,
  `branching_step`, `then_steps` or `else_steps` is refused when the
  blueprint loads, naming the step. The engine settles before it checks a
  condition, so the condition and branches never took effect. To settle
  only sometimes, put the settle step in a branch:
  `then_steps: [{id: stop, settle: true}]`. This can refuse a blueprint
  that loads today, so the SDKs that ship it say so in their changelogs.
- `204` answers with no body.
- `/execute` answers as it does today, and `/initiate` answers 202 (added
  2026-12-18, below). The step's trace output gains `status_code` when the
  step sets one, so the stored job shows how it was answered.
- The visualizer's end for the step (drawn by the core since 2026-12-17)
  shows the step's code instead of the route's.

### The code a job was answered with

- The stored job gets `status_code`: the HTTP code the request that ran it
  was answered with. That is the code a declared route answers (its own,
  or a settle step's), the failure's code for a failed or rolled-back job
  (as the answer has it today: the exception's `code`, else 500), and 202
  for `/initiate` or for a request that reached an `await_signal` (D24).
  Until a job is answered, and for a job started from code, it has none.
- A job that waited for a signal keeps 202 when it resumes and ends: it
  records what the client that started it got. How it ended is its state.
- The stores keep it in a column of its own, added to existing tables as
  `error_code` was. Jobs stored before have none.
- Every SDK's job list (`/api/visualizer/jobs`, `/api/jobs`) reports this
  `status_code` instead of working it out. For a job stored before, it
  keeps today's rule.
- The list's item also gets `settled_by`, the `settle` step that ended the
  job, so the visualizer's jobs list can show "COMPLETED (settled)".
- The visualizer's jobs list shows the state and the HTTP code in separate
  columns (done in the core on 2026-12-17, from the code each SDK sends).

### The open questions, as decided

1. **The default** is the route's code, not always 200: nothing changes
   for existing blueprints, and a route that declares `201` keeps it.
2. **`status_code` on a step without `settle`** is refused at load.
3. **A `settle` step with a condition or branches** is refused at load, as
   part of D29.
4. **A job that waited for a signal** keeps 202 as its code.
5. **`/initiate` answers 202** (added 2026-12-18). Every SDK answered 200
   while its job recorded 202, so the job list showed a code the client
   never got. 202 Accepted is what a job that runs on is answered with,
   and it matches D24's 202 for a job that waits for a signal. This
   changes what clients of `/initiate` get, which each SDK's changelog
   says.

### Implementing it

The core first: the settle code, recording `status_code` (the job model,
the stores, the route answers) and a job-list item the hosts can use. Then
Go, the Python engine and Java; .NET, Rust and Python on the core follow the
core, each changing its job list to report the recorded code. Each SDK's own
tests cover it, as the runner can't see HTTP codes yet. The key and the
field are additions; the two new load checks can refuse a blueprint that
loads today, which each SDK's changelog says.

## D24: waiting for a signal

**Decided 2026-12-14** (proposed 2026-12-12); the open questions were
settled as listed at the end.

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
| `allow_self` | human | `true` lets the caller who started the job send the signal. Default `false`: self-approval is refused (`403`). |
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

### Cases

Written 2026-12-20, `pending` for each engine until it ships D24 (see the
suite's README, "Pending cases").

| Case | What it covers |
|---|---|
| 042 | A person: pause, lookup while waiting, signal, lookup after. |
| 043 | Wrong name; a second signal after the wait is over (over HTTP, and through the engine's own API). |
| 044 | Timeout resumes with `timed_out`. Gated for the core, Rust and Go, which pass it already. |
| 045 | Webhook on the shared URL: correlation, an event in `events`, an ignored event, a wrong key. |
| 046 | Signed webhook on the job's own URL, delivered twice; a bad signature. |
| 047 | Webhook delivered before the job reaches the wait. |
| 048 | Refused at load: a webhook wait without `verify`. |
| 049 | Refused at load: an unknown key in `await_signal`. |
| 050 | Refused at load: a condition on an `await_signal` step. |

The runner contract has what they need (README, "Signals, time and
HTTP"): `before` and `then` actions on a run (`signal`, `advance_clock_s`,
`request`), a run that starts with a `request`, `{job_id}` in requests and
expectations, the `http_*` expectations, and `api_key` and `env` on a
case. The core, Rust, Go, .NET and Python runners do `signal`,
`advance_clock_s` and `request` (the core and Rust since the core
implemented D24, 2026-12-20; .NET, Go and Python since each implemented it,
2026-12-21); the Java runner records a `request` as unsupported.

Not in the contract yet: a verified caller a runner can present, for a
wait's `roles` and `allow_self` (each SDK's own tests cover them), and
D5's route rule.

### Implemented in the core (2026-12-20)

The core implements D24, so Rust has it through its host, and .NET through
the C ABI (2026-12-21: the paused answer, the lookup, the signal and the
webhook each have a call). The core, Rust and .NET pass 042–050. They ship
it in the D24 release: core 0.9.0, Rust 6.0.0 and .NET 7.0.0. Settled
while implementing it:

- **The paused answer carries `output`** (decided 2026-12-20): what the
  route returned before the wait, when it returned something, so a route
  can prompt its client ("check your phone") and then wait. The other five
  keys are as above. `/execute` and the lookup give the job's output the
  same way.
- **A job looked up while it runs** (after a webhook resumed it, or
  started by `/initiate`) answers `202` like a paused one, with
  `waiting_for` and `expires_at` null.
- **Without an engine API key**, the signal and lookup routes let in what
  the tooling routes would (this machine, or the tooling authorizer), as
  the signal route did before. A request that isn't let in gets `401`.
- **Webhook answers** besides those above: `404` for a wait name the
  blueprint doesn't have, for a shared URL when the wait has no
  `correlate`, and for a job of another workflow; `400` for a body that
  isn't a JSON object, or a shared-URL body without the `correlate` value.
  A second early delivery for the same job or value answers
  `already_received`.
- **`_signal_paths`** is set on every job of a blueprint with a webhook
  wait, and is left out of every answer, like the injected fields.
- **Early signals and the record of taken waits** are kept in memory (for
  the wait's `timeout_seconds`, else an hour; a taken wait at least an
  hour, so a late duplicate isn't kept for a later job), whatever the stores: a
  restart forgets them, as it forgets paused jobs with the in-memory
  suspension store (the only one the core has).
- **Auth middlewares** run on the webhook routes like any other route; a
  blueprint excludes them for providers that can't send its token
  (`excludes: ["/api/v1/orders/webhook/*"]`).
- **Two webhook waits with one name** are refused at load unless they are
  the same wait (in two branches, say): the URL names the wait.
- **A host that isn't Rust** gives the core the caller as `{api_key_ok,
  auth_claims, roles}`. `api_key_ok` means the request carries the engine
  key, or the engine has none and the tooling rule lets the caller in.
  A webhook reaches the core with its headers and its raw body, byte for
  byte, for `verify` (.NET, 2026-12-21).
- **A condition on a wait step is refused at load** (decided 2026-12-21):
  `condition`, `conditions`, `then_steps`, `else_steps` or `branching_step`
  on an `await_signal` (or `human_step`) step. The job pauses before
  anything else on the step and resumes at the next one, so they would
  never be checked; before, they were ignored without a word. To wait only
  sometimes, put the wait in a branch, as for a settle step (D29). Case 050.

### Implemented in Go (2026-12-21)

Go has an engine of its own, so it implements D24 as the core does, with
the same answers and messages, and passes 042–050:

- the long form is read from YAML into `WorkflowStep.SignalWait`, and
  checked at load as the core checks it;
- the pipeline keeps early webhook signals and the waits already taken, in
  memory, and takes a wait under the same lock a job takes to reach it;
- the gin host answers `/execute` and declared routes with the paused
  answer, and mounts `result/`, `signal/` and `webhook/`; the caller is the
  engine API key (or, keyless, the tooling rule and `ToolingAuthorizer`),
  `auth_claims` and `roles` from the request's context;
- its runner sends `request`s through the SDK's router, in process.

Go keeps to v1, so it shipped in a minor release, `go/v1.7.0` (tagged
2026-12-21 on `cdcf05c`), though it changes answers as the other SDKs'
majors do.

### Implemented in Python on the core (2026-12-21)

The Python SDK runs on the core, so it implements D24 as .NET does, and
`python-core` passes 042–050. Its own engine (`engine="python"`, and where
there is no core wheel) still refuses `await_signal` and `human_step` at
load, now saying they need the core; `python` stays pending on 042–050.

- The binding (`octopus-core` 0.9.0) gains `paused_answer`, `call_result`,
  `call_signal` and `call_webhook` on `Engine`, each answering `(status,
  headers, body)`, with the caller as a dict, `{api_key_ok, auth_claims,
  roles}`, and the webhook's raw body as bytes.
- The SDK answers `/execute` and declared routes with the core's paused
  answer, mounts `result/`, `signal/` and `webhook/` on the core, strips
  `_signal_paths` from answers, and has `OctopusLiveEngine.signal` for
  code. The caller is the engine API key (or, keyless, the tooling rule and
  `tooling_authorizer`), and `request.state.auth_claims` and `.roles`.
- Blueprints are parsed in Python and given to the core, so a blueprint
  that waits is given to the core when it loads, which checks the wait (its
  long form, and no condition on the step); one the core refuses isn't
  kept.
- Its runner runs either engine: `run.py --engine core` reports
  `python-core`, and sends `request`s through the SDK's FastAPI app in
  process.

### Settled questions (2026-12-14)

1. **A job started without a verified identity** is looked up at its
   `status_url` with the engine API key only (or by a caller with the
   wait's `roles`). The job ID isn't treated as a secret: Python and .NET
   accept client-chosen IDs, which can be guessable.
2. **Self-approval** is refused (`403`) when the signal's verified `sub` is
   the one that started the job, unless the wait sets `allow_self: true`.
3. **Early signals** are kept for the wait's `timeout_seconds`, or one hour
   when it has none.
4. **Names** stay as proposed: `result/`, `signal/`, `webhook/`, and the
   keys `correlate.body`, `correlate.job_field`, `verify.hmac_sha256`.
5. **Signatures:** hex HMAC-SHA256 of the raw body (`hmac_sha256`) and
   `api_key` first. A timestamped scheme with a replay window can come
   later as another `verify` key, without changing these.
6. **Versions:** an SDK that ships D24 takes a major version, since the
   paused answer changes from `200` to `202`.

## D23: loop checks and loop bodies

**Decided 2026-12-14.** Why: a loop's own `condition` is evaluated once,
before any item, and a loop with no `activity` skips every item, so
blueprints that branch per item ran the wrong steps without an error (see
to-be-done).

### Checks at load

Refused, naming the step:

- a `loop` or `for_each` with neither `activity` nor `steps` (it does
  nothing);
- a loop with both `activity` and `steps` (a body that wants the activity
  lists it as its first step);
- a loop step whose `condition` or `conditions`, or any step in its
  `then_steps` / `else_steps`, names the item variable (`item_variable`,
  default `item`), `_item` or `_index`. The gate runs before any item and
  the branches after the loop, in the job's scope. A job field that
  shares the variable's name is refused too.

Refusing breaks blueprints that load today, so an SDK that ships the
checks takes a major version.

### `loop.steps`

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
            - {id: step_free_express, activity: HandleFreeExpress}
          else_steps:
            - {id: step_parcel, activity: HandleStandardParcel}
```

- **Scope:** each item runs on a copy of the job's data plus the item
  (`item_variable`, `_item`, `_index`). What a body step returns is seen by
  the item's next steps only.
- **Output:** an item's output, in `collect` (D22) and `<step_id>_results`,
  is its steps' outputs merged in order. It is not merged into the job's
  data.
- **Failure:** an item fails when one of its steps fails (after that step's
  `retry_policy`); its remaining steps don't run. With `continue_on_error`
  the loop goes on to the next item, and `failed[].error` is that step's
  error; without it, the loop step fails (D19).
- **Refused in the body:** `jump_to`, `rewind_to_step_index`, `async`,
  `await_signal`, `settle`, `terminate`, `compensate`, `is_output`,
  `compensation` (per-item compensation may come later as its own
  decision), and a nested `loop`.
- **Limits:** `max_iterations` is for the whole loop; `timeout_seconds` and
  `exceptions` apply per body step, as on any step.
- **Traces:** nested under the loop's trace, as `items: [{index, steps:
  [...]}]`. The visualizer draws the body inside the loop's node, with the
  count of items per branch.

Conformance cases come first (a branch per item, a failed item with and
without `continue_on_error`, `collect` with branches), then the core, Go,
the Python engine and Java, as for D22.
