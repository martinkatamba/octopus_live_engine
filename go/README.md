# OCTOPUS Live Engine (Go)

Runs OCTOPUS YAML workflow blueprints inside your process, behind a Gin router: no Temporal server, worker or queue. It suits request-reply APIs that answer from memory, such as fraud scoring, tax and pricing, or login flows.

- Steps with conditions, loops, jumps, retries, timeouts and saga compensation.
- Declarative middlewares: API key, HS256 JWT, roles, IP allow-list, rate limit, payload validation, caching and audit.
- An interactive visualizer at `/visualizer`, and live events per job at `/stream/<job_id>`.
- Jobs in memory, or in SQLite, Redis, Postgres, MySQL or SQL Server.

## Install

```sh
go get github.com/martinkatamba/octopus_live_engine/go@latest
```

Go 1.26 or later. Import `github.com/martinkatamba/octopus_live_engine/go/pkg/octopus_live`.

### Upgrading to v1.13.1

v1.13.1 fixes the visualizer's picture of a refused request. A refusal is a
job whose one step, `ingress_guards`, failed (D48), but v1.13.0's diagram
drew the guards as passed unless a middleware's `exceptions` entry named
something in the job's error. The guards are now drawn failed when the
job's trace has `ingress_guards` failed. No answer changes.

### Upgrading to v1.13.0

v1.13.0 carries decisions D47 (a raw answer needs the tooling rule) and D48
(a refusal is a job), and keeps an entry's headers with stored jobs. The
module stays v1, so these behaviour changes come in a minor. What can
break:

- **`?raw=1` is for tooling callers (D47).** On a declared route, the raw
  answer (the job's data and traces) now goes only to a caller the tooling
  rule lets in (by default from this machine, or with the engine API key;
  `ToolingOpen`, `ToolingDisabled` and the `ToolingAuthorizer` apply).
  Anyone else gets the route's normal answer. `/execute?raw=1` is
  unchanged.
- **A refusal is a job (D48).** A request a blueprint's middleware refuses
  is now a failed job `job-mw-...` in the engine's store, listed with the
  route's workflow's jobs; the answer carries its `X-Job-ID`, and the audit
  listed first gets it as `job_id`.
- **The SQL stores keep an entry's `headers`** in an `error_headers`
  column, added to an older database when the store opens it.

What's new: `services.RefusalRecorder` and `services.MarkMounted`, which
`MountRoutes` uses; a middleware you write that answers with
`RespondMiddlewareError` records its refusals too.

See [A raw answer needs the tooling rule](../core/conformance/decisions.md#d47-a-raw-answer-needs-the-tooling-rule)
and [A refusal is a job](../core/conformance/decisions.md#d48-a-refusal-is-a-job).

### Upgrading to v1.12.0

v1.12.0 carries decision D46: middlewares are the app's, and everything in
v1.11.0 (D45, below). The module stays v1, so this behaviour change comes
in a minor. What can break:

- **Every declaration of a middleware applies (D46).** Go mounted only the
  first declaration of a middleware and logged the rest as ignored, so a
  second blueprint's `ApiKeyAuthMiddleware` (its keys and its paths) was
  dropped. Now each declaration guards the paths its `includes` and
  `excludes` say, in the order the blueprints were registered; two set up
  differently (settings, paths, exceptions, the blueprint's `auth`) both
  mount, and an exact repeat mounts once, logged as "declared again".
- **A post-request entry keeps to its `includes`.** `ResponseAuditMiddleware`
  ran on every path but its `excludes`; now an `includes` limits it, as on
  Python and Java. The struct gains `Includes`.

What's new: `services.MiddlewareDeclaration`, the key that tells two
declarations apart.

See [Middlewares are the app's](../core/conformance/decisions.md#d46-middlewares-are-the-apps).

### Upgrading to v1.11.0

v1.11.0 carries decision D45: files on every SDK. The module stays v1, so
this behaviour change comes in a minor. What can break:

- **A route with `files:` takes `multipart/form-data` (D45).** Go ignored
  `files` and took JSON; now such a route refuses a JSON body (`415`),
  and an upload it can't take is answered before a job starts (`415`,
  `413` or `400`, with no `X-Job-ID`). See [Files](#files).
- **A mistake in `files` fails the load**, naming the route and the file,
  with the messages Python gives: an unknown key, a size or `keep` that
  doesn't read, `max_count` without `multiple: true`, a name given twice
  or one the engine sets (`job_id`, `client_ip`, `client_host`, `_…`), or
  `files` on a route that isn't POST, PUT or PATCH.
- **`_uploads` is the engine's.** The engine lists the ids of a request's
  files in the data under `_uploads`; a `_uploads` a client sends is
  dropped, as `_injected_*` is.

What's new:

- `octopus_live.FileBytes`, `FilePath` and `DiscardFile` read and drop a
  file from its descriptor; reading one that isn't kept any more returns
  an `UploadGone` error (410, `octopus_live.IsUploadGone`), which isn't
  retried.
- A retried upload under the same `X-Job-ID` gets the first answer (D44),
  as on Python.
- `/openapi.json` shows such a route's form: each file as `format:
  binary`, with its types and size.
- `models.APIEndpointConfig` gains `RawFiles` (the YAML) and `Files` (what
  the load read from it).

See [Files on every SDK](../core/conformance/decisions.md#d45-files-on-every-sdk).

### Upgrading to v1.10.0

v1.10.0 carries decisions D36, D37 and D38 and the
tutorial's fixes for issues 32, 33 and 37. The module stays v1, so these
behaviour changes come in a minor. What can break:

- **A step's catch-all `exceptions` entry answers (D36).** An entry with
  `exception: '*'` (or `exception`, `error`) on a step now answers that
  step's errors no named entry matched, before any middleware's entries
  and the global handler; it was never used. A catch-all is never matched
  as a name, and doesn't stop retries.
- **With a persistent store, a paused job resumes after a restart (D38).**
  The relational and Redis stores keep each job's wait (a table
  `octopus_waits`, or the hash `<prefix>:waits`), and an engine reads the
  waits back when its store is set, so `Signal` works after a restart and
  a timeout that passed fires a few seconds after start. A wait is taken
  once however many engines share the store. A store of your own keeps
  waits if it implements `ports.IWaitStore`.

What's new:

- **A person's wait can declare `fields` (D37)**, checked before the wait
  is taken: data that doesn't fit answers `422 SignalDataInvalid` (and
  `Signal` returns `services.ErrSignalData`), and the job keeps waiting.
- **`PipelineManager.StopTimers()`** stops this engine's signal timeouts,
  for a clean shutdown when another engine on the store takes over.

See [A step's catch-all](../core/conformance/decisions.md#d36-a-steps-catch-all),
[What a signal must hold](../core/conformance/decisions.md#d37-what-a-signal-must-hold),
[Waits kept with the jobs](../core/conformance/decisions.md#d38-waits-kept-with-the-jobs) and
[A timed-out call is stopped where it can be](../core/conformance/decisions.md#d39-a-timed-out-call-is-stopped-where-it-can-be).

### Upgrading to v1.9.0

v1.9.0 carries decisions D33, D34 and D35 and the tutorial's fixes. The
module stays v1, so these behaviour changes come in a minor. What can
break:

- **Middleware values reach activities only as `_injected_*` (D33).** What
  the bearer middleware's claims mapper returns (by default every claim)
  is in the data as `_injected_<name>` only: `input["sub"]` is now
  `input["_injected_sub"]`. A bare name in the data is always what the
  client sent. The caller's user is new as `_injected_user_id`, beside
  `_injected_auth`, `_injected_client_id` and `_injected_roles`. The
  verified claims stay under `_auth_claims`.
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
- **A `compensate` step's rollback (D34)** answers `error: "Compensated"`
  with its `reason` as `detail` (it was hidden), and its `status_code`
  (400–599) when it sets one. A compensation that fails marks the job
  `compensation_failed: true`, and each compensation is recorded as a
  `<step>.compensation` trace.
- **A loop step's failed item** fails the step with the item's own error,
  which the step's `exceptions` map as any step's (it was wrapped as "loop
  step '...' failed at item N"), and its `compensation` runs when a later
  step fails.
- **Masking:** a field a step masks is masked in every step's live
  events, and the step's own `mask_value` stays on its trace. A `masking:`
  block without a `mask_value` no longer resets the blueprint's to
  `********`.
- **A job's own webhook URL for a job that doesn't exist** answers `404
  NotFound` and keeps nothing (it answered `202`).

What's new:

- The visualizer's rate-limit label shows the blueprint's limit ("Quota: 5
  req/30s").
- `KnownOperators` and `IsKnownOperator`; `WorkflowBlueprint.StepMaskConfig`
  and `MaskValueForStepID`.

### Upgrading to v1.8.1

v1.8.1 fixes one D32 answer. v1.8.0 counted a token's claims, which the
bearer middleware copies into the data under their bare names, as part of
the request, so a retry with a refreshed token (a new `iat` and `exp`) was
`422 JobIdReused`. `RequestOrigin` now leaves out every key holding what
middleware recorded for it, under `_injected_<key>` or in `_auth_claims`,
and the retry gets the first answer. A field the client sent still counts.
A job a bearer caller started on v1.8.0 keeps the fingerprint it was stored
with, so retrying it after the upgrade is `422`: send a new ID.

### Upgrading to v1.8.0

v1.8.0 decides job IDs and repeats as decision D32 says (see the blueprint
reference's [Job IDs and repeats](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#job-ids-and-repeats)).
Go keeps to v1, so it comes in a minor release. Over HTTP this matters with
`AllowClientJobIDs`; from code, whenever the payload has a `job_id`. What can
break:

- **Tracing headers and `?job_id=` no longer name the job.** With
  `AllowClientJobIDs`, a job ID comes from `X-Job-ID`, else the body's
  `job_id`. Up to v1.7.0 `X-Request-ID`, `X-Correlation-ID` and `?job_id=`
  did too, so two requests sharing a trace got one job: the second got the
  first one's answer and nothing ran. Each now runs as a job of its own. The
  security audit takes `X-Job-ID` only.
- **A repeated job ID can be refused.** The same caller with the same
  request still gets the first answer. The same ID with a different request
  answers `422 JobIdReused`; from another caller, or on another workflow or
  route, `409 JobIdInUse`; while the job runs, `409 JobInProgress`. A
  refusal is `{error, detail, status_code, job_id, status: null}` with the
  ID in `X-Job-ID` and no `X-Execution-Status`; nothing runs and nothing is
  saved. `/initiate` answers it the same way. Query values are part of the
  request, so a repeat that adds or drops one (`?raw=1` included) is `422`.
- **A failed or rolled-back job replays its failure.** Up to v1.7.0 the same
  ID ran it again. Send a new ID to try again.
- **Repeats are found in the store after a restart**, and a new run never
  overwrites a stored job. A job stored by v1.7.0 or before doesn't record
  who sent it, so its ID is now `409 JobIdInUse`.
- **From code**, `ExecuteSync` and `InitiateAsync` with a `job_id` follow
  the same rules, as one trusted caller: a refusal's error is a
  `*services.JobIDRefusal` (`services.AsJobIDRefusal(err)` gives its `Type`
  and `Code`).

What's new:

- The job keeps who sent it and a SHA-256 of the request, under
  `_job_origin` in its data. Answers and the visualizer leave it out;
  activities see it, as they see `_auth_claims`. A wait with `input` keeps
  it, and `_auth_claims`, so the job's starter can still look it up.
- **New in the API**: `services.JobIDRefusal`, `AsJobIDRefusal`,
  `IsJobIDRefusal`, `RequestOrigin`, and the `JobOrigin`, `JobIDInUse`,
  `JobIDReused` and `JobInProgress` constants.

### Upgrading to v1.7.0

v1.7.0 implements decision D24, waiting for a signal (see the blueprint
reference's
[Waiting for a signal](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#waiting-for-a-signal)).
Go keeps to v1, so it comes in a minor release. What can break:

- **A request that reaches an `await_signal` step answers `202 Accepted`**,
  on `/execute` and on declared routes (it answered the route's code, `200`,
  with the data so far). The answer has `Location` and `{job_id, status,
  waiting_for, expires_at, status_url}`, plus `output` when the route
  returned something before the wait. Look the job up at `status_url`
  (`GET .../result/{job_id}`). The job records `202` as the code its
  request got.
- **The signal route needs the engine API key** when the engine has one, or
  one of the wait's `roles`; a `ToolingAuthorizer` no longer lets a caller
  in when there is a key. Without a key, the tooling rule still decides,
  but a caller it turns away gets `401` (it got `403`, or `404` with
  `Tooling: disabled`).
- **The long form of `await_signal`** (a map) loads, and is checked: an
  unknown key, a webhook wait without `verify`, or a key of the other kind
  of wait is refused. Up to v1.6.0 it failed to parse.
- **A condition or branches on a wait step are refused at load**
  (`condition`, `conditions`, `then_steps`, `else_steps`,
  `branching_step`): they were ignored, as the job pauses first and resumes
  at the next step. Put the wait in a branch.

What's new:

- **Who may send a person's signal**: `roles` on the wait (a middleware
  registered in code records the caller's with `c.Set("roles",
  []string{...})`), and `allow_self` (self-approval is refused by default).
  `signal.by` is the caller's verified claims.
- **Webhook signals**: `source: webhook` with `verify` (`hmac_sha256` or
  `api_key`), `events`, `event_field` and `correlate`, on
  `POST .../webhook/{name}` and `.../webhook/{name}/{job_id}`. The secret is
  read from the environment (`secret_env`) on each request. Early
  deliveries are kept until the job reaches the wait; duplicates answer
  `already_received`. Activities find the job's own webhook URLs in
  `_signal_paths`, which answers leave out. A blueprint's auth middleware
  also runs on these routes: exclude them
  (`excludes: ["/api/v1.0.0/<workflow>/webhook/*"]`) for a provider that
  can't send your token.
- **`GET .../result/{job_id}`**: `202` while the job waits, then what its
  request would have answered. Whoever started the job, a caller with the
  wait's `roles`, or the engine API key may look.
- **New in the API**: `models.SignalWait` and `ParseSignalWait`,
  `WorkflowStep.SignalWait` and `Wait()`, `WorkflowBlueprint.AllSteps`,
  `FindStep` and `WebhookStep`, `models.WebhookDelivery` and
  `WebhookOutcome`, `PipelineManager.DeliverWebhook` (`ports.IWebhookUseCase`),
  `services.SignalPaths` and `CorrelationText`, and `Wait`, `Correlation`
  and `ExpiresAt` on `models.Suspension`.

Waits are kept by the suspension store (`SetSuspensionStore`), but early
webhook signals and the record of waits already taken are kept in memory: a
restart forgets them.

### Upgrading to v1.6.0

Go keeps to v1, so this change comes in a minor release. What can break
(decision D31):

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
- **Code that builds the middlewares**: `RoleAuthorizationMiddleware` trusts
  its `RolesHeader` only with `TrustRolesHeader` set, as the blueprint's
  `roles_header` sets it.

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
  role check: `c.Set("roles", []string{...})`.
- **New in the API**: `models.ReadAPIKeys`, `ReadAPIKeysFrom` and
  `ReadAPIKeysEnv` return `APIKeys` with the keys' `Roles`; `ParseAPIKeys*`
  keep their signatures, without the roles. Also `models.CacheSeconds`,
  `services.CallerRoles`, `ApiKeyAuthMiddleware.KeyRoles` and `SetLookup`,
  and `NewApiKeyLookupFailed`.

See the blueprint reference's
[Roles](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#roles).

### Upgrading to v1.5.0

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
- **`BearerAuthAndClaimsMiddleware` honours `includes` and `token_header`.**
  Up to `go/v1.4.0` it checked every path its `excludes` didn't skip, in the
  `Authorization` header, so a blueprint with `includes` now leaves the
  other paths open.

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
  `engine.RegisterCustomAuthMiddleware("SessionAuth", "a session cookie",
  factory)`. It calls `c.Set("auth", ...)` (and `client_id` or `user_id`)
  for the caller it accepts, and lets a request without its credential on
  when `cfg.AuthMode` is `any`.

See the blueprint reference's [Who called, and
how](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#who-called-and-how).

Also: the audit gets `user_id` and `job_id`, which it never did. API keys
are compared in constant time. New: `models.WorkflowBlueprint.Auth`,
`models.ParseAuditFields`, `models.ParseAPIKeys`,
`services.APIKeyFingerprint`, `services.AuthCheckMiddleware` and
`services.BuildAuthCheck`.

### Upgrading to v1.4.0

(`go/v1.3.2` was never tagged; its fix is below.) What can break:

- **`POST /initiate` answers `202 Accepted`**, with the same body. Up to
  `go/v1.3.1` it answered `200`. A client that checks for `200` must
  accept `202`.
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
  `models.ExecutionState.StatusCode` and in the SQL store's new
  `status_code` column, added to an existing database: a declared route's
  code or its settle step's, a failure's code, or `202` for `/initiate`. A
  job that waits for a signal keeps its code when it resumes; a job run with
  `ExecuteSync` has none. A repeated `job_id` answers with the first
  request's code. The job lists report it, and `settled_by`, the step that
  settled the job.
- **Middleware names** (from the untagged `go/v1.3.2`): an unknown name is
  logged, a `RegisterCustomMiddleware` name matches as the core matches
  names (case-insensitive, `_` and `-` ignored), and a middleware two
  blueprints name differently mounts once. `services.MiddlewareNameKey` and
  `services.MiddlewareIdentity` are new.

## Hello world

A route whose steps are declared in YAML, and run as Go functions in your
process. The full example, with its test, is in
[examples/go/hello_world](https://github.com/martinkatamba/octopus_live_engine/tree/main/examples/go/hello_world).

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

`main.go`:

```go
package main

import (
    "context"
    "errors"
    "fmt"
    "log"
    "strings"

    "github.com/martinkatamba/octopus_live_engine/go/pkg/octopus_live"
)

type payload = map[string]interface{}

func main() {
    engine := octopus_live.NewLiveEngine()

    // An activity takes the job's data so far and returns a map, which is
    // merged into it for the steps after it.
    engine.RegisterActivity("CheckName", func(ctx context.Context, in payload) (payload, error) {
        name, _ := in["name"].(string)
        if strings.TrimSpace(name) == "" {
            return nil, errors.New("name is required")
        }
        return payload{"name": strings.TrimSpace(name)}, nil
    })
    engine.RegisterActivity("Greeting", func(ctx context.Context, in payload) (payload, error) {
        return payload{"greeting": fmt.Sprintf("Hello, %v!", in["name"])}, nil
    })
    engine.RegisterActivity("VipGreeting", func(ctx context.Context, in payload) (payload, error) {
        return payload{"greeting": fmt.Sprintf("Welcome back, %v! Your usual table is ready.", in["name"])}, nil
    })
    engine.RegisterActivity("Reply", func(ctx context.Context, in payload) (payload, error) {
        return payload{"message": in["greeting"]}, nil
    })

    if err := engine.LoadBlueprintFile("hello_world.yaml"); err != nil {
        log.Fatal(err)
    }
    // A Gin router: your routes, the visualizer and the job history.
    log.Fatal(engine.GetGinEngine().Run("127.0.0.1:8001"))
}
```

```sh
go run .
curl -X POST localhost:8001/api/v1/hello -H 'Content-Type: application/json' -d '{"name": "Ada", "vip": true}'
# {"message":"Welcome back, Ada! Your usual table is ready."}
curl -X POST localhost:8001/api/v1/hello -H 'Content-Type: application/json' -d '{}'
# 400 {"detail":"Tell us your name: send {\"name\": \"...\"}", ...}
```

Each response carries its job's ID in the `X-Job-ID` header.

### The visualizer

Open <http://localhost:8001/visualizer?domain=hello_world>. It draws each route
and, for any job (paste its ID into the search box and press *Lookup*), the
path it took: here a VIP request took the `then` branch.

![A job's path through the hello_world route](https://raw.githubusercontent.com/martinkatamba/octopus_live_engine/main/examples/go/hello_world/screenshots/02_vip_job.png)

Click a step to inspect its input, output and errors. Here a request with no
name failed in `step_check_name`:

![A failed job with the step inspector open](https://raw.githubusercontent.com/martinkatamba/octopus_live_engine/main/examples/go/hello_world/screenshots/03_failed_job.png)

*Jobs* lists recent jobs, with their status and duration, and `/docs` has the
API docs.

*PNG*, *SVG* and *PDF* in the graph's toolbar export the picture as it is on
the canvas: in the orientation you switched to, with the steps where you
dragged them, and the whole graph whatever the zoom. A header names the
workflow and, for a job, its ID, state, HTTP code and when it ran. *PDF* opens
the print dialog (pick *Save as PDF*) and, for a job, lists each step's timing
under the picture. No inputs, outputs or claims go into any of them.

### Without HTTP

`ExecuteSync` runs a workflow's top-level `steps` in the request. The router
also serves every workflow under `/api/v1.0.0/<workflow>`: `POST /execute` runs
it in the request, and `POST /initiate` answers `202` with a job ID and runs it in the
background.

```go
state, err := engine.ExecuteSync(ctx, "order_tax_pipeline", map[string]interface{}{"amount": 200.0})
fmt.Println(state.Status, state.Data)
```

The engine generates every job ID. A job ID the client sends (`X-Job-ID` or
the body's `job_id`) is ignored unless `AllowClientJobIDs` is set (see below),
so use the one in the response. With it set, a repeated job ID follows
[Job IDs and repeats](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#job-ids-and-repeats).

## Keep jobs in a database

Jobs are kept in memory, up to 1000. A `persistence` block in the blueprint
keeps them in a database instead:

```yaml
persistence:
  store: postgres          # or mysql, sqlserver, redis, sqlite
  dsn: "postgres://user:password@localhost:5432/octopus"
```

The tables are created when the engine starts. If the database can't be
reached, the engine logs a warning and keeps jobs in memory.

SQLite needs no server: jobs go to a file, created with its folder if need be.

```yaml
persistence:
  store: sqlite
  path: "data/jobs.sqlite"   # the default is data/octopus_state.sqlite
```

The path can also be given as `sqlite_path`, `db_path`, `dsn`, or the
`SQLITE_PATH` environment variable. The driver is
[modernc.org/sqlite](https://pkg.go.dev/modernc.org/sqlite), written in Go, so
the build needs no C compiler.

### SQL Server's own certificate

Go 1.23 and later refuse the self-signed certificate a default SQL Server
install presents ("x509: negative serial number"), even with
`TrustServerCertificate=true`. Give the server a proper certificate, or turn
the check off for your program: run it with `GODEBUG=x509negativeserial=1`, or
put this line at the top of its `main` package:

```go
//go:debug x509negativeserial=1
```

## Files

A route with `files:` takes `multipart/form-data` (D45, as Python's D43).
The activity gets each file's descriptor (`id`, `filename`,
`content_type`, `size`, `sha256`), never its bytes, and reads them with
`octopus_live.FileBytes`, or opens `FilePath`:

```go
engine.RegisterActivity("SaveAvatar", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
	data, err := octopus_live.FileBytes(in["avatar"]) // an UploadGone error (410) once it isn't kept
	if err != nil {
		return nil, err
	}
	// ... copy what you need into your own storage ...
	octopus_live.DiscardFile(in["avatar"])
	return map[string]interface{}{"size": len(data)}, nil
})
```

The bytes are kept in a private temporary directory in the process for the
file's `keep` (an hour by default), or until `DiscardFile`; the Go engine
has no close, so they're not let go of before that. An upload the route
can't take is answered before a job starts (415, 413 or 400), and
`/openapi.json` shows the route's form. The
[blueprint reference](../docs/blueprint-reference.md#files) lists every key.

## Who can see the visualizer

The visualizer, the job history, each job's status, timeline, live stream and diagram, and the API docs show your requests' data. By default they answer only requests from the same machine; others get 403. With an API key (`octopus_live.NewLiveEngine("<key>")`), they require it in the `X-API-Key` header instead, from anywhere. The key then guards `/execute`, `/initiate` and your declared routes too: a request without it gets 401. `/health` stays open. To guard only the tooling, leave the key out and set a `ToolingAuthorizer` (below).

```go
import "github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"

engine.SetOptions(models.EngineOptions{
    Tooling:           models.ToolingAPIKey,   // ToolingLocalOnly (default), ToolingAPIKey, ToolingOpen or ToolingDisabled
    TrustedProxies:    []string{"10.0.0.0/8"}, // proxies whose X-Forwarded-For names the client
    AllowClientJobIDs: false,                  // true: use the client's X-Job-ID or body job_id
})
```

`engine.SetToolingAuthorizer(func(c *gin.Context) bool { ... })` decides
instead, per request.

Behind a reverse proxy, list it in `TrustedProxies`. Otherwise every request comes from the proxy's address: with the proxy on the same machine, everyone counts as local.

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
