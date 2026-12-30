# OCTOPUS Live Engine (Java)

Runs OCTOPUS YAML workflow blueprints inside your process, behind the JDK's own HTTP server: no Temporal server, worker or queue. It suits request-reply APIs that answer from memory, such as fraud scoring, tax and pricing, or login flows.

- Steps with conditions, loops, jumps, retries, timeouts and saga compensation.
- Declarative middlewares: API key, HS256 JWT, IP allow-list, rate limit, payload validation, caching and audit.
- An interactive visualizer at `/visualizer`, and the job history.
- Jobs in memory, or in Redis, Postgres, MySQL or SQL Server.

## Install

Java 17 or later. Add the dependency:

```xml
<dependency>
    <groupId>io.github.martinkatamba</groupId>
    <artifactId>octopus-live-wire</artifactId>
    <version>12.0.0</version>
</dependency>
```

Or with Gradle: `implementation("io.github.martinkatamba:octopus-live-wire:12.0.0")`.

9.0.0 and 10.0.0 were never published to Maven Central: 11.0.0 carries
their changes. From 8.0.0, read [Upgrading to 11.0.0](#upgrading-to-1100),
[10.0.0](#upgrading-to-1000) and [9.0.0](#upgrading-to-900). 6.0.0 and
7.0.0 weren't published either: 8.0.0 carries their changes. From 5.0.0,
read [Upgrading to 8.0.0](#upgrading-to-800), [7.0.0](#upgrading-to-700)
and [6.0.0](#upgrading-to-600).

That's all a blueprint that keeps jobs in memory needs. A database, Redis or
Temporal needs its library as well; see [Keep jobs in a database](#keep-jobs-in-a-database).

1.0.0 was first published as `octopus-live-engine`; that name points Maven to
`octopus-live-wire` 1.0.0. Use `octopus-live-wire` for 2.0.0 and later. The package is
`io.octopus.live` under either name.

### Upgrading to 12.0.0

12.0.0 carries decision D47: a raw answer needs the tooling rule. It's a
major because a request can now get a different answer:

- **`?raw=1` is for tooling callers (D47).** On a declared route, the raw
  answer (the job's data and traces) now goes only to a caller the tooling
  rule lets in: by default one on this machine, or one with the engine API
  key; `ToolingAccess.OPEN`, `DISABLED` and the `ToolingAuthorizer` apply.
  Anyone else gets the route's normal answer. `/execute?raw=1` is
  unchanged.

Not yet in Java: D48 (a refusal is a job) and keeping an entry's `headers`
in the SQL store; both are on the to-be-done list.

See [A raw answer needs the tooling rule](../core/conformance/decisions.md#d47-a-raw-answer-needs-the-tooling-rule).

### Upgrading to 11.0.0

11.0.0 carries decision D45: files on every SDK. It's a major because a
blueprint that loaded before can now answer differently, or not load:

- **A route with `files:` takes `multipart/form-data` (D45).** Java
  ignored `files` and took JSON; now such a route refuses a JSON body
  (`415`), and an upload it can't take is answered before a job starts
  (`415`, `413` or `400`, with no `X-Job-ID`). See [Files](#files).
- **A mistake in `files` fails the load**, naming the route and the file,
  with the messages Python gives: an unknown key, a size or `keep` that
  doesn't read, `max_count` without `multiple: true`, a name given twice
  or one the engine sets (`job_id`, `client_ip`, `client_host`, `_…`), or
  `files` on a route that isn't POST, PUT or PATCH.
- **`_uploads` is the engine's.** The engine lists the ids of a request's
  files in the data under `_uploads`; a `_uploads` a client sends is
  dropped, as `_injected_*` is.

What's new:

- `io.octopus.live.uploads.UploadedFiles.fileBytes`, `filePath` and
  `discardFile` read and drop a file from its descriptor; reading one
  that isn't kept any more throws `UploadGone` (410), which isn't retried.
- A retried upload under the same `X-Job-ID` gets the first answer (D44),
  as on Python.
- `/openapi.json` shows such a route's form: each file as `format:
  binary`, with its types and size.

What's fixed:

- **A declared route with a path parameter whose name holds `_`**, such
  as `/orders/{order_id}`, answered `404` to every request: each
  parameter became a named regex group, which can't hold `_`. Routes
  match by position now.

See [Files on every SDK](../core/conformance/decisions.md#d45-files-on-every-sdk).

### Upgrading to 10.0.0

10.0.0 carries decision D36 and the tutorial's fix for
issue 37. What can break:

- **A step's catch-all `exceptions` entry answers (D36).** An entry with
  `exception: '*'` (or `exception`, `error`, `throwable`) on a step now
  answers that step's errors no named entry matched, before any
  middleware's entries and the global handler. Java matched `exception` as
  the base type `Exception`, in the named pass, so a middleware's named
  entry could lose to it; now named entries always come first. A
  catch-all doesn't stop retries.

D37 and D38 are about signal waits, which Java refuses. A timed-out
activity's thread is interrupted, as before (D39).

See [A step's catch-all](../core/conformance/decisions.md#d36-a-steps-catch-all).

### Upgrading to 9.0.0

9.0.0 carries decisions D33, D34 and D35 and the tutorial's fixes. What
can break:

- **Middleware values reach activities only as `_injected_*` (D33).** What
  the bearer middleware's claims mapper returns (by default every claim)
  is in the data as `_injected_<name>` only: `data.get("sub")` is now
  `data.get("_injected_sub")`. A bare name in the data is always what the
  client sent. The caller's user is new as `_injected_user_id`, beside
  `_injected_auth`, `_injected_client_id` and `_injected_roles`. The
  verified claims stay under `_auth_claims`.
- **A middleware refusal's activity no longer gets `headers`,
  `query_params` or the request body (D33)**, so it can't log the
  caller's token or key. It gets the refusal, the path, method and
  address, and `auth_claims` when a token was verified.
- **More blueprints are refused when they load:** an operator no engine
  knows in a `condition` or `conditions` (it was false), and a `jump_to`
  naming no step of its flow (it was ignored).
- **An error mapped to a 4xx isn't retried (D35).** When an `exceptions`
  entry naming the error's type (the step's, then a middleware's; not a
  catch-all or the global handler) gives it a 4xx `code`, the attempt
  isn't retried. An entry without a `code` doesn't stop retries.
- **A failure's answer carries the `headers`** of the `exceptions` entry
  or global handler that mapped it, and a catch-all entry and the global
  handler record the error's own type, not `*`.
- **A `compensate` step's rollback (D34)** answers its `status_code`
  (400–599) when it sets one. A compensation that fails marks the job
  `compensation_failed: true`, and each compensation is recorded as a
  `<step>.compensation` trace. A stored `ROLLED_BACK` job is no longer
  read back as `FAILED`.
- **A loop step's failed item** fails the step with the item's own error,
  which the step's `exceptions` map as any step's, and its `compensation`
  runs when a later step fails.
- **Masking:** a field a step masks is masked in every step's live
  events, and the step's own `mask_value` stays on its trace. A `masking:`
  block without a `mask_value` no longer resets the blueprint's to
  `********`.

What's new: the visualizer's rate-limit label shows the blueprint's limit
("Quota: 5 req/30s").

### Upgrading to 8.0.0

From 5.0.0, read [Upgrading to 7.0.0](#upgrading-to-700) and
[6.0.0](#upgrading-to-600) as well: neither is on Maven Central. 8.0.0
decides job IDs and repeats as decision D32 says (see the blueprint
reference's [Job IDs and repeats](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#job-ids-and-repeats)).
What can break:

- **Tracing headers and `?job_id=` no longer name the job.** A job ID comes
  from `X-Job-ID`, else the body's `job_id`. Up to 7.0.0 `X-Request-ID`,
  `X-Correlation-ID` and the `CorrelationIdMiddleware`'s ID did too, so two
  requests sharing a trace got one job: the second got the first one's
  answer and nothing ran. Each now runs as a job of its own. A client that
  used one of them for its retries sends `X-Job-ID`.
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
- **A repeat is scoped to its workflow and route.** The replay cache was
  keyed by the job ID alone, so a reused ID could replay another workflow's
  answer.
- **A failed or rolled-back job replays its failure.** Up to 7.0.0 the same
  ID ran it again. Send a new ID to try again.
- **Repeats are found in the store after a restart**, and a new run never
  overwrites a stored job: the routes and `/execute` save nothing after a
  replay or a refusal. A job stored by 7.0.0 or before doesn't record who
  sent it, so its ID is now `409 JobIdInUse`.
- **From code**, `executeSync` and `initiateAsync` with a `job_id` follow
  the same rules, as one trusted caller: a refusal throws
  `JobIdRefusalException` (`getType()`, `getCode()`), a failed job's repeat
  throws `ReplayedFailureException` with the stored job (`getState()`), and
  a replay comes back with `isReplayed()` true.
- **A request your middleware refuses** no longer stores a failed job over
  the one its `X-Job-ID` names.

What's new:

- The job keeps who sent it and a SHA-256 of the request, under
  `_job_origin` in its data. Answers and the visualizer leave it out;
  activities see it, as they see `_auth_claims`.
- `LiveEngine.executeFrom` runs a job for a request that isn't a declared
  route, recording its route, method and client.

### Upgrading to 7.0.0

From 5.0.0, read [Upgrading to 6.0.0](#upgrading-to-600) as well: 6.0.0
isn't on Maven Central. What can break (decision D31):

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
- **A middleware's `exceptions` entry now answers its refusals.** Its
  `code`, `message` and `headers` are what the client gets, as in the other
  SDKs; up to 6.0.0 only its activity ran, and the client got the
  middleware's own error. An entry without a `code` keeps the error's own
  (401 for a wrong API key, say), where Java used to read a missing code as
  400; a step's failure without one still answers 400.
- **Code that builds the middlewares**: `RoleAuthorizationMiddleware` trusts
  a roles header only once `setRolesHeader` names one. `Caller.ApiKeys` has
  a third component, `roles` (the two-argument constructor stays).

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
  role check: `ctx.setRoles(List.of(...))`.

See the blueprint reference's
[Roles](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#roles).

### Upgrading to 6.0.0

What can break:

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
- **The audit no longer sends `auth_claims`, `response_data`,
  `workflow_name` or `status`.** Every claim and the whole response body
  were more than an audit should carry: list the claims you need as
  `claim:<name>` in `fields`.
- **`RedisCacheMiddleware` reads the query string.** Up to 5.0.0 a request's
  query parameters never reached the middlewares, so the `query` key
  strategy (in the default `key_strategy`) added nothing and `?no_cache` did
  nothing. Cached answers now differ by query string.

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
- **A middleware added in code can count as auth**:
  `engine.addAuthMiddleware(new SessionAuth(), "a session cookie")`. It
  calls `ctx.setAuth(...)` (and `setClientId` or `setUserId`) for the caller
  it accepts, and lets a request without its credential on.

See the blueprint reference's [Who called, and
how](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#who-called-and-how).

Also: API keys are compared in constant time. New:
`LiveRequestContext.getAuth()`, `getClientId()` and `getUserId()`,
`ApiKeyAuthMiddleware.setNamedKeys`, `WorkflowBlueprint.getAuth()`,
`AuthCheckMiddleware` and `Caller`.

### Upgrading to 5.0.0

(4.0.1 was never published; its fixes are below.) What can break:

- **`POST /initiate` answers `202 Accepted`**, with the same body. Up to
  4.0.0 it answered `200`. A client that checks for `200` must accept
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
  `ExecutionState.getStatusCode()` and in the SQL store's new `status_code`
  column, added to an existing database: a declared route's code or its
  settle step's, a failure's code, or `202` for `/initiate`. A job run with
  `executeSync` has none. A repeated `job_id` answers with the first
  request's code. The job lists report it, and `settled_by`, the step that
  settled the job.

A security fix (decision D27), on `/execute`, `/initiate` and declared
routes, as in the other SDKs. Up to 4.0.0:

- `_injected_*` and `_auth_claims` sent in the request reached the
  activities, so an activity that trusted them could be fooled. Now they're
  dropped; each value auth middleware injects is also set as
  `_injected_<key>`, and the verified token's claims as `_auth_claims`.
- `client_ip` and `client_host` could be set in the body. Now they're the
  caller's address, as the server derives it (`EngineOptions` trusted
  proxies).
- Answers leave out `_injected_*` and `_auth_claims`: the `/execute` body,
  `?raw=1` (its data and its steps' inputs and outputs), and a declared
  route that answers with the job data.

It also fixes how a blueprint's `middlewares` are found and set up. Up to
4.0.0:

- A name was matched by its parts, so `rate_limit`, `api_key`,
  `ip_filter`, `RequestId` or `Validation` found nothing, and the check you
  declared didn't run; and any name containing "cache", "audit", "jwt",
  "apikey" or "correlation" became that built-in. Now names are read as the
  core reads them: case-insensitive, with `_` and `-` ignored, and the
  aliases in the blueprint reference's "Built-in middlewares". A name that
  isn't one logs a warning and checks nothing.
- Settings under `config:` such as `limit`, `window_seconds`, `allowed_ips`,
  `ttl_seconds` or `token_header` were ignored: only the same keys beside
  `name` were read. Both work now, with `config:` winning, as in the other
  SDKs, and the core's aliases (`default_limit`, `window`, `whitelist`,
  `blacklist`, `ttl`, `dsn`). `CorrelationIdMiddleware` reads
  `header_name`.
- `ResponseAuditMiddleware` (or `AuditLogMiddleware`) without
  `type: post-request` never ran. It runs after each response now, and a
  `post-request` entry becomes an audit only when it has an `activity`.

If a blueprint declares a middleware under one of the newly found names, it
runs from 5.0.0: check that its settings are what you want.


### Upgrading to 4.0.0

- **Masked fields are masked in the job too** (decision D5). Up to 3.0.0
  the Java SDK hid them only in step traces: the stored job's data and
  output, the history, the visualizer, live events, the `/execute` answer and
  the `ExecutionState` that `executeSync` returns all had the real values.
  Now every one of those shows `mask_value`. Activities still get the real
  values.
- **Read a declared route's real output from `getRouteOutput()`.** The HTTP
  response of an `api:` route still has the real values, so a login route can
  return the token it issues. A Java caller of `executeEndpointSync` that read
  such a field from `getOutputData()` now gets `********` there and must read
  `getRouteOutput()` instead. It's never stored or serialized.
- **Generated job IDs are `job_` and a UUID**, such as
  `job_3f2b8c1e-4d5a-4e6f-9a7b-1c2d3e4f5a6b`, as in the other SDKs (decision
  D16). Up to 3.0.0 they were `job_` and 32 hex digits, and over HTTP with
  `CorrelationIdMiddleware` they were `req_<milliseconds>_<6 hex digits>`.
  Treat job IDs as opaque strings.
- **Async steps record their outcome** (decision D7). The stored job now
  shows an `async: true` step as `ASYNC_COMPLETED` with its output, or
  `ASYNC_FAILED` with its error, once it finishes; up to 3.0.0 it stayed
  `ASYNC_DISPATCHED`. A failed async step still doesn't fail the job. A
  custom `IAsyncActivityDispatcher` reports outcomes by implementing
  `setCompletionHook` and calling the hook; one that doesn't leaves its steps
  `ASYNC_DISPATCHED`, as before.
- **`pivot: true` works** (decision D9). Once a pivot step has run, a later
  failure no longer compensates the steps before it, and the job ends
  `FAILED`, not `ROLLED_BACK`. Up to 3.0.0 the key was ignored, so they were
  compensated.
- **A compensation's output is merged into the job data** (decision D4), so
  the final state shows what was undone. With `compensation_mode: async` the
  compensations run after the job has returned, and their output isn't
  merged, as in the other SDKs.
- **The visualizer opens on the first declared route** (decision D18). With no
  job or route named, a blueprint with both top-level `steps` and `api:`
  routes is now drawn with its first route that has steps; up to 3.0.0 it
  showed the top-level steps. Name the route, or open a job, to see others.
- **An `exceptions` entry also matches subclasses** of the type it names
  (decision D14): `exception: PaymentError` now catches a `CardDeclined`
  that extends `PaymentError`, and a failed loop item's error is matched by
  its own type. Up to 3.0.0 only the error's own class name and its message
  were checked, so such an error fell through to a 500 or to a later entry.
  An entry naming a broad base, such as `RuntimeException`, now matches
  every error that extends it.
- **An async step no longer gets masked fields** (nor does Temporal store
  them). Without `input` it gets all the job's data except the fields the
  blueprint masks, and a masked field deeper in the data (`profile.password`)
  arrives as `mask_value` (decision D25); with `input`, only the fields it
  lists, plus `job_id`, as they are. Up to 3.0.0 it got everything, and
  `input` was ignored. An async activity
  that needs a masked field must now list it in `input`.
- **A middleware can be given by its name alone** (`- CorrelationIdMiddleware`),
  as blueprint-reference shows. Up to 3.0.0 such a blueprint was skipped at
  load, with only a warning in the log.
- **`POST /initiate` no longer overwrites the job it starts.** It saved the
  job again after starting the run in the background, so a quick job could
  go back to `RUNNING`, or lose its route. The engine now saves it once,
  with its route, method and client, before the run starts. And
  `initiateAsync` without a `job_id` runs the job under the ID it returns;
  up to 3.0.0 the run made an ID of its own, so the returned job stayed
  `RUNNING`.
- **A `job_id` in the request body is used with `CorrelationIdMiddleware`
  too.** Up to 3.0.0 the middleware's generated ID replaced it. The
  `X-Job-ID` response header is always the job's ID.

### Upgrading to 3.0.0

- **`await_signal` and `human_step` are refused** when the blueprint loads,
  wherever the step is. Up to 2.3.0 the SDK ignored them: the job didn't
  wait, and the steps after the wait ran without the signal, so an approval
  step was skipped and the job reported `COMPLETED`. Waiting for a signal
  (decision D24) isn't in the Java SDK yet. Until it is, end the workflow
  where it would wait, and start a second workflow with the rest when the
  signal arrives.

### Upgrading to 2.3.0

- **`retry_policy` is applied.** Before 2.3.0 each activity ran once. A step
  with a `retry_policy` now runs its activity again when it fails, up to
  `max_attempts`, unless the error has a 4xx status. Check that the
  activities those steps call are safe to run more than once.
- **`timeout_seconds` is applied** to each attempt. Past it, the step fails
  with `ActivityTimeout` (504), and an `exceptions` entry can map it. An
  activity with a timeout runs on another thread, which is interrupted when
  the attempt times out. A step without
  `timeout_seconds` has no limit; 2.2.0 showed 30 seconds in the visualizer
  but never applied it.
- **A failed job keeps its error's status.** An activity that throws an
  `OctopusMiddlewareException`, such as `ValidationException` (400), now
  fails the job with that status and error type, as in the other SDKs,
  unless an `exceptions` entry maps it. Before 2.3.0 the HTTP response was
  500.
- Each step's trace records its `attempts`.

### Upgrading to 2.2.0

- **`rule:` conditions are evaluated.** Before 2.2.0 a rule without exactly
  one `==` or `!=`, such as `amount > 100` or `a == 1 and b == 2`, was always
  true. Check the steps your rules gate.
- **A rule that doesn't parse is refused** when the blueprint loads, naming
  the step and the rule.
- Step-level `then` and `else`, the long operator names such as
  `greater_than`, and condition traces now work as in the other SDKs.

### Upgrading from 1.0.0

- **Add the libraries your blueprints use.** The SDK no longer brings Temporal,
  the JDBC drivers or Jedis. A blueprint whose `persistence` needs one that's
  missing fails to load, naming the dependency to add.
- **`allowed_initiator_roles` is refused** when the blueprint loads. It trusted
  roles the caller sent in a header, so any caller could claim them. Use
  `RoleAuthorizationMiddleware`; see [Require a role](#require-a-role).
- **`store: sqlite` is refused.** It used to keep jobs in memory without saying so.
- **A false condition skips its step's own activity** when the step also has
  branches; only the `else` branch runs. 1.0.0 ran the activity as well.
- **`RoleAuthorizationMiddleware` matches the core's.** A request with verified
  claims has only the claims' roles, and `admin` or `system` no longer passes
  every role check.
- **A blueprint's middlewares are built once and kept**, as in the other SDKs.
  1.0.0 built them again for every request, so `RateLimitMiddleware` never
  limited anything and the in-memory cache never hit.
- A blueprint file that can't be parsed is skipped with a warning, not silently.

## Hello world

A route whose steps are declared in YAML, and run as Java functions in your
process. The full example is in
[examples/java/hello_world](https://github.com/martinkatamba/octopus_live_engine/tree/main/examples/java/hello_world).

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

`HelloWorld.java`:

```java
import io.octopus.live.LiveEngine;
import java.util.Map;

public class HelloWorld {
    public static void main(String[] args) throws Exception {
        LiveEngine engine = new LiveEngine();

        // An activity takes the job's data so far and returns a map, which is
        // merged into it for the steps after it.
        engine.registerActivity("CheckName", input -> {
            String name = String.valueOf(input.getOrDefault("name", "")).trim();
            if (name.isEmpty() || name.equals("null")) {
                throw new IllegalArgumentException("name is required");
            }
            return Map.of("name", name);
        });
        engine.registerActivity("Greeting", input ->
            Map.of("greeting", "Hello, " + input.get("name") + "!"));
        engine.registerActivity("VipGreeting", input ->
            Map.of("greeting", "Welcome back, " + input.get("name") + "! Your usual table is ready."));
        engine.registerActivity("Reply", input ->
            Map.of("message", input.get("greeting")));

        engine.loadBlueprintsFromDirectory(".");   // every blueprint in this folder
        engine.startServer(8001);                  // your routes, the visualizer and the job history
    }
}
```

```sh
curl -X POST localhost:8001/api/v1/hello -H 'Content-Type: application/json' -d '{"name": "Ada", "vip": true}'
# {"message":"Welcome back, Ada! Your usual table is ready."}
curl -X POST localhost:8001/api/v1/hello -H 'Content-Type: application/json' -d '{}'
# 400 {"detail":"Tell us your name: send {\"name\": \"...\"}", ...}
```

Each response carries its job's ID in the `X-Job-ID` header.

### The visualizer

Open <http://localhost:8001/visualizer?domain=hello_world>. It draws each route
and, for any job (paste its ID into the search box), the path it took: here a
VIP request took the `then` branch.

![A job's path through the hello_world route](https://raw.githubusercontent.com/martinkatamba/octopus_live_engine/main/examples/java/hello_world/screenshots/02_vip_job.png)

Click a step to inspect its input, output and errors. Here a request with no
name failed in `step_check_name`:

![A failed job with the step inspector open](https://raw.githubusercontent.com/martinkatamba/octopus_live_engine/main/examples/java/hello_world/screenshots/03_failed_job.png)

*Jobs* lists recent jobs, with their status and duration, and `/docs` has the
API docs.

*PNG*, *SVG* and *PDF* in the graph's toolbar export the picture as it is on
the canvas: in the orientation you switched to, with the steps where you
dragged them, and the whole graph whatever the zoom. A header names the
workflow and, for a job, its ID, state, HTTP code and when it ran. *PDF* opens
the print dialog (pick *Save as PDF*) and, for a job, lists each step's timing
under the picture. No inputs, outputs or claims go into any of them.

### Without HTTP

`executeSync` runs a workflow's top-level `steps` in the request. The server
also serves every workflow under `/api/v1.0.0/<workflow>`: `POST /execute`
runs it in the request, and `POST /initiate` answers `202` with a job ID and runs it in
the background; follow it with `/status/<job_id>` or `/timeline/<job_id>`.
The Java SDK has no live stream (`/stream/<job_id>`) yet.

```java
ExecutionState state = engine.executeSync("order_tax_pipeline", Map.of("amount", 200.0));
System.out.println(state.getStatus() + " " + state.getData());
```

A `job_id` the client sends is used as the job's ID; leave it out and one is
generated.

The returned state is masked like the stored job: a field the blueprint
masks shows `mask_value` in `getData()`, `getOutputData()` and the traces.
`getRouteOutput()` has the real output, which an `api:` route answers with.

## Keep jobs in a database

Jobs are kept in memory. A `persistence` block in the blueprint keeps them in a
database instead:

```yaml
persistence:
  store: postgres          # or mysql, sqlserver, redis
  dsn: "postgres://user:password@localhost:5432/octopus"
```

The tables are created when the engine starts. Add the store's library to your
build; the SDK doesn't bring it:

| In the blueprint | Add |
|---|---|
| `store: postgres` | `org.postgresql:postgresql` |
| `store: mysql` | `com.mysql:mysql-connector-j` |
| `store: sqlserver` | `com.microsoft.sqlserver:mssql-jdbc` |
| `store: redis`, or a Redis `RedisCacheMiddleware` | `redis.clients:jedis` |
| `temporal:` | `io.temporal:temporal-sdk` |

Without it, the blueprint fails to load with a message naming what to add. The
cache middleware is the exception: it caches in memory instead, as it does when
Redis can't be reached.

The Java SDK has no SQLite store: `store: sqlite` is refused.

## Files

A route with `files:` takes `multipart/form-data` (D45, as Python's D43).
The activity gets each file's descriptor (`id`, `filename`,
`content_type`, `size`, `sha256`), never its bytes, and reads them with
`UploadedFiles.fileBytes`, or opens `filePath`:

```java
import io.octopus.live.uploads.UploadedFiles;

engine.registerActivity("SaveAvatar", in -> {
    byte[] data = UploadedFiles.fileBytes(in.get("avatar")); // UploadGone (410) once it isn't kept
    // ... copy what you need into your own storage ...
    UploadedFiles.discardFile(in.get("avatar"));
    return Map.of("size", data.length);
});
```

The bytes are kept in a private temporary directory in the process for the
file's `keep` (an hour by default), or until `discardFile`; stopping the
server doesn't let go of them, as background activities may still read
them. An upload the route can't take is answered before a job starts (415,
413 or 400), and `/openapi.json` shows the route's form. The
[blueprint reference](../docs/blueprint-reference.md#files) lists every key.

## Who can see the visualizer

The visualizer, the job history, each job's status, timeline and diagram, and
the API docs show your requests' data. By default they answer only requests
from the same machine; others get 403. With an API key
(`new LiveEngine("<key>")`), they require it in the `X-API-Key` header instead,
from anywhere. The key then guards `/execute`, `/initiate` and your declared
routes too: a request without it gets 401. `/health` stays open.

```java
import io.octopus.live.EngineOptions;

EngineOptions options = new EngineOptions();
options.setTooling(EngineOptions.ToolingAccess.API_KEY); // LOCAL_ONLY (default), API_KEY, OPEN or DISABLED
options.getTrustedProxies().add("10.0.0.0/8");          // proxies whose X-Forwarded-For names the client
engine.setOptions(options);                              // before startServer
```

`options.setToolingAuthorizer(exchange -> ...)` decides instead, per request.

Behind a reverse proxy, list it in the trusted proxies. Otherwise every request
comes from the proxy's address: with the proxy on the same machine, everyone
counts as local. The same client address is what the `IpWhitelistMiddleware`
and `RateLimitMiddleware` see.

In the browser, the visualizer sends the key you store with
`localStorage.setItem('octopus_api_key', '<key>')` in its console.

To require different keys per route, declare the `ApiKeyAuthMiddleware` in the
blueprint:

```yaml
middlewares:
  - name: ApiKeyAuthMiddleware
    config:
      valid_keys: ["<your key>"]
```

## Require a role

`RoleAuthorizationMiddleware` lets a request through only if the caller has one
of `required_roles`. The roles come from the claims of a verified bearer token,
so put `BearerAuthAndClaimsMiddleware` before it:

```yaml
middlewares:
  - name: BearerAuthAndClaimsMiddleware
    config:
      jwt_secret: "<your HS256 secret>"
  - name: RoleAuthorization
    config:
      required_roles: ["auditor"]
```

A request with no claims is checked against its `X-User-Roles` header (or
`roles_header`) instead. The caller can set that header, so rely on it only
behind a gateway that sets it.

The blueprint format, middlewares and visualizer are documented in the [OCTOPUS Live Engine repository](https://github.com/martinkatamba/octopus_live_engine).

## Licence

MIT; see [LICENSE](https://github.com/martinkatamba/octopus_live_engine/blob/main/LICENSE).
