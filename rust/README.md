# OCTOPUS Live Engine (Rust)

Runs OCTOPUS YAML workflow blueprints inside your process: no Temporal server, worker or queue. It suits request-reply APIs that answer from memory, such as fraud scoring, tax and pricing, or login flows.

- Steps with conditions, loops, jumps, retries, timeouts and saga compensation.
- Declarative middlewares: API key, HS256 JWT, required roles, IP allow-list, rate limit, payload validation, caching and audit.
- An HTTP server with an interactive visualizer at `/visualizer`, and live events per job at `/stream/<job_id>`.
- Jobs in memory, or in Redis, Postgres, MySQL, SQL Server or SQLite.

The engine itself is [`octopus-live-core`](https://crates.io/crates/octopus-live-core), the same core the Python SDK runs on; this crate adds the HTTP routes, middlewares and visualizer around it.

## Use

```rust
use octopus_live_engine::{OctopusLiveEngine, ValueMap, vmap};

let mut engine = OctopusLiveEngine::new("");
engine.load_blueprints_from_directory("./config").unwrap();

engine.register_activity("CalculateTax", |input: &ValueMap| -> Result<ValueMap, String> {
    let amount = input.get("amount").and_then(|v| v.as_f64()).unwrap_or(0.0);
    Ok(vmap! {
        "tax" => amount * 0.15,
        "total" => amount * 1.15,
    })
});

// Run a workflow in the request...
let state = engine.execute_sync("order_tax_pipeline", vmap! { "amount" => 200.0 }).unwrap();

// ...or serve every workflow over HTTP, with the visualizer.
engine.start_server(8001).unwrap();
```

Every workflow is then served under `/api/v1.0.0/<workflow>`: `POST /execute` runs it in the request, and `POST /initiate` answers `202` with a job ID and runs it in the background.

For a complete service, with a branch, an error mapped to a 400 and the
visualizer, start from the hello-world example:
[examples/rust/hello_world](https://github.com/martinkatamba/octopus_live_engine/tree/main/examples/rust/hello_world).

![A job's path through the hello_world route, in the visualizer](https://raw.githubusercontent.com/martinkatamba/octopus_live_engine/main/examples/rust/hello_world/screenshots/02_vip_job.png)

*PNG*, *SVG* and *PDF* in the graph's toolbar export the picture as it is on
the canvas: in the orientation you switched to, with the steps where you
dragged them, and the whole graph whatever the zoom. A header names the
workflow and, for a job, its ID, state, HTTP code and when it ran. *PDF* opens
the print dialog (pick *Save as PDF*) and, for a job, lists each step's timing
under the picture, then the compensations that ran. No inputs, outputs or
claims go into any of them.

## Upgrading to 12.0.1

12.0.1 runs on `octopus-live-core` 0.19.1, which fixes the visualizer's
picture of a refused request. A refusal is a job whose one step,
`ingress_guards`, failed (D48), but 12.0.0's diagram drew the guards as
passed unless a middleware's `exceptions` entry named something in the
job's error. The guards are now drawn failed when the job's trace has
`ingress_guards` failed. No answer changes.

## Upgrading to 12.0.0

12.0.0 runs on `octopus-live-core` 0.19.0. It carries decisions D47 (a raw
answer needs the tooling rule) and D48 (a refusal is a job), and keeps an
entry's headers with stored jobs. It's a major because a request can now
get a different answer:

- **`?raw=1` is for tooling callers (D47).** On a declared route or an
  upload route, the raw answer (the job's data and traces) now goes only to
  a caller the tooling rule lets in: by default one on this machine, or one
  with the engine API key; `ToolingAccess::Open`, `Disabled` and the
  tooling authorizer apply. Anyone else gets the route's normal answer.
- **A refusal is a job (D48).** A request a blueprint's middleware refuses
  is now a failed job `job-mw-...`, listed with the route's workflow's
  jobs, with its ID in `X-Job-ID` and in the audit listed first.
- **The core's SQL and DuckDB stores keep an entry's `headers`**
  (`error_headers`), so a job answered from the store sends them too.

What's new, for the core crate's own users: `RecordsRefusals`, which wraps
each built-in in `middleware_chain()`, and `PipelineManager::state_store()`.

See [A raw answer needs the tooling rule](../core/conformance/decisions.md#d47-a-raw-answer-needs-the-tooling-rule)
and [A refusal is a job](../core/conformance/decisions.md#d48-a-refusal-is-a-job).

## Upgrading to 11.0.0

11.0.0 runs on `octopus-live-core` 0.18.0. It carries decision D46:
middlewares are the app's. It's a major because a request can now be
refused, or recorded, where it wasn't before:

- **Every declaration of a middleware applies (D46).** The core kept only
  the first declaration of a name, so a second blueprint's
  `ApiKeyAuthMiddleware` (its keys and its paths) was dropped. Now each
  declaration guards the paths its `includes` and `excludes` say, on any
  workflow's route, in the order the blueprints were registered; two set up
  differently are two middlewares, and an exact repeat runs once.
- **A post-request entry keeps to its `includes`.** `ResponseAuditMiddleware`
  (or `type: post-request`) ran on every path but its `excludes`; now an
  `includes` limits it, as on Python and Java.
- For the core crate's own users, `ResponseAuditMiddleware` gains
  `includes` and `ChainLink` gains `source`, so a struct literal of either
  needs the new field.

What's new in the core crate: `env::var` and `env::set_var`, values the
core reads before the process's environment variables (`OCTOPUS_JWT_SECRET`,
`OCTOPUS_API_KEYS`, a webhook's `secret_env`, ...), and
`routes::route_can_wait`, whether a route can pause for a signal.

See [Middlewares are the app's](../core/conformance/decisions.md#d46-middlewares-are-the-apps).

## Upgrading to 10.0.0

10.0.0 runs on `octopus-live-core` 0.17.0. It carries decision D45: files
on every SDK. It's a major because a blueprint that loaded before can now
answer differently, or not load, and because a struct gains fields:

- **A route with `files:` takes `multipart/form-data` (D45).** Rust
  ignored `files` and took JSON; now such a route refuses a JSON body
  (`415`), and an upload it can't take is answered before a job starts
  (`415`, `413` or `400`, with no `X-Job-ID`). See [Files](#files).
- **A mistake in `files` fails the load**, naming the route and the file,
  with the messages Python gives: an unknown key, a size or `keep` that
  doesn't read, `max_count` without `multiple: true`, a name given twice
  or one the engine sets (`job_id`, `client_ip`, `client_host`, `_…`), or
  `files` on a route that isn't POST, PUT or PATCH.
- **`APIEndpointConfig` gains `files` and `files_error`, and
  `RouteConfig` gains `upload_owner`.** Code that builds either as a
  struct literal needs `..Default::default()`. For the core crate's own
  users, `RouteRequest` gains `uploads`.

What's new:

- `file_bytes`, `file_path` and `discard_file` read and drop a file from
  its descriptor; reading one that isn't kept any more is `UploadGone`
  (`UPLOAD_GONE`, 410), which isn't retried.
- A retried upload under the same `X-Job-ID` gets the first answer (D44),
  as on Python.
- `/openapi.json` shows such a route's form: each file as `format:
  binary`, with its types and size.

See [Files on every SDK](../core/conformance/decisions.md#d45-files-on-every-sdk).

## Upgrading to 9.4.0

9.4.0 runs on `octopus-live-core` 0.16.0. Nothing changes for Rust's API:
0.16.0 counts a file a request uploaded, one whose descriptor's `id` is
listed under `_uploads`, without that `id` when it compares a repeated job
ID's request (D44), and `apply_injections` drops a `_uploads` the client
sent, as it drops `_injected_*`. Rust takes no files, so only a client that
sends `_uploads` itself sees a difference: activities no longer get it.

## Upgrading to 9.3.0

9.3.0 runs on `octopus-live-core` 0.15.0. Nothing changes for Rust: 0.15.0
makes `Engine::close_state_store` wait, up to `CLOSE_WAIT` (10 s), for the
work still running in the background before it closes, adds
`Engine::close_state_store_within`, and gives `IAsyncActivityDispatcher` a
`wait_idle` that doesn't wait by default, so a dispatcher of your own still
compiles (D42).

## Upgrading to 9.2.0

9.2.0 runs on `octopus-live-core` 0.14.0. Nothing changes for Rust: 0.14.0
adds `IStateStore::close` (D41), which lets a store go of its files and
does nothing by default, so a store of your own still compiles, and
`Engine::close_state_store` on the core's engine, for hosts whose engine
outlives their app (Python's, under FastAPI). A Rust engine's SQLite file
is closed when the engine is dropped, as before.

## Upgrading to 9.1.0

9.1.0 runs on `octopus-live-core` 0.13.0. Nothing changes for Rust: 0.13.0
adds `octopus_core::adapters::outbound::sql_backend::open_sqlite_files()`,
the SQLite files the core's stores have open in this process, for hosts
whose own SQLite would be a second copy (Python's, D40). A Rust app's
`rusqlite` shares the core's SQLite (cargo links one `libsqlite3-sys`), so
that hazard doesn't arise here.

## Upgrading to 9.0.0

9.0.0 runs on `octopus-live-core` 0.12.0, with decisions D36 to D39 and the
tutorial's fixes for issues 32, 33 and 37. What can break:

- **A step's catch-all `exceptions` entry answers (D36).** An entry with `exception: '*'` (or
  `exception`, `error`) on a step now answers that step's errors no named entry matched, before any
  middleware's entries and the global handler; it was never used. The order is: the step's named
  entries, the step's catch-all, the middlewares' named entries, their catch-all, the global handler.
  A catch-all is never matched as a name, and doesn't stop retries (D35 counts named entries only).
- **With a persistent store, a paused job resumes after a restart (D38).** A blueprint's
  `persistence:` store (SQLite, PostgreSQL, MySQL, SQL Server, Redis, DuckDB) keeps each job's wait in the
  store too (a table `octopus_waits`), so `POST signal/<job_id>` works after a restart, and a timeout
  that passed while the engine was down fires a few seconds after it starts. A wait is taken once
  however many engines share the store. A store you set in code keeps
  waits only if it implements `IWaitStore` and returns it from `IStateStore::waits`.

What's new:

- **A person's wait can declare `fields` (D37)**, checked before the wait is taken:
  `{"aproved": true}` answers `422 SignalDataInvalid` and the job keeps waiting for a signal that fits.
- **`octopus_live::domain::ports::IWaitStore`** (D38) and **`octopus_core::deadline::activity_time_left()`**
  (D39): an activity reads, from inside the call, the time its step's `timeout_seconds` leaves it. A
  timed-out activity is still abandoned; use it to give the activity's own call a deadline.

See [A step's catch-all](../core/conformance/decisions.md#d36-a-steps-catch-all),
[What a signal must hold](../core/conformance/decisions.md#d37-what-a-signal-must-hold),
[Waits kept with the jobs](../core/conformance/decisions.md#d38-waits-kept-with-the-jobs) and
[A timed-out call is stopped where it can be](../core/conformance/decisions.md#d39-a-timed-out-call-is-stopped-where-it-can-be).

## Upgrading to 8.0.0

8.0.0 runs on `octopus-live-core` 0.11.0, with decisions D33, D34 and D35 and the tutorial's fixes.
What can break:

- **Middleware values reach activities only as `_injected_*` (D33).** What the bearer middleware's
  claims mapper returns (by default every claim) is in the data as `_injected_<name>` only:
  `data["sub"]` is now `data["_injected_sub"]`. A bare name in the data is always what the client
  sent. The caller's user is new as `_injected_user_id`, beside `_injected_auth`,
  `_injected_client_id` and `_injected_roles`. The verified claims stay under `_auth_claims`.
- **More blueprints are refused when they load:** an operator no engine knows in a `condition` or
  `conditions` (it was false), and a `jump_to` naming no step of its flow (it was ignored).
- **An error mapped to a 4xx isn't retried (D35).** When an `exceptions` entry naming the error's
  type (the step's, then a middleware's; not a catch-all or the global handler) gives it a 4xx
  `code`, the attempt isn't retried. An entry without a `code` doesn't stop retries.
- **A failure's answer carries the `headers`** of the `exceptions` entry or global handler that
  mapped it (on the state as `error_headers`), and a catch-all entry and the global handler record
  the error's own type, not `*`.
- **A `compensate` step's rollback (D34)** answers `error: "Compensated"` with its `reason` as
  `detail` (it was hidden), and its `status_code` (400–599) when it sets one. A compensation that
  fails marks the job `compensation_failed: true`.
- **A loop step's failed item** fails the step with the item's own error, which the step's
  `exceptions` map as any step's (it was wrapped as "loop step '...' failed at item N"), and its
  `compensation` runs when a later step fails.
- **A store set with `set_state_store` wins over a blueprint's `persistence:`**, as the reference
  says; the blueprint's store replaced it.
- **Masking:** a field a step masks is masked in every step's live events, and the step's own
  `mask_value` stays on its trace. A `masking:` block without a `mask_value` no longer resets the
  blueprint's to `********` (`MaskingConfig::mask_value` is empty when not given).
- **A job's own webhook URL for a job that doesn't exist** answers `404 NotFound` and keeps
  nothing (it answered `202`).

What's new:

- The visualizer's rate-limit label shows the blueprint's limit ("Quota: 5 req/30s").
- For the core crate's own users: `WorkflowBlueprint::step_mask_config` and
  `mask_value_for_step_id`, `ExecutionState::compensation_failed`, and `KNOWN_OPERATORS` with
  `is_known_operator`.

## Upgrading to 7.0.1

7.0.1 runs on `octopus-live-core` 0.10.1, which fixes one D32 answer. 7.0.0 counted a token's claims,
which the bearer middleware copies into the data under their bare names, as part of the request, so a
retry with a refreshed token (a new `iat` and `exp`) was `422 JobIdReused`. `request_origin` now leaves
out every key holding what middleware recorded for it, under `_injected_<key>` or in `_auth_claims`,
and the retry gets the first answer. A field the client sent still counts. A job a bearer caller
started on 7.0.0 keeps the fingerprint it was stored with, so retrying it after the upgrade is `422`:
send a new ID.

## Upgrading to 7.0.0

7.0.0 runs on `octopus-live-core` 0.10.0, which decides job IDs and repeats as decision D32 says
(see the blueprint reference's [Job IDs and repeats](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#job-ids-and-repeats)). Over HTTP this matters with
`allow_client_job_ids`; from code, whenever the payload has a `job_id`. What can break:

- **Tracing headers and `?job_id=` no longer name the job.** With `allow_client_job_ids`, a job ID
  comes from `X-Job-ID`, else the body's `job_id`. Up to 6.0.0 `X-Request-ID`, `X-Correlation-ID`
  and `?job_id=` did too, so two requests sharing a trace got one job: the second got the first
  one's answer and nothing ran. Each now runs as a job of its own.
- **A repeated job ID can be refused.** The same caller with the same request still gets the first
  answer. The same ID with a different request answers `422 JobIdReused`; from another caller, or
  on another workflow or route, `409 JobIdInUse`; while the job runs, `409 JobInProgress`. A
  refusal is `{error, detail, status_code, job_id, status: null}` with the ID in `X-Job-ID` and no
  `X-Execution-Status`; nothing runs and nothing is saved. `/initiate` answers it the same way.
  Query values are part of the request, so a repeat that adds or drops one (`?raw=1` included) is
  `422`.
- **A failed or rolled-back job replays its failure.** Up to 6.0.0 the same ID ran it again. Send a
  new ID to try again.
- **Repeats are found in the store after a restart**, and a new run never overwrites a stored job.
  A job stored by 6.0.0 or before doesn't record who sent it, so its ID is now `409 JobIdInUse`.
- **From code**, `execute_sync` with a `job_id` follows the same rules, as one trusted caller: a
  refusal is `Err` with an unsaved state whose `error_type` (`JobIdReused`, `JobIdInUse` or
  `JobInProgress`) and `error_code` name it. `initiate_async`'s error is `"<type>: <message>"`.

What's new:

- The job keeps who sent it and a SHA-256 of the request, under `_job_origin` in its data. Answers
  and the visualizer leave it out; activities see it, as they see `_auth_claims`.
- A wait with `input` keeps `_auth_claims` and `_job_origin`, so the job's starter can still look
  it up at `result/{job_id}` once it has run on (6.0.0 refused them).
- The visualizer draws `jump_to` (and the index jumps) as a dashed edge to the target, lit when the
  job took it.
- For the core crate's own users: `request_origin`, `is_job_id_refusal`, `job_id_refusal_of`, and
  the `JOB_ORIGIN`, `JOB_ID_IN_USE`, `JOB_ID_REUSED` and `JOB_IN_PROGRESS` constants.

## Upgrading to 6.0.0

6.0.0 runs on `octopus-live-core` 0.9.0, which implements decision D24, waiting for a signal (see
the blueprint reference's
[Waiting for a signal](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#waiting-for-a-signal)).
What can break:

- **A request that reaches an `await_signal` step answers `202 Accepted`** (it answered the route's
  code, `200`), with `Location` and `{job_id, status, waiting_for, expires_at, status_url}`, plus
  `output` when the route returned something before the wait. Look the job up at `status_url`
  (`GET .../result/<job_id>`).
- **The signal route needs the engine API key** when the engine has one, or one of the wait's
  `roles`; it went by the tooling rule. Without a key, a caller from another machine gets `401` (it
  got `403`).
- **The long form of `await_signal`** (a map) loads again, and is checked: an unknown key, a webhook
  wait without `verify`, or a key of the other kind of wait is refused.
- **A condition or branches on a wait step are refused at load** (`condition`, `conditions`,
  `then_steps`, `else_steps`, `branching_step`): they were ignored, as the job pauses first and
  resumes at the next step. Put the wait in a branch.

What's new:

- **Webhook signals**: `source: webhook` with `verify` (`hmac_sha256` or `api_key`), `events`,
  `event_field` and `correlate`, on `POST .../webhook/<name>` and `.../webhook/<name>/<job_id>`.
  Early deliveries are kept until the job reaches the wait; duplicates answer `already_received`.
- **Who may send a person's signal**: `roles`, and `allow_self` (self-approval is refused by
  default).
- **`GET .../result/<job_id>`**: `202` while the job waits, then what its request would have
  answered.

## Upgrading to 5.0.0

5.0.0 runs on `octopus-live-core` 0.8.0. What can break (decision D31):

- **The roles header no longer counts unless the blueprint names it.** `RoleAuthorizationMiddleware`
  used to read `X-User-Roles` (or its `roles_header`) whenever no token was verified, so any client,
  or a caller with an API key, could claim any role by sending it. Now the roles come from the auth
  middleware that accepted the caller, a caller someone authenticated has no others, and the header
  counts only for a request nobody authenticated and only when the blueprint sets `roles_header`.
  Behind a gateway that sets the header (and strips the client's), keep it with `roles_header:
  X-User-Roles` in the middleware's `config`. To let an API key caller through, give its key roles
  (below).
- **Blueprints are refused when they load** for:
  - an API key's roles that aren't a list of names, an empty role, or a role holding `,`, `:` or
    `|`;
  - an `api_keys` entry with a field other than `key` and `roles`;
  - `cache_seconds` that isn't a whole number, 0 or more;
  - for an API key middleware without keys of its own, a bad `OCTOPUS_API_KEYS` (the message never
    shows a key);
  - `await_signal` or `human_step` given as a map or a list, D24's long form, which isn't implemented
    yet. Before, the job ran past the wait without stopping. Give the signal's name: `await_signal:
    manager_approval`.

What's new:

- **API keys can have roles**: `api_keys: {back-office: {key: "k-2c71d0", roles: [admin]}}`, and the
  role check lets their callers through.
- **Keys from the environment**: an API key middleware without `api_keys` or `valid_keys` reads
  `OCTOPUS_API_KEYS`, `name=key` or `name=key:role1|role2` pairs separated by commas.
- **Keys from an activity**: `activity: VerifyApiKey` on the middleware asks it about a key no other
  key matches. It gets the key's SHA-256 (`key_sha256`), `header`, `route` and `method`, never the
  key, and answers `client_id` and `roles`, or nothing for an unknown key. `cache_seconds` remembers
  callers it found. If it fails or isn't registered, the request gets 503 `ApiKeyLookupFailed`; the
  middleware's `exceptions` can map its own error.
- **`roles` is an audit field** to list in `fields`, and activities get the roles as
  `_injected_roles`.
- **A middleware registered in code** records the caller's roles for the role check: `c.set("roles",
  Value::Array(...))` with a list of names.

See the blueprint reference's
[Roles](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#roles).

## Upgrading to 4.0.0

4.0.0 runs on `octopus-live-core` 0.7.0. What can break:

- **The response audit no longer sends `customer_tier`** (decision D30). An audit activity that
  reads it gets nothing: list `claim:customer_tier` in the audit's `fields` to get it back. Without
  `fields` the activity gets `job_id`, `route`, `method`, `status_code`, `duration_ms`, `auth`,
  `client_id` and `user_id`.
- **Blueprints are refused when they load** for:
  - a top-level `auth` other than `all` or `any`;
  - an API key map with an empty name or key, a key that isn't a string, or one key under two names;
  - an audit field that is unknown, arrives under the same name as another, or names a credential
    header (`Authorization`, `Cookie`, `Proxy-Authorization`, `X-API-Key`, or the auth middlewares'
    own headers).

What's new:

- **The auth middlewares record who called**: `auth` (`jwt` or `api_key`), `client_id` (an API key's
  name, or a token's `client_id` or `azp` claim) and `user_id` (a token's `user_id` or `sub` claim).
  The audit gets them, and activities get `_injected_auth` and `_injected_client_id`.
- **API keys can be named**: `api_keys: {checkout-web: "k-7f3a9c"}`. A key given in a list is
  recorded as `key:` and 8 hex digits of its SHA-256.
- **`fields` on the response audit** lists what its activity gets: names, `claim:<name>`,
  `header:<name>` and `query:<name>`.
- **`auth: any`** at the top of a blueprint: one valid credential among the auth middlewares
  covering a path is enough, and the engine refuses a request with no caller (401) or two
  credentials (400) on the paths they cover. `allow_anonymous: true` on an auth middleware lets a
  request without its credential through.
- **A middleware registered in code can count as auth**:
  `engine.register_custom_auth_middleware("SessionAuth", "a session cookie", factory)`. It calls
  `c.set("auth", ...)` (and `client_id` or `user_id`) for the caller it accepts, and lets a request
  without its credential on.

See the blueprint reference's [Who called, and
how](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#who-called-and-how).

Also: the audit gets `user_id` and `job_id`, which it never did.

## Upgrading to 3.0.0

3.0.0 runs on `octopus-live-core` 0.6.0. (2.1.1 was never published; its fix is here.) What can
break:

- **`POST /initiate` answers `202 Accepted`**, with the same body. Up to 2.1.0 it answered `200`. A
  client that checks for `200` must accept `202`.
- **Three kinds of blueprint are refused when they load** (decision D29), naming the step:
  - a `settle` or `terminate` step with `condition`, `conditions`, `branching_step`, `then_steps`
    or `else_steps`. The step settled before checking them, so they never took effect. To settle
    only sometimes, put the settle step in a branch: `then_steps: [{id: stop, settle: true}]`;
  - `status_code` on a step that doesn't settle;
  - a settle step's `status_code` outside 200–299.
- **`WorkflowStep` and `ExecutionState` have a new field, `status_code`.** Code that builds either
  with a struct literal must set it, or end with `..Default::default()`.

What's new:

- **A settle step can set the answer's code** (D29). `status_code` on a `settle` step is what a
  declared route answers when the job settles there, `?raw=1` included; without it, the route's own
  code, as before. A `204` goes out with no body, no `Content-Type` and no `Content-Length` (the
  server now drops the length for every 204 and 304). The settle step's trace output gains
  `status_code`.
- **The stored job records the code its request was answered with**, in `ExecutionState::status_code`
  and in each store (a column added to an existing database, as `error_code` was): a declared route's
  code or its settle step's, a failure's code, or `202` for `/initiate`. A repeated `job_id` answers
  with the first request's code. The job lists report it, and `settled_by`, the step that settled the
  job; a job without one is listed as before.
- **Background compensations are recorded in the stored job** (decision D4, from 2.1.1). With
  `compensation_mode: async`, each compensation's `<step>.compensation` trace in the stored job goes
  from `DISPATCHED` to `COMPENSATED` with its output, or `FAILED` with the error, when it finishes,
  and its output is merged into the stored job's data, masked like the rest. Up to 2.1.0 the trace
  stayed `DISPATCHED` and the output was dropped. The state a request returns is unchanged: it
  can't have their output, since they run after it. The visualizer's step inspector says such a
  compensation ran in the background.

## Upgrading to 2.1.0

2.1.0 runs on `octopus-live-core` 0.5.0, whose types this crate re-exports. No breaking change: the
core gains functions and the jobs gain traces.

- **`?raw=1` leaves the injected values out of the step traces** (security fix, decision D27). On
  `/execute` and on declared routes, each trace's `input_payload` carried `_injected_*` fields,
  `_auth_claims` (the token's claims) and the values auth middleware set, though the answer's `data`
  left them out. Activities still get them, and the stored job keeps them.
- **Each compensation leaves a trace**, `<step>.compensation`, in the order they ran: `COMPENSATED`
  with its output, `FAILED` with the error, `SKIPPED` when no activity has that name, or `DISPATCHED`
  under `compensation_mode: async`. A rolled-back job's traces include them, so code that counts a
  job's traces sees more.
- **The visualizer:**
  - The step inspector says whether a step's compensation ran in the job, and the banner counts the
    compensations that ran, or says "NO COMPENSATION RAN".
  - A `settle` step ends at an end node of its own, labelled with the route's code, instead of
    leading on to the next step.
  - The jobs list shows a job's state and its HTTP code in separate columns, with a filter for each.

## Upgrading to 2.0.0

2.0.0 runs on `octopus-live-core` 0.4.0, whose types this crate re-exports.

- **`IWorkflowEngine` has a new required method**, `initiate_async_from(workflow, route, method, payload)`.
  `initiate_async` now calls it with no route. Code that implements the trait itself (to pass its own
  engine to `register_live_routes`, say) must add it; code that only uses `OctopusLiveEngine` changes
  nothing.
- **`POST /initiate` applies what auth middleware injects** (security fix), as `/execute` always did.
  Up to 1.2.0 it skipped that step: a client could send `_injected_*` fields that reached the
  activities, and a `user_id` it sent wasn't replaced by the authenticated one.
- **A job started by `POST /initiate` records its route, method and client**, as a declared route's
  job does (decision D26). Up to 1.2.0 they were empty, and the client was `127.0.0.1`.
- **A background step (`async: true`) without `input` gets a masked field deeper in the data as the
  mask value** (decision D25), as the stored job shows it. Up to 1.2.0 only top-level masked fields
  were left out. A step that needs the real value lists it in `input`.

## Features

| Feature | Default | Adds |
|---|:---:|---|
| `redis`, `postgres`, `mysql`, `sqlite`, `mssql` | ✅ | The state stores |
| `temporal` | | Async steps on Temporal (`persistence.temporal`); building it needs `protoc` |

`--no-default-features` builds a memory-only engine with no dependencies.

## Files

A route with `files:` takes `multipart/form-data` (D45, as Python's D43).
The activity gets each file's descriptor (`id`, `filename`,
`content_type`, `size`, `sha256`), never its bytes, and reads them with
`file_bytes`, or opens `file_path`:

```rust
use octopus_live_engine::{discard_file, file_bytes, Value, ValueMap};

engine.register_activity("SaveAvatar", |input: &ValueMap| -> Result<ValueMap, String> {
    let avatar = input.get("avatar").cloned().unwrap_or(Value::Null);
    let bytes = file_bytes(&avatar)?; // `UploadGone` (410) once it isn't kept
    // ... copy what you need into your own storage ...
    discard_file(&avatar);
    Ok(ValueMap::new())
});
```

The bytes are kept in a private temporary directory in the process, for the
file's `keep` (an hour by default), until `discard_file`, or until the
engine closes. An upload the route can't take is answered before a job
starts (415, 413 or 400), and the server reads a body as large as the
route's files allow. The [blueprint reference](../docs/blueprint-reference.md#files)
lists every key.

## Require a role

`RoleAuthorizationMiddleware` lets a request through only if the caller has one
of `required_roles`. The roles come from the claims of a verified bearer token
(`roles`, or else `role`), so put `BearerAuthAndClaimsMiddleware` before it:

```yaml
middlewares:
  - name: BearerAuthAndClaimsMiddleware
    config:
      jwt_secret: "<your HS256 secret>"
  - name: RoleAuthorization
    config:
      required_roles: ["auditor"]
```

Roles match exactly. A request with no claims is checked against its
`X-User-Roles` header (or `roles_header`) instead. The caller can set that
header, so rely on it only behind a gateway that sets it. This replaces
`allowed_initiator_roles`, which the engine refuses.

The blueprint format, middlewares and visualizer are documented in the [OCTOPUS Live Engine repository](https://github.com/martinkatamba/octopus_live_engine).

## Licence

MIT; see `LICENSE`.
