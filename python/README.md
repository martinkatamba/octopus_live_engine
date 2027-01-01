# OCTOPUS Live Engine (Python)

Runs OCTOPUS YAML workflow blueprints inside your process, behind FastAPI: no Temporal server, worker or queue. It suits request-reply APIs that answer from memory, such as fraud scoring, tax and pricing, or login flows.

- Steps with conditions, loops, jumps, retries, timeouts and saga compensation.
- Declarative middlewares: API key, HS256 JWT, IP allow-list, rate limit, payload validation, caching and audit.
- An interactive visualizer at `/visualizer`, and live events per job at `/stream/<job_id>`.
- Jobs in memory, or in Redis, Postgres, MySQL, SQL Server or SQLite.

## Install

```sh
pip install octopus-live-wire
```

The package was called `octopus-live-engine` up to 1.2.0; that name now
installs this one. The import is `octopus_live` under either name.

### Upgrading to 16.0.1

16.0.1 runs on `octopus-core` 0.19.1, which fixes the visualizer's picture
of a refused request on the core engine. A refusal is a job whose one step,
`ingress_guards`, failed (D48), but 16.0.0's diagram drew the guards as
passed unless a middleware's `exceptions` entry named something in the
job's error. The guards are now drawn failed when the job's trace has
`ingress_guards` failed. Python's own engine already drew them so. No
answer changes.

### Upgrading to 16.0.0

16.0.0 runs on `octopus-core` 0.19.0. It carries decisions D47 (a raw
answer needs the tooling rule) and D48 (a refusal is a job), and keeps an
entry's headers with stored jobs. It's a major because a request can now
get a different answer:

- **`?raw=1` is for tooling callers (D47).** On a declared route, the raw
  answer (the job's data and traces, without the `output_model` check) now
  goes only to a caller the tooling rule lets in: by default one on this
  machine, or one with the engine API key. Anyone else gets the route's
  normal answer. 15.x gave it to any caller.
- **A refusal is a job (D48).** On the core, a request a blueprint's
  middleware refuses is now a failed job `job-mw-...`, listed with the
  route's workflow's jobs, with its ID in `X-Job-ID` and in the audit
  listed first. Python's own engine always recorded refusals; it now files
  them under the route's workflow (it went by the path's segments, so
  `/api/orders` went to "orders") and gives each refusal a new ID, never
  the client's `X-Job-ID`.
- **Stored jobs keep an entry's `headers`.** The SQL, SQLite, DuckDB and
  Redis stores (Python's own) and the core's SQL and DuckDB stores keep an
  `exceptions` entry's `headers` (`error_headers`), so a job answered from
  the store, or a repeated job ID replayed from it, sends them too. An
  older database gets the column when a store opens it.

See [A raw answer needs the tooling rule](../core/conformance/decisions.md#d47-a-raw-answer-needs-the-tooling-rule)
and [A refusal is a job](../core/conformance/decisions.md#d48-a-refusal-is-a-job).

### Upgrading to 15.0.0

15.0.0 runs on `octopus-core` 0.18.0, and carries 14.1.0 (below), which
didn't reach PyPI. It carries decision D46: middlewares are the app's. It's
a major because a request can now get a different answer:

- **Every declaration of a middleware applies (D46).** Python's own engine
  merged a second declaration's paths into the first one's, which could
  narrow a middleware that had no `includes`, or open one blueprint's paths
  to the other's keys; the core kept only the first declaration. Now, on
  both engines, two declarations set up differently (settings, paths,
  exceptions, the blueprint's `auth`) are two middlewares, each guarding
  its own paths on any workflow's route, and an exact repeat runs once.
- **A body that isn't a JSON object is `400`.** On a route without
  `input_model`, a body that isn't a JSON object (`[1, 2]`, `"text"`, or
  JSON that doesn't parse) answers `400 MalformedJsonException` before any
  job, unless its `Content-Type` names something other than JSON. 14.x ran
  the job with no fields. A route with an `input_model` already refused it.
- **On the core, a post-request entry keeps to its `includes`**, as on
  Python's own engine.

See [Middlewares are the app's](../core/conformance/decisions.md#d46-middlewares-are-the-apps).

### Upgrading to 14.1.0

14.1.0 runs on `octopus-core` 0.17.0. Nothing changes for Python: 0.17.0
reads a route's `files` too (D45, files on every SDK), so Rust and .NET
take uploads as Python does. On the core, Python still reads the
multipart body itself, and its own load refuses a mistake in `files`
before the core sees it. A single file's default `max_count` stays out of
the blueprint Python hands the core, which refuses `max_count` without
`multiple: true` as the YAML reader does.

### Upgrading to 14.0.0

14.0.0 runs on `octopus-core` 0.16.0. It carries decision D44: a retried
upload is the same request. It's a major because a request that was refused
before now gets a different answer:

- **A retried upload gets the first answer (D44).** A client that sends
  the same files and fields again under the same `X-Job-ID` gets the first
  job's answer, and the job doesn't run again. In 13.0.0 it got `422
  JobIdReused`, because each upload's new descriptor `id` counted in the
  request's fingerprint. Now a file counts by its `filename`,
  `content_type`, `size` and `sha256`. Other bytes or other fields under
  the same ID are still `422`.
- **A repeat lets go of its files at once.** A retry that's answered from
  the first job, or refused, deletes the copies it sent instead of keeping
  them for the file's `keep`.
- **`_uploads` is the engine's.** The engine lists the ids of a request's
  files in the data under `_uploads`; a `_uploads` a client sends is
  dropped, as `_injected_*` is.

### Upgrading to 13.0.0

13.0.0 runs on `octopus-core` 0.15.0, as 12.2.0 does. It carries decision
D43: a route can take files. It's a major because a blueprint that loaded
before can now answer differently, or not load:

- **A route with `files:` takes `multipart/form-data` (D43).** Before, the
  key was ignored and the route took JSON. Now a JSON body is refused with
  415 before a job starts. A route without `files` doesn't change.
- **A mistake in `files` fails the load.** An unknown key, a `max_size` or
  `keep` that isn't a size or a time, a name given twice or one the engine
  sets (`job_id`, `_...`), `max_count` without `multiple`, or files on a
  `GET` or `DELETE` route. Before, any of these loaded.

What's new:

- **Uploaded files.** Each file is kept aside, and the job's data gets a
  descriptor for it (`id`, `filename`, `content_type`, `size`, `sha256`),
  never its bytes. A step reads them with `file_bytes(f)` or
  `file_path(f)`, and `discard_file(f)` deletes them early. `UploadedFile`
  types a descriptor in an activity's model. The bytes are kept in the
  process for the file's `keep` (an hour), or until the engine closes;
  after that, reading raises `UploadGone` (410). See
  [Uploaded files](#uploaded-files).
- **`/docs` shows the form,** with a file picker for each file that says
  the types and size it takes.
- **A new dependency, `python-multipart`,** which pip installs with it.

See [A route can take files](../core/conformance/decisions.md#d43-a-route-can-take-files).

### Upgrading to 12.2.0

12.2.0 runs on `octopus-core` 0.15.0, which pip installs with it. It
carries decision D42, the rest of the tutorial's fix for issue 38. Nothing
breaks:

- **Closing waits for the jobs' last writes (D42).** On the core, an app's
  shutdown (and `engine.close()`) first waits, up to 10 seconds, for what
  requests left running in the background: an `async: true` step, a
  `post-request` activity, a 202's job. Before, an app shut down right
  after a request let go of the store, and that work's write opened it
  again for the rest of the process. Shutdown can take longer, by at most
  the wait.
- **A refused request's job ID is unique.** On Python's own engine, two
  refusals in the same millisecond shared a job, and the second wasn't
  recorded. The ID still starts with `job-mw-`.

What's new:

- **`engine.close(wait=10.0)`** takes the wait and returns `False` if work
  was still running (the store closes either way). It blocks: from async
  code, run it in an executor.

See [Closing waits for the jobs' last writes](../core/conformance/decisions.md#d42-closing-waits-for-the-jobs-last-writes).

### Upgrading to 12.1.0

12.1.0 runs on `octopus-core` 0.14.0, which pip installs with it. It
carries decision D41, the tutorial's fix for issue 38. Nothing breaks:

- **An app's shutdown lets go of the job store (D41).** On the core, an
  app from `create_api_app` closes the engine's SQLite store at the end of
  its shutdown, after your own shutdown handlers. Before, the store stayed
  open for the life of the process however the app was deleted (FastAPI
  keeps the endpoints it has inspected), so `sqlite3.connect` on it was
  still refused (D40). The engine still works: the next use opens the
  file again, so an app started twice keeps its jobs.

What's new:

- **`engine.close()`** lets go of the store's files without an app. On
  Python's own engine it does nothing (close a store object you passed in
  yourself).

See [An app's shutdown lets go of the job store](../core/conformance/decisions.md#d41-an-apps-shutdown-lets-go-of-the-job-store).

### Upgrading to 12.0.0

12.0.0 runs on `octopus-core` 0.13.0, which pip installs with it. It
carries decision D40, the tutorial's fix for issue 30. What can break:

- **On the core, `sqlite3.connect` on the job store is refused (D40).**
  While the core has a SQLite store open (`sqlite_path`, or a
  `persistence:` SQLite store), opening that file with Python's `sqlite3`
  in the same process raises `octopus_core.JobStoreInUse`, a
  `RuntimeError`, by any name: a relative path, a link or a `file:` URI.
  Anything built on `sqlite3.connect` (`aiosqlite`, SQLAlchemy, pandas) is
  refused too. It could crash the process with a bus error: the core
  writes the file with its own copy of SQLite, which doesn't see Python's
  locks. Read jobs through the engine, or run the SQL from another process
  ([Reading jobs](#reading-jobs)). Other files, and Python's own engine,
  are unaffected.

What's new:

- **`octopus_core.sqlite_files()`** lists the SQLite files the core has
  open in this process.

See [Python refuses the core's open SQLite files](../core/conformance/decisions.md#d40-python-refuses-the-cores-open-sqlite-files).

### Upgrading to 11.0.0

11.0.0 runs on `octopus-core` 0.12.0, which pip installs with it. It
carries decisions D36 to D39 and the tutorial's fixes for issues 9, 30, 32,
33 and 37. What can break:

- **A step's catch-all `exceptions` entry answers (D36).** An entry with
  `exception: '*'` (or `exception`, `error`) on a step now answers that
  step's errors no named entry matched, before any middleware's entries
  and the global handler; it was never used. The order is: the step's
  named entries, the step's catch-all, the middlewares' named entries,
  their catch-all, the global handler. A catch-all is never matched as a
  name, and doesn't stop retries (D35 counts named entries only).
- **On the core, a timed-out `async def` activity is cancelled (D39)**: it
  gets `CancelledError` at its next `await`, as on Python's own engine. It
  ran to its end after the step had failed. A plain function still runs on.
- **On the core with a persistent store, a paused job resumes after a
  restart (D38).** With `sqlite_path`, `redis_url`, `duckdb_path` or a
  `persistence:` store, a job's wait is kept in the store (a table
  `octopus_waits`), so `POST signal/<job_id>` works after a restart, and a
  timeout that passed while the engine was down fires a few seconds after
  it starts. A store object you pass in code keeps the jobs but not their
  waits.

What's new:

- **A person's wait can declare `fields` (D37)**, checked before the wait is
  taken: `{"aproved": true}` answers `422 SignalDataInvalid` and the job
  keeps waiting for a signal that fits. `signal()` raises `ValueError`.
- **`octopus_core.activity_time_left()`** gives an activity, from inside the
  call, the seconds its step's `timeout_seconds` leaves it (D39).
- **Reading jobs** has its own section below: read the store through the
  engine, never with `sqlite3` in the same process (the tutorial's 30).

See [A step's catch-all](../core/conformance/decisions.md#d36-a-steps-catch-all),
[What a signal must hold](../core/conformance/decisions.md#d37-what-a-signal-must-hold),
[Waits kept with the jobs](../core/conformance/decisions.md#d38-waits-kept-with-the-jobs) and
[A timed-out call is stopped where it can be](../core/conformance/decisions.md#d39-a-timed-out-call-is-stopped-where-it-can-be).

### Upgrading to 10.0.0

10.0.0 runs on `octopus-core` 0.11.0, which pip installs with it. It
carries decisions D33, D34 and D35 and the tutorial's fixes, on both
engines unless a line says otherwise. What can break:

- **Middleware values reach activities only as `_injected_*` (D33).** What
  the bearer middleware's claims mapper returns (by default every claim)
  is in the data as `_injected_<name>` only: `data["sub"]` is now
  `data["_injected_sub"]`. The copies of `user_id`, `customer_tier` and
  `tenant_id` taken from the token are gone too. A bare name in the data
  is always what the client sent. The caller's user is new as
  `_injected_user_id`, beside `_injected_auth`, `_injected_client_id` and
  `_injected_roles`. The verified claims stay under `_auth_claims`.
- **A middleware refusal's activity no longer gets `headers` or
  `query_params` (D33)**, so it can't log the caller's token or key. It
  gets the refusal, the path, method and address, and `auth_claims` when a
  token was verified.
- **More blueprints are refused when they load:** an operator no engine
  knows in a `condition` or `conditions` (it was false), and a `jump_to`
  naming no step of its flow (it was ignored). `create_api_app` refuses a
  route whose `input_model` or `output_model` names no registered model
  (it took any body), and `OctopusLiveEngine(tooling=...)` raises
  `ValueError` for anything but `local`, `api_key`, `open` or `disabled`
  (it behaved as `local`).
- **An error mapped to a 4xx isn't retried (D35).** When an `exceptions`
  entry naming the error's type (the step's, then a middleware's; not a
  catch-all or the global handler) gives it a 4xx `code`, the attempt
  isn't retried. An entry without a `code` doesn't stop retries.
- **Failures answer as documented.** A failed job answers `{error, detail,
  status_code, job_id, status}`, with the `headers` of the `exceptions`
  entry or global handler that mapped it. An error nothing maps answers
  `500`, whatever its message says (a message with "not found" was `404`).
  An answer that doesn't fit `output_model` fails the job (`500`,
  `error_type: OutputModelError`) and never shows the data. A catch-all
  entry and the global handler record the error's own type, not `*`.
- **A `compensate` step's rollback (D34)** answers `error: "Compensated"`
  with its `reason`, and its `status_code` (400–599) when it sets one. A
  compensation that fails marks the job `compensation_failed: true`.
- **A loop step's failed item** is mapped by the step's `exceptions` as
  any step's error, and its `compensation` runs when a later step fails.
  On Python's own engine its items run under the step's `retry_policy` and
  `timeout_seconds`.
- **A store set in code wins over a blueprint's `persistence:`**, as the
  reference says; the blueprint's store was used. On Python's own engine,
  `sqlite_path=` without `store` now keeps jobs in SQLite (it kept them in
  memory).
- **Masking:** a field a step masks is masked in every step's live events,
  and the step's own `mask_value` stays on its trace. A `masking:` block
  without a `mask_value` no longer resets the blueprint's to `********`.
- **On the core, a job's own webhook URL for a job that doesn't exist**
  answers `404 NotFound` and keeps nothing (it answered `202`).

What's new:

- The timeline shows each step's `attempts`.
- The auth check's refusals under `auth: any` (no credential, or two) are
  stored and listed like any middleware's refusal.
- The API docs list the bearer and API key schemes together when both
  middlewares are there.
- A `post-request` hook listed before `ResponseAuditMiddleware` no longer
  replaces it.
- The visualizer's rate-limit label shows the blueprint's limit ("Quota: 5
  req/30s").

See [What a rollback answers](../core/conformance/decisions.md#d34-what-a-rollback-answers),
[What isn't retried](../core/conformance/decisions.md#d35-what-isnt-retried) and
[What middleware gives activities](../core/conformance/decisions.md#d33-what-middleware-gives-activities).

### Upgrading to 9.0.0

9.0.0 runs on `octopus-core` 0.10.1, which pip installs with it, and
decides job IDs and repeats as decision D32 says, on both engines. What can
break:

- **Tracing headers and `?job_id=` no longer name the job.** A job ID comes
  from `X-Job-ID`, else the body's `job_id`. Up to 8.0.0 `X-Request-ID`,
  `X-Correlation-ID` and `?job_id=` did too, so two requests sharing a
  trace got one job: the second got the first one's answer and nothing ran.
  Each now runs as a job of its own. A client that used one of them for its
  retries sends `X-Job-ID`.
- **A repeated job ID can be refused.** The same caller with the same
  request still gets the first answer. The same ID with a different request
  answers `422 JobIdReused`; from another caller, or on another workflow or
  route, `409 JobIdInUse`; while the job runs, `409 JobInProgress`. A
  refusal is `{error, detail, status_code, job_id, status: null}` with the
  ID in `X-Job-ID` and no `X-Execution-Status`; nothing runs and nothing is
  saved. `/initiate` answers it the same way. Query values are part of the
  request, so a repeat that adds or drops one (`?raw=1` included) is `422`.
  What middleware put in the data isn't: the token's claims the bearer
  middleware copies under their bare names are left out, so a retry with a
  refreshed token gets the first answer.
- **A failed or rolled-back job replays its failure.** Up to 8.0.0 the same
  ID ran it again. Send a new ID to try again.
- **Repeats are found in the store after a restart**, and a new run never
  overwrites a stored job. A job stored by 8.0.0 or before doesn't record
  who sent it, so its ID is now `409 JobIdInUse`.
- **From code**, `execute_sync` and `initiate_async` with a `job_id` follow
  the same rules, as one trusted caller: a refusal returns a failed state
  that isn't saved, with `error_type` (`JobIdReused`, `JobIdInUse` or
  `JobInProgress`) and `error_code`.
- **A request your middleware refuses** no longer stores a failed job over
  the one its `X-Job-ID` names.

What's new:

- The job keeps who sent it and a SHA-256 of the request, under
  `_job_origin` in its data. Answers and the visualizer leave it out;
  activities see it, as they see `_auth_claims`.
- On the core, a wait with `input` keeps `_auth_claims` and `_job_origin`,
  so the job's starter can still look it up at `result/<job_id>` once it
  has run on (8.0.0 refused them).
- On the core, the visualizer draws `jump_to` (and the index jumps) as a
  dashed edge to the target, lit when the job took it.

See [Job IDs and repeats](../docs/blueprint-reference.md#job-ids-and-repeats).

### Upgrading to 8.0.0

8.0.0 runs on `octopus-core` 0.9.0, which pip installs with it, and waits
for signals on the core (decision D24). What can break:

- **A blueprint with `await_signal` or `human_step` loads on the core**
  (7.0.0 refused it on both engines). The job pauses at the wait, and the
  request that reached it answers `202` with `{job_id, status, waiting_for,
  expires_at, status_url}` (plus `output`, what the route returned before
  the wait) and a `Location` header, where it was the route's code before.
  The core checks the wait when the blueprint loads: the long form's keys,
  and no `condition`, `conditions`, `then_steps`, `else_steps` or
  `branching_step` on the step.
- **The Python engine still refuses them** (`engine="python"`, or where
  there is no core wheel), now saying they need the core.
- `ExecutionStatus` has `AWAITING_SIGNAL`.

What's new, on the core:

- `GET <prefix>/result/<job_id>` looks a job up: `202` while it waits, then
  its answer. The engine API key, the job's starter or a role of the wait
  may look.
- `POST <prefix>/signal/<job_id>` sends a person's signal (`?signal=` or the
  body's `signal` names it), and resumes the job inside the request. A wait
  with `roles` takes it from a caller holding one; otherwise it needs the
  engine API key (or, without one, the tooling rule).
- `POST <prefix>/webhook/<name>[/<job_id>]` takes a webhook's signal,
  checked by the wait's `verify`.
- `await engine.signal(job_id, name, data, by)` sends a signal from code.

See [Waiting for a signal](../docs/blueprint-reference.md#waiting-for-a-signal).

### Upgrading to 7.0.0

7.0.0 runs on `octopus-core` 0.8.0, which pip installs with it. What can
break, on both engines (decision D31):

- **The roles header no longer counts unless the blueprint names it.**
  `RoleAuthorizationMiddleware` used to read `X-User-Roles` (or its
  `roles_header`) whenever no token was verified, so any client, or a caller
  with an API key, could claim any role by sending it. Now the roles come
  from the auth middleware that accepted the caller, a caller someone
  authenticated has no others, and the header counts only for a request
  nobody authenticated and only when the blueprint sets `roles_header`.
  Behind a gateway that sets the header (and strips the client's), keep it
  with `roles_header: X-User-Roles` in the middleware's `config`. To let an
  API key caller through, give its key roles (below).
- **Blueprints are refused when they load** for:
  - an API key's roles that aren't a list of names, an empty role, or a role
    holding `,`, `:` or `|`;
  - an `api_keys` entry with a field other than `key` and `roles`;
  - `cache_seconds` that isn't a whole number, 0 or more;
  - for an API key middleware without keys of its own, a bad
    `OCTOPUS_API_KEYS` (the message never shows a key).
- **Code that builds the middlewares**:
  `RoleAuthorizationMiddleware(roles_header=...)` defaults to none, so give
  the header to trust it. `configured_api_keys` is gone: `parse_api_keys`
  returns `ApiKeys` (`listed`, `named`, `roles`), and so does
  `parse_api_keys_env`.

What's new:

- **API keys can have roles**: `api_keys: {back-office: {key: "k-2c71d0",
  roles: [admin]}}`, and the role check lets their callers through.
- **Keys from the environment**: an API key middleware without `api_keys` or
  `valid_keys` reads `OCTOPUS_API_KEYS`, `name=key` or
  `name=key:role1|role2` pairs separated by commas.
- **Keys from an activity**: `activity: VerifyApiKey` on the middleware asks
  it about a key no other key matches. It gets the key's SHA-256
  (`key_sha256`), `header`, `route` and `method`, never the key, and answers
  `client_id` and `roles`, or nothing for an unknown key. `cache_seconds`
  remembers callers it found. If it fails or isn't registered, the request
  gets 503 `ApiKeyLookupFailed`; the middleware's `exceptions` can map its
  own error.
- **`roles` is an audit field** to list in `fields`, and activities get the
  roles as `_injected_roles`.
- **A middleware registered in code** records the caller's roles for the
  role check: set `request.state.roles` to a list of names.

See the blueprint reference's
[Roles](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#roles).

### Upgrading to 6.0.0

6.0.0 runs on `octopus-core` 0.7.0, which pip installs with it. What can
break, on both engines:

- **The response audit no longer sends `customer_tier`** (decision D30). An
  audit activity that reads it gets nothing: list `claim:customer_tier` in
  the audit's `fields` to get it back. Without `fields` the activity gets
  `job_id`, `route`, `method`, `status_code`, `duration_ms`, `auth`,
  `client_id` and `user_id`.
- **Blueprints are refused when they load** for:
  - a top-level `auth` other than `all` or `any`;
  - an API key map with an empty name or key, a key that isn't a string, or
    one key under two names;
  - an audit field that is unknown, arrives under the same name as another,
    or names a credential header (`Authorization`, `Cookie`,
    `Proxy-Authorization`, `X-API-Key`, or the auth middlewares' own
    headers).
- **The Python engine's audit** (`engine="python"`, or where `octopus-core`
  has no wheel) sends the job's real `job_id`; up to 5.0.0 it sent a request
  ID. A missing `user_id` is null, not `"anonymous"`;
  `customer_tier` isn't sent (it was `"STANDARD"` when missing); and there's
  no `timestamp`, nor `client_ip` unless `fields` lists it.

What's new:

- **The auth middlewares record who called**: `auth` (`jwt` or `api_key`),
  `client_id` (an API key's name, or a token's `client_id` or `azp` claim)
  and `user_id` (a token's `user_id` or `sub` claim). The audit gets them,
  and activities get `_injected_auth` and `_injected_client_id`.
- **API keys can be named**: `api_keys: {checkout-web: "k-7f3a9c"}`. A key
  given in a list is recorded as `key:` and 8 hex digits of its SHA-256.
- **`fields` on the response audit** lists what its activity gets: names,
  `claim:<name>`, `header:<name>` and `query:<name>`.
- **`auth: any`** at the top of a blueprint: one valid credential among the
  auth middlewares covering a path is enough, and the engine refuses a
  request with no caller (401) or two credentials (400) on the paths they
  cover. `allow_anonymous: true` on an auth middleware lets a request
  without its credential through.
- **A middleware registered in code can count as auth**:
  `register_middleware("SessionAuth", SessionAuth, auth=True, credential="a
  session cookie")`. It sets `request.state.auth` (and `client_id` or
  `user_id`) for the caller it accepts, and lets a request without its
  credential on.

See the blueprint reference's [Who called, and
how](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#who-called-and-how).

### Upgrading to 5.0.0

5.0.0 runs on `octopus-core` 0.6.0, which pip installs with it. (4.2.1 was
never published; its fixes are below.) What can break, on both engines:

- **`POST /initiate` answers `202 Accepted`**, with the same body. Up to
  4.2.0 it answered `200`. A client that checks for `200` must accept
  `202`.
- **Three kinds of blueprint are refused when they load** (decision D29),
  naming the step:
  - a `settle` or `terminate` step with `condition`, `conditions`,
    `branching_step`, `then_steps` or `else_steps`. The step settled before
    checking them, so they never took effect. To settle only sometimes, put
    the settle step in a branch: `then_steps: [{id: stop, settle: true}]`;
  - `status_code` on a step that doesn't settle;
  - a settle step's `status_code` outside 200–299.

What's new:

- **A settle step can set the answer's code** (D29). `status_code` on a
  `settle` step is what a declared route answers when the job settles there,
  `?raw=1` included; without it, the route's own code, as before. A `204`
  answers with no body. The settle step's trace output gains `status_code`.
- **The stored job records the code its request was answered with**, in
  `ExecutionState.status_code` and in the SQLite, relational, DuckDB and
  Redis stores (a column added to an existing database, as `error_code`
  was): a declared route's code or its settle step's, a failure's code, or
  `202` for `/initiate`. A repeated `job_id` answers with the first
  request's code. The job lists report it, and `settled_by`, the step that
  settled the job. Up to 4.2.0 they listed every `COMPLETED` job as `200`,
  and a job still running as `200` too.
- **Background compensations are recorded in the stored job** on the core
  engine (decision D4). With `compensation_mode: async`, each
  compensation's `<step>.compensation` trace in the stored job goes from
  `DISPATCHED` to `COMPENSATED` with its output, or `FAILED` with the
  error, when it finishes, and its output is merged into the stored job's
  data, masked.
- **The core's middleware names work.** A blueprint's middleware is found by
  any of the names the core accepts: case-insensitive, with `_` and `-`
  ignored, and the aliases in the blueprint reference's "Built-in
  middlewares" (`AuditLogMiddleware`, `ApiKey`, `rate_limit`, `JwtAuth`, ...).
  Up to 4.2.0 only the exact names in the SDK's registry worked, and any
  other name was dropped without a word, so a middleware you declared (an
  API key check, say) might not have been running. A name registered in
  code with `register_middleware` still wins.
- **An unknown name logs a warning** naming the middleware and the
  workflow, and is still ignored.
- **`activity` and `async` beside the name reach the middleware.** Up to
  4.2.0 they were dropped, so `ResponseAuditMiddleware` always ran
  `RecordResponseAuditLog`; only `config: {activity: ...}` worked. Its
  defaults are unchanged: `RecordResponseAuditLog`, in the background.
- **A `post-request` entry with an `activity`** and no built-in name runs
  that function after each response, as on the core. It was ignored.

If a blueprint declares a middleware under one of the newly found names,
it runs from 5.0.0: check that its settings are what you want.

### Upgrading to 4.2.0

4.2.0 runs on `octopus-core` 0.5.0, which pip installs with it. No API
change.

- **A step's `exceptions` map only that step's errors.** Up to 4.1.0 the
  Python engine (`engine="python"`, or where `octopus-core` has no wheel)
  also used the entries of other steps, other routes' included: an error on
  a route that maps nothing could answer with another route's code and
  message. The core engine already looked only at the failing step.
- **Each compensation leaves a trace** on the core engine (the default where
  `octopus-core` has a wheel): `<step>.compensation`, in the order they ran,
  with the status `COMPENSATED`, `FAILED`, `SKIPPED` or `DISPATCHED`. A
  rolled-back job's traces include them, so code that counts a job's traces
  sees more. The Python engine doesn't trace compensations.
- **The visualizer**, on the core engine:
  - The step inspector says whether a step's compensation ran in the job,
    and the banner counts the compensations that ran, or says "NO
    COMPENSATION RAN".
  - A `settle` step ends at an end node of its own, labelled with the
    route's code, instead of leading on to the next step.
  - The jobs list shows a job's state and its HTTP code in separate columns,
    with a filter for each.

### Upgrading to 4.0.0

4.0.0 runs on `octopus-core` 0.4.0, which pip installs with it.

- **A background step (`async: true`) gets only its `input` fields** (plus
  `job_id`), as blueprint-reference says and the other SDKs do. Up to 3.0.0
  the SDK dropped `input` when the blueprint loaded, so the step got all the
  job's data. On the Python engine (`engine="python"`), a step without
  `input` also got the masked fields; now it gets all the data except them,
  and a masked field deeper in the data (`profile.password`) arrives masked,
  on both engines (decision D25). An activity that needs a field it no
  longer gets: list it in the step's `input`. A field listed there is sent
  as it is, masked or not.
- **A job started over HTTP without a `job_id`** gets `job_` and a random
  UUID (decision D16), as the engine and the other SDKs make them. Up to
  3.0.0 it was `job_<milliseconds>_<8 hex digits>`. Job IDs are opaque:
  don't parse them. A `job_id` you send is still used.
- **`initiate_async` on the Python engine** (`engine="python"`) without a
  `job_id` runs the job under the ID it returns. Up to 3.0.0 the run made an
  ID of its own, so the returned job stayed `RUNNING`. The job it returns,
  and stores before the run starts, is now masked like every other.
- **A job started by `POST /initiate` records its route, method and
  client**, as a declared route's job does (decision D26). Up to 3.0.0 they
  were empty. `initiate_async` takes `route=` and `method=` for the same.
- **What auth middleware sets wins over the request** (security fix), on
  `/execute`, `/initiate` and declared routes, on both engines, as in the
  other SDKs. Up to 3.0.0 a value in the body or query, such as `user_id`,
  replaced the one the middleware took from the token, so a signed-in user
  could act as someone else. Now:
  - an injected value always wins, and the token's `user_id`, `tenant_id`
    and `customer_tier` claims win over the request unless the claims
    mapper set them;
  - `_injected_*` and `_auth_claims` sent by a client are dropped, so an
    activity can trust them;
  - `client_ip` and `client_host` are the caller's address. A client can no
    longer set them in the body, and `X-Forwarded-For` / `X-Real-IP` count
    only from `trusted_proxies`, as this README already said. Behind a
    proxy, list it there, or every job shows the proxy's address.
- **Answers leave out what middleware injected** (decision D27): the
  `/execute` answer, `?raw=1`, and a declared route that answers with the
  job data no longer include `_injected_*` or `_auth_claims` (the token's
  claims). Activities still get them.
- **The API key comes from the `X-API-Key` header** (decision D28). Up to
  3.0.0, `?api_key=` was accepted too, on every route and the tooling; a key
  in a URL ends up in proxy and server logs. To keep accepting it, pass
  `OctopusLiveEngine(allow_api_key_in_query=True)`, as Go's and Rust's
  `AllowAPIKeyInQuery`.

### Upgrading to 3.0.0

- **`await_signal` and `human_step` are refused** when the blueprint loads,
  wherever the step is. Up to 2.0.0 the SDK dropped the key: the job didn't
  wait, and the steps after the wait ran without the signal, so an approval
  step was skipped and the job reported `COMPLETED`. Waiting for a signal
  (decision D24) isn't in the Python SDK yet. Until it is, end the workflow
  where it would wait, and start a second workflow with the rest when the
  signal arrives. `load_blueprint_file` and `register_blueprint` raise
  `ValueError`; `load_blueprints_from_directory` skips the blueprint and
  prints why.

### Upgrading to 2.0.0

- **`allowed_initiator_roles` is refused** when the blueprint loads, as in
  the other SDKs (`allowed_roles` too). Up to 1.4.0 it was checked only on
  `/execute`, against the roles the caller sent in `X-User-Roles`, so any
  caller could claim a role, or send no header and pass. To require a role,
  verify the caller's token with `BearerAuthAndClaimsMiddleware` (its
  `jwt_secret`, or the `OCTOPUS_JWT_SECRET` environment variable), and add
  `RoleAuthorizationMiddleware` with `required_roles`; the roles then come
  from the token's `roles` claim:

  ```yaml
  middlewares:
    - name: BearerAuthAndClaimsMiddleware
    - name: RoleAuthorizationMiddleware
      required_roles: [admin]
  ```

  `load_blueprint_file` and `register_blueprint` raise `ValueError`;
  `load_blueprints_from_directory` skips the blueprint and prints why, as for
  a `rule:` that doesn't parse.

This also installs `octopus-core`, the engine's native core, which the SDK runs on. It has wheels for macOS (x86_64, arm64), Linux (x86_64, aarch64; glibc 2.28+ or musl) and Windows (x64); on other platforms the SDK runs its own Python engine. `engine="python"` or `OCTOPUS_LIVE_ENGINE=python` picks the Python engine anywhere. Python 3.11 or later.

## Hello world

A route whose steps are declared in YAML, and run as Python functions in your
process. The full example, with its tests, is in
[examples/python/hello_world](https://github.com/martinkatamba/octopus_live_engine/tree/main/examples/python/hello_world).

`hello_world.yaml`:

```yaml
workflow_name: hello_world
version: "1.0.0"
api:
  - route: /api/v1/hello
    method: POST
    steps:
      - id: step_check_name
        activity: CheckName
        exceptions:                      # this error becomes a 400
          - exception: name is required
            code: 400
            message: 'Tell us your name: send {"name": "..."}'
      - id: step_pick_greeting           # a branch
        condition:
          field: vip
          operator: equals
          value: true
          then_steps:
            - id: step_vip_greeting
              activity: VipGreeting
          else_steps:
            - id: step_greeting
              activity: Greeting
      - id: step_reply
        activity: Reply
        is_output: true                  # its output is the response
```

`server.py`:

```python
from octopus_live import OctopusLiveEngine

engine = OctopusLiveEngine()

# An activity takes the job's data so far and returns a dict, which is merged
# into it for the steps after it.
@engine.activity("CheckName")
def check_name(payload):
    name = str(payload.get("name") or "").strip()
    if not name:
        raise ValueError("name is required")
    return {"name": name.title()}

@engine.activity("Greeting")
def greeting(payload):
    return {"greeting": f"Hello, {payload['name']}!"}

@engine.activity("VipGreeting")
def vip_greeting(payload):
    return {"greeting": f"Welcome back, {payload['name']}! Your usual table is ready."}

@engine.activity("Reply")
def reply(payload):
    return {"message": payload["greeting"]}

engine.load_blueprint_file("hello_world.yaml")
app = engine.get_fastapi_app(title="Hello world")

if __name__ == "__main__":
    import uvicorn
    uvicorn.run(app, port=8001)
```

```sh
python server.py
curl -X POST localhost:8001/api/v1/hello -H 'Content-Type: application/json' -d '{"name": "ada", "vip": true}'
# {"message": "Welcome back, Ada! Your usual table is ready."}
```

### The visualizer

Open <http://localhost:8001/visualizer?domain=hello_world>. It draws each route
and, for any job (its ID is in the `X-Job-ID` response header), the path it
took: here a VIP request took the `then` branch.

![A job's path through the hello_world route](https://raw.githubusercontent.com/martinkatamba/octopus_live_engine/main/examples/python/hello_world/screenshots/02_vip_job.png)

Click a step to inspect its input, output and errors. Here a request with no
name failed in `step_check_name`:

![A failed job with the step inspector open](https://raw.githubusercontent.com/martinkatamba/octopus_live_engine/main/examples/python/hello_world/screenshots/03_failed_job.png)

*Jobs* lists recent jobs, with their status and duration, and `/docs` has the
API docs.

*PNG*, *SVG* and *PDF* in the graph's toolbar export the picture as it is on
the canvas: in the orientation you switched to, with the steps where you
dragged them, and the whole graph whatever the zoom. A header names the
workflow and, for a job, its ID, state, HTTP code and when it ran. *PDF* opens
the print dialog (pick *Save as PDF*) and, for a job, lists each step's timing
under the picture, then (with the core engine) the compensations that ran. No
inputs, outputs or claims go into any of them.

### Without HTTP

`execute_sync` runs a workflow's top-level `steps` in the request, and
`start_server` serves every workflow, each under `/api/v1.0.0/<workflow>`:
`POST /execute` runs it in the request, and `POST /initiate` answers `202` with a job ID
and runs it in the background.

```python
result = await engine.execute_sync("order_tax_pipeline", {"amount": 200.0})
print(result.data)

engine.start_server(port=8001)
```

### Reading jobs

Read jobs through the engine, from tests and from your own code:

```python
state = await engine.get_execution_state(job_id)    # None if there's no such job
print(state.status, state.error_code)
for trace in state.traces:                          # the steps that ran, in order
    print(trace.step_id, trace.status)

recent = await engine.list_execution_states("order_tax_pipeline", limit=20)  # newest first
jobs = await engine.list_jobs("order_tax_pipeline")  # the job lists' items, on the core
```

Don't open the engine's SQLite file with Python's `sqlite3` in the same
process. The core writes it with its own copy of SQLite; two copies in one
process don't see each other's file locks, which can corrupt the file, and
a test that did it crashed with a bus error. A report or a check that needs
SQL runs in another process (the `sqlite3` command line, a subprocess):

```python
import subprocess, sys

COUNT = "import sqlite3, sys; print(sqlite3.connect(sys.argv[1]).execute(sys.argv[2]).fetchone()[0])"
out = subprocess.run([sys.executable, "-c", COUNT, "jobs.db", "SELECT COUNT(*) FROM execution_states"],
                     capture_output=True, text=True, check=True)
```

On the core, `sqlite3.connect` on the store it has open is refused with
`octopus_core.JobStoreInUse` (D40), by any name: a relative path, a link
or a `file:` URI. Other files, and Python's own engine, are unaffected.

Once the app has shut down (the end of a `with TestClient(app)` block, or
the server stopping), the core lets go of the file (D41), and `sqlite3` can
open it in the same process. Without an app, call `engine.close()` when
you're done. Either way the engine opens the file again if it's used.
Closing waits, up to 10 seconds, for what a request left running in the
background (an `async: true` step, a `post-request` activity, a 202's job),
so the job's last writes don't open the file again (D42).
`engine.close(wait=...)` returns `False` if that work was still running.
It blocks: from async code, run it in an executor.

## Typed activities

From 4.1.0 an activity can take and return Pydantic models instead of dicts.
Each step's output is merged into the job as before, so one typed step feeds
the next:

```python
from decimal import Decimal
from pydantic import BaseModel

class NormalizedLine(BaseModel):       # what an earlier step returned
    sku: str
    line_total: Decimal

@engine.model()                        # input_model: OrderTotalsInput, in a route
class OrderTotalsInput(BaseModel):
    normalized_items: list[NormalizedLine]
    tax_rate: Decimal = Decimal("0.18")
    currency: str = "USD"

class OrderTotals(BaseModel):
    subtotal: Decimal
    tax_amount: Decimal
    total_amount: Decimal
    currency: str

@engine.activity("CalculateOrderTotal")
async def calculate_order_total(data: OrderTotalsInput) -> OrderTotals:
    subtotal = sum(line.line_total for line in data.normalized_items)
    tax = (subtotal * data.tax_rate).quantize(Decimal("0.01"))
    return OrderTotals(subtotal=subtotal, tax_amount=tax,
                       total_amount=subtotal + tax, currency=data.currency)
```

- **In:** when the first parameter is a model, the activity gets the job's
  data as that model: only the fields the model declares (by name or alias),
  so the engine's own keys (`job_id`, `client_ip`, ...) don't trip a strict
  model; with `extra="allow"` it gets all of it. A loop step's item is a field
  like any other (`line: NormalizedLine`, and `index: int =
  Field(alias="_index")`).
- **Out:** a returned model is merged as JSON values: a `Decimal` or a
  `datetime` is kept as a string in the job, and the next typed step reads it
  back as its type. Conditions compare `"177.00"` as a number.
- **When the data doesn't fit,** the activity doesn't run: the step fails with
  `ActivityInputError`, a 422 that isn't retried, naming each field and why
  but never its value. A step's `exceptions` entry can map it
  (`exception: ActivityInputError`).
- Activities typed as dicts, or not typed, work as before.
  `@engine.activity` and `@engine.model` can also be used without
  parentheses, taking the function's or the class's name.

## Uploaded files

From 13.0.0 a route can take files (decision D43). List them under
`files`, and the route takes `multipart/form-data`:

```yaml
api:
  - route: /api/v1/avatars
    method: POST
    files:
      - name: avatar
        max_size: 5MB
        types: [image/png, image/jpeg]
    steps:
      - id: step_save
        activity: SaveAvatar
        is_output: true
```

```python
from octopus_live import UploadedFile, file_bytes
from pydantic import BaseModel

class AvatarIn(BaseModel):
    user: str               # a text field of the form
    avatar: UploadedFile    # the file's descriptor

@engine.activity("SaveAvatar")
def save_avatar(data: AvatarIn) -> dict:
    raw = file_bytes(data.avatar)          # or file_path(...) for a path
    my_storage.put(f"avatars/{data.user}.png", raw)
    return {"saved": data.avatar.filename, "bytes": data.avatar.size}
```

```sh
curl -F user=ada -F avatar=@cat.png http://localhost:8000/api/v1/avatars
```

- **The data holds a descriptor, never the bytes:** `id`, `filename`,
  `content_type`, `size` and `sha256`. That's what the job store, the
  traces and the visualizer show. An untyped activity gets it as a dict;
  `file_bytes` and `file_path` take either.
- **The bytes are kept in this process for an hour** (the file's `keep`),
  or until `discard_file(...)` or `engine.close()` (an app's shutdown).
  After that, or in another process, `file_bytes` raises `UploadGone`, a
  410 that isn't retried. Copy what you keep into your own storage in the
  step that gets the file.
- **Refused before a job starts:** a body that isn't multipart, or a type
  not in `types` (415); a file over `max_size` (413); a required file
  missing, or a file the route doesn't name (400). The type is what the
  client says; check the bytes yourself if it matters.
- **Text fields** join the data as a JSON body's fields would, and an
  `input_model` checks them.
- **A retry is safe** (D44): the same files and fields sent again under
  the same `X-Job-ID` get the first answer, and the job doesn't run again.
  A file counts by its name, type, size and hash, not the descriptor's
  `id`. Before D44 such a retry got `422 JobIdReused`.

The [blueprint reference](../docs/blueprint-reference.md#files) lists every
key. Every SDK takes files from its D45 release.

## Who can see the visualizer

The visualizer, the job history, each job's status, timeline, live stream and diagram, and the API docs (`/docs`, `/openapi.json`, `/redoc`) show your requests' data. By default they answer only requests from the same machine; others get 403. With an API key (`create_api_app(api_key=...)`), they require the key in the `X-API-Key` header instead, from anywhere. The key then guards `/execute`, `/initiate` and your declared routes too: a request without it gets 401. `/health` stays open. To guard only the tooling, leave `api_key` out and pass `tooling_authorizer=` (below). Up to 9.0.0 this paragraph said the declared routes weren't affected; they always were.

```python
engine = OctopusLiveEngine(
    tooling="api_key",                 # "local" (default), "api_key", "open" or "disabled" (404); anything else raises ValueError
    tooling_authorizer=None,           # or a function(request) -> bool (may be async); it decides instead
    trusted_proxies=["10.0.0.0/8"],    # proxies whose X-Forwarded-For names the client
)
```

Behind a reverse proxy, list it in `trusted_proxies`. Otherwise every request comes from the proxy's address: with the proxy on the same machine, everyone counts as local. `X-Forwarded-For` and `X-Real-IP` count only from a trusted proxy.

The blueprint format, middlewares and visualizer are documented in the [OCTOPUS Live Engine repository](https://github.com/martinkatamba/octopus_live_engine).

## Licence

MIT; see `LICENSE`.
