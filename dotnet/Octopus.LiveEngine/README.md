# OctopusLiveWire

The .NET SDK of the OCTOPUS Live Engine. It runs YAML workflow blueprints behind
ASP.NET Core minimal APIs, with middlewares, sagas, retries, async steps and a
live visualizer.

```
dotnet add package OctopusLiveWire
```

The namespace is `Octopus.LiveEngine`.

## Hello world

A route whose steps are declared in YAML, and run as C# functions in your
process. The full example is in
[examples/dotnet/hello_world](https://github.com/martinkatamba/octopus_live_engine/tree/main/examples/dotnet/hello_world).

`hello_world.yaml` (copied to the output folder):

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

`Program.cs`:

```csharp
using Octopus.LiveEngine;
using Octopus.LiveEngine.Adapters.Inbound;

var app = WebApplication.CreateBuilder(args).Build();
var engine = new OctopusLiveEngine();

// An activity takes the job's data so far and returns a dictionary, which is
// merged into it for the steps after it.
engine.RegisterActivity("CheckName", input =>
{
    var name = input.GetValueOrDefault("name")?.ToString()?.Trim();
    if (string.IsNullOrEmpty(name))
        throw new ArgumentException("name is required");
    return new Dictionary<string, object> { ["name"] = name };
});

engine.RegisterActivity("Greeting", input =>
    new Dictionary<string, object> { ["greeting"] = $"Hello, {input["name"]}!" });

engine.RegisterActivity("VipGreeting", input =>
    new Dictionary<string, object> { ["greeting"] = $"Welcome back, {input["name"]}! Your usual table is ready." });

engine.RegisterActivity("Reply", input =>
    new Dictionary<string, object> { ["message"] = input["greeting"] });

engine.LoadBlueprintFile(Path.Combine(AppContext.BaseDirectory, "hello_world.yaml"));
app.MapLiveEndpoints(engine);
app.Run("http://127.0.0.1:8001");
```

```sh
dotnet run
curl -X POST localhost:8001/api/v1/hello -H 'Content-Type: application/json' -d '{"name": "Ada", "vip": true}'
# {"message":"Welcome back, Ada! Your usual table is ready."}
```

### Loading blueprints

`LoadBlueprintFile(path)` and `LoadBlueprintsFromDirectory(folder)` throw when they
can't load: a file or folder that isn't there, a YAML mistake (naming the file and
the line), a file without a `workflow_name`, or a blueprint the core refuses. A
folder with one bad file adds none of its blueprints. Anchors and aliases work
across the whole file, so a step defined once (`- &step_price`) can be reused in
another route (`- *step_price`), and so do merge keys (`<<: *defaults`).

Mounting the routes (`MapLiveEndpoints`) throws when a route's `input_model` or
`output_model` names a model nobody registered with `RegisterModel<T>(name)`.

### Middlewares

A blueprint's `middlewares` are the app's (D46): every declaration applies where its
`includes` and `excludes` say, on any workflow's route, in the order the blueprints
loaded. An `ApiKeyAuthMiddleware` in `shop.yaml` that includes `/api/orders*` guards
that path even when `orders.yaml` declares the route. Two declarations set up
differently each guard their own paths; an exact repeat runs once. When a middleware
refuses a request, the ones listed before it still run their after-response part, so
an audit listed first records the `401`. A post-request entry runs only on the paths
its `includes` lists. Up to 11.0.0 a blueprint's middlewares ran only on its own
routes, a refusal skipped the after-response part, and the audit ignored `includes`.

### Answers and API docs

- A declared route's body that isn't a JSON object answers `400 MalformedJsonException`
  before any job starts, unless its `Content-Type` names something other than JSON.
- When the global handler answers an error no `exceptions` entry matched, it sends empty
  `details`, so what the handler hides stays hidden.
- The timeline (`/timeline/{job_id}`) names each step's fields as Python does: `step_id`,
  `activity`, `status`, `duration_ms`, `attempts`, `input`, `output`, `error`,
  `started_at`, `finished_at`.
- The records your activities return, and the models' fields in `/openapi.json`, use the
  app's JSON options (`builder.Services.ConfigureHttpJsonOptions(...)`), or
  `EngineOptions.JsonSerializerOptions` when you set it:

```csharp
var engine = new OctopusLiveEngine(options: new EngineOptions
{
    JsonSerializerOptions = new JsonSerializerOptions { PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower },
    ApiDocs = new ApiDocsInfo { Title = "Mugs & Co. shop", Version = "2.3.0", ContactEmail = "shop@example.com" },
});
```

- `EngineOptions.ApiDocs` is what `/openapi.json` says about your API: title, version,
  description and contact.
- A route with an `await_signal` or `human_step` lists `202` and the paused body in the
  docs, and the workflow's `result`, `signal` and `webhook` routes are listed too.

Up to 11.0.0 such a body ran the job with no fields, the global handler kept `details`,
the timeline's steps were camelCase (`stepId`, `inputPayload`, ...), an activity's
records kept their C# names while the docs used camelCase, and the docs always named
the engine.

### Models and time limits

A route's `input_model` checks the body: it must read as the registered model, with its
DataAnnotations (`[Required]`, `[Range]`, `[MinLength]`, ...) and its nested models' too.
A body that doesn't fit answers `422` before any job, in Python's shape:

```json
{"detail": [{"type": "range", "loc": ["body", "items", 0, "qty"], "msg": "The field qty must be between 1 and 99.", "input": 0}]}
```

The `output_model` checks the answer. One that doesn't fit fails the job (`FAILED`,
`OutputModelError`), and the client gets a plain `500` with the job's `X-Job-ID`, never
the data. A step with `timeout_seconds` gives its activity a `CancellationToken` that is
cancelled when the time is up, so pass it on (`HttpClient`, `Task.Delay`, your database
calls) and an abandoned attempt stops. Whatever it throws once the token has fired, the
attempt fails as `ActivityTimeout`, so the step's mapping (504, say) answers it. Up to 11.0.0
the models only described the routes, and every activity got `CancellationToken.None`; in
12.0.0 an activity that stopped on its token before the core did failed with its own
`TaskCanceledException`, which answered 500.

A field is required when the model can't be built without it: a constructor parameter with
no default (a positional record's), a `required` member or `[JsonRequired]`, as well as a
`[Required]` property. A body or an answer without one is `missing`, as in Python, so an
answer of another shape doesn't pass as the model with its fields left at their defaults.
The steps get the checked model, not the body as it was sent: its defaults, what its setters
made of the values, and none of the fields it doesn't declare, written with the app's JSON
options (Python's `model_dump()`). Mounting the routes throws for a model System.Text.Json
can't build, such as a constructor parameter no property matches, so no order is placed
whose answer can't be checked. The API docs list the `422` (`HTTPValidationError`, as
FastAPI names it), and each model's `required` fields and rules: `[Range]` as `minimum` and
`maximum`, `[MinLength]`, `[MaxLength]`, `[StringLength]` and `[Length]` as lengths (a
list's as `minItems` and `maxItems`), `[RegularExpression]` as `pattern` and
`[AllowedValues]` as `enum`. Up to 12.0.0 the steps got the raw body, a missing field was
read as its default, such a model failed the answer after the steps had run, and the docs
had neither the `422` nor the rules.

### Secrets and the job store

The core reads `OCTOPUS_JWT_SECRET`, `OCTOPUS_API_KEYS` and each webhook's `secret_env`
from its environment, which .NET's `Environment.SetEnvironmentVariable` doesn't reach on
Linux and macOS. Give them to the engine instead, from your configuration:

```csharp
var engine = new OctopusLiveEngine(options: new EngineOptions
{
    JwtSecret = builder.Configuration["Auth:JwtSecret"],
    ApiKeys = new Dictionary<string, string> { ["partner-acme"] = builder.Configuration["Partners:Acme"]! },
    Environment = { ["PAYMENT_WEBHOOK_SECRET"] = builder.Configuration["Payments:WebhookSecret"]! },
    StorePath = builder.Configuration["Jobs:Store"],   // a SQLite file, over the blueprints' persistence:
});
// A rotated webhook secret, at once (it's read on each request):
// OctopusLiveEngine.SetCoreEnvironmentVariable("PAYMENT_WEBHOOK_SECRET", newSecret);
```

These are the process's values, as environment variables are. The auth middlewares read
`OCTOPUS_JWT_SECRET` and `OCTOPUS_API_KEYS` when a blueprint loads, so set them before
loading it. `StorePath` keeps the jobs
and their waits, so a waiting job can be decided after a restart (a store set with
`SetStateStore` keeps jobs, not waits). Don't open that file in the app's process with
`Microsoft.Data.Sqlite`: two SQLite libraries in one process don't see each other's locks,
which can corrupt it. Read the jobs through the engine, which asks the core:

```csharp
var job = await engine.StateStore.GetStateAsync(jobId);
var recent = await engine.StateStore.ListStatesAsync("shop", limit: 50);
```

or open the file from another process (the `sqlite3` command line, a report that runs on
its own).

### The visualizer

Open <http://localhost:8001/visualizer?domain=hello_world>. It draws each route
and, for any job (its ID is in the `X-Job-ID` response header), the path it
took: here a VIP request took the `then` branch.

![A job's path through the hello_world route](https://raw.githubusercontent.com/martinkatamba/octopus_live_engine/main/examples/dotnet/hello_world/screenshots/02_vip_job.png)

Click a step to inspect its input, output and errors. Here a request with no
name failed in `step_check_name`:

![A failed job with the step inspector open](https://raw.githubusercontent.com/martinkatamba/octopus_live_engine/main/examples/dotnet/hello_world/screenshots/03_failed_job.png)

*Jobs* lists recent jobs, with their status and duration, and `/docs` has the
API docs. The visualizer and the other tooling routes answer this machine
only, unless `EngineOptions` says otherwise.

*PNG*, *SVG* and *PDF* in the graph's toolbar export the picture as it is on
the canvas: in the orientation you switched to, with the steps where you
dragged them, and the whole graph whatever the zoom. A header names the
workflow and, for a job, its ID, state, HTTP code and when it ran. *PDF* opens
the print dialog (pick *Save as PDF*) and, for a job, lists each step's timing
under the picture, then the compensations that ran. No inputs, outputs or
claims go into any of them.

## The core

The workflows run on the OCTOPUS core, a Rust library shared with the other
SDKs. The package carries it for linux-x64, linux-arm64, osx-x64, osx-arm64 and
win-x64; on any other platform, point `OCTOPUS_CORE_LIB` at a build of
`core/crates/octopus-ffi` (0.7.0, as 5.0.0 carries; 3.0.0 and later need at
least 0.4.0), or
`new OctopusLiveEngine()` throws.

## Stores

A blueprint's `persistence:` block picks where jobs are kept: in memory,
SQLite, PostgreSQL, MySQL, SQL Server or Redis. Or keep them in your own
`IStateStore` with `engine.SetStateStore(store)`; a blueprint's `persistence:`
store then doesn't replace it. The core calls your store from its own threads.

`mode: hybrid` blueprints send their async steps to Temporal
(`persistence.temporal`). The core runs the worker when the routes are mounted,
or when you call `StartWorkerAsync`.

## Files

A route with `files:` takes `multipart/form-data` (D45, as Python's D43).
The activity gets each file's descriptor (`id`, `filename`,
`content_type`, `size`, `sha256`), never its bytes, and reads them with
`UploadedFiles`:

```csharp
engine.RegisterActivity("SaveAvatar", input =>
{
    var bytes = UploadedFiles.ReadBytes(input["avatar"]); // UploadGone (410) once it isn't kept
    // ... copy what you need into your own storage ...
    UploadedFiles.Discard(input["avatar"]);
    return new Dictionary<string, object>();
});
```

`UploadedFiles.GetPath` gives the file's path instead. The bytes are kept in
a private temporary directory in the process, for the file's `keep` (an
hour by default), until `Discard`, or until the engine closes. An upload the
route can't take is answered before a job starts (415, 413 or 400). The
route's `input_model` checks the form's text fields (422), and the steps get
the checked model. The middlewares decide first, and none of them is given
the body (D49): the route reads it after them, no further than what its
files allow, so `PayloadValidationMiddleware` checks only its required
headers there. `/openapi.json` shows the route's form, the model's fields
and its refusals. A blueprint built in code rather than loaded from YAML
carries no `files`. The
[blueprint reference](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#files)
lists every key.

## Upgrading to 14.0.1

14.0.1 carries core 0.19.1's library, which fixes the visualizer's picture of a refused request
(the .NET tutorial's D31). A refusal is a job whose one step, `ingress_guards`, failed (D48), but
14.0.0's diagram drew the guards as passed unless a middleware's `exceptions` entry named
something in the job's error. The guards are now drawn failed when the job's trace has
`ingress_guards` failed. No answer changes.

## Upgrading to 14.0.0

14.0.0 carries the same core library as 13.0.0 (0.19.0), with decision D49 (a route with files
reads its own body) and the fixes for the .NET tutorial's third list, on file uploads (found on
13.0.0). It's a major because an upload that worked before can now be refused, or be taken
where it was refused:

- **A route with files reads its own body (D49, the tutorial's D29).** No middleware is given a
  files route's body: the route sets its cap before the middlewares run and reads the body
  after them, so a caller they refuse is answered without the body being read, and a body over
  the cap isn't read. On a files route `PayloadValidationMiddleware` now checks only its
  `required_headers`: its `max_body_size_bytes` no longer refuses an upload the route's `files`
  allow, and its `require_json_body` no longer refuses the upload. On other routes only the
  payload check is given the body; the other built-ins never read it.
- **A files route's `input_model` checks the form (D28).** A text field that doesn't fit the
  model is a `422` before any job, and the files the request sent are let go. A field the model
  reads as a number or a bool is taken from its text (`"3"`, `"on"`). The steps get the checked
  model, with its defaults and without the fields it doesn't declare; 13.0.0 put the fields in
  the data as sent.
- **The API docs show a files route's form and refusals (D28, D30):** the `input_model`'s fields
  before the files, and the route's `400`, `413` and `415` (`UploadRefused`: `error`, `detail`,
  `status_code`) and `422`.

## Upgrading to 13.0.0

13.0.0 carries core 0.19.0's library, with decisions D47 (a raw answer needs the tooling rule)
and D48 (a refusal is a job), and the fixes for the .NET tutorial's second list (found on
12.0.0). It's a major because a model or a request that worked before can now fail, or get a
different answer:

- **A field the model can't be built without is required (D21, D24).** A constructor parameter
  without a default, a `required` member or `[JsonRequired]` makes a body without it `422`
  (`missing`, "Field required"), and an answer without it fails the job with a plain `500`.
  12.0.0 read it as its default, so an answer of another shape passed the `output_model`.
- **Mounting throws on a model System.Text.Json can't build (D21).** `MapLiveEndpoints` names the
  route and the model, where 12.0.0 failed the answer after the steps had run.
- **The steps get the checked model (D22)**, with its defaults and without the fields it doesn't
  declare, as Python's `model_dump()`. 12.0.0 handed them the body as sent.
- **The API docs list the `422` and the models' rules (D23):** `HTTPValidationError`, the
  `required` fields, and `[Range]`, `[MinLength]`, `[RegularExpression]`, ... as JSON Schema.
- **`?raw=1` is for tooling callers (D47, the tutorial's D27).** On a declared route, the raw
  answer (the job's data and traces, without the `output_model` check) now goes only to a caller
  the tooling rule lets in: by default one on this machine, or one with the engine API key.
  Anyone else gets the route's normal answer.
- **A refusal is a job (D48, the tutorial's D12).** A request a blueprint's middleware refuses
  is now a failed job `job-mw-...`, listed with the route's workflow's jobs, with its ID in
  `X-Job-ID` and in the audit listed first.
- **Stored jobs keep an entry's `headers` (D26).** With the jobs in SQLite (or any of the core's
  SQL stores), an `exceptions` entry's `headers` are sent again by a job answered from the store.
- **A timed-out activity answers the step's `504` (D25)**, whatever it throws once its token has
  fired; in 12.0.0 one that stopped on its token first failed with `TaskCanceledException` (500).
- **Read the jobs through `engine.StateStore` (D18)**, never with your own SQLite connection to
  the store's file. See [Secrets and the job store](#secrets-and-the-job-store).

See [A raw answer needs the tooling rule](../../core/conformance/decisions.md#d47-a-raw-answer-needs-the-tooling-rule)
and [A refusal is a job](../../core/conformance/decisions.md#d48-a-refusal-is-a-job).

## Upgrading to 12.0.0

12.0.0 carries core 0.18.0's library, with decision D46 (middlewares are the app's) and the
fixes for the .NET tutorial's open issues. It's a major because a blueprint or a request that
worked before can now fail to load, or get a different answer:

- **Loading throws (D8).** `LoadBlueprintFile` and `LoadBlueprintsFromDirectory` throw on a
  missing file or folder, a YAML mistake, a file without `workflow_name` or a blueprint the core
  refuses, where 11.0.0 skipped it without a word. A folder with one bad file adds none of its
  blueprints. See [Loading blueprints](#loading-blueprints).
- **Mounting throws on an unknown model (D5).** `MapLiveEndpoints` throws when a route's
  `input_model` or `output_model` names no model registered with `RegisterModel<T>(name)`.
- **The models check the body and the answer (D4).** A body that doesn't fit the `input_model`
  (its DataAnnotations, and its nested models') answers `422 {"detail": [...]}` before any job;
  an answer that doesn't fit the `output_model` fails the job with a plain `500`. Up to 11.0.0
  the models only described the routes. See [Models and time limits](#models-and-time-limits).
- **A body that isn't a JSON object is `400` (D6)** `MalformedJsonException`, before any job,
  unless its `Content-Type` names something other than JSON. 11.0.0 ran the job with no fields.
- **Middlewares guard every workflow's routes (D46, issues 14–16).** A blueprint's middleware
  applies where its `includes` and `excludes` say, whichever blueprint declares the route; two
  declarations set up differently are two middlewares; on a refusal, the middlewares listed
  before the one that refused run their after-response part; a post-request entry keeps to its
  `includes`. See [Middlewares](#middlewares).
- **JSON follows the app's options (D2).** The records your activities return, and the models'
  fields in `/openapi.json`, are written with the app's JSON options (by default camelCase) or
  `EngineOptions.JsonSerializerOptions`. 11.0.0 wrote an activity's records with their C# names.
- **The timeline uses Python's names (D3)**: `step_id`, `duration_ms`, `input`, `output`, ...,
  where 11.0.0 had `stepId`, `inputPayload`, ...
- **The global handler sends empty `details` (D7)** for an error no `exceptions` entry matched.
- **An activity's `CancellationToken` fires at its step's `timeout_seconds` (D10).** An activity
  that passes it on (`HttpClient`, `Task.Delay`) now stops with an `OperationCanceledException`
  where it ran on before.
- **YamlDotNet 18.1.2 (D1)**, up from 15.1.2, which fixes GHSA-r5w3-c3gf-w53h. An app that
  references YamlDotNet itself needs 18.1.2 or later.

What's new:

- Anchors, aliases and merge keys work across a blueprint file (D9), and engines loading at the
  same moment no longer share a YAML reader (D11).
- `EngineOptions.JwtSecret`, `ApiKeys`, `Environment` and
  `OctopusLiveEngine.SetCoreEnvironmentVariable` set what the core reads as its environment
  variables, which `Environment.SetEnvironmentVariable` doesn't reach on Linux and macOS (D13).
- `EngineOptions.StorePath`, a SQLite job store over the blueprints' `persistence:`, which keeps
  waits too (D17, D18). See [Secrets and the job store](#secrets-and-the-job-store).
- `EngineOptions.ApiDocs` sets the docs' title, version, description and contact (D19), and the
  docs list `202` for a route that can wait and the workflow's `result`, `signal` and `webhook`
  routes (D20). See [Answers and API docs](#answers-and-api-docs).

See [Middlewares are the app's](../../core/conformance/decisions.md#d46-middlewares-are-the-apps).

## Upgrading to 11.0.0

11.0.0 carries core 0.17.0's library, with decision D45: files on every SDK. It's a major because
a blueprint that loaded before can now answer differently, or not load:

- **A route with `files:` takes `multipart/form-data` (D45).** .NET ignored `files` and took JSON;
  now such a route refuses a JSON body (`415`), and an upload it can't take is answered before a job
  starts (`415`, `413` or `400`, with no `X-Job-ID`). The route's body may be as large as its files
  allow, above Kestrel's default limit. See [Files](#files).
- **A mistake in `files` fails the load**, naming the route and the file, with the messages Python
  gives: an unknown key, a size or `keep` that doesn't read, `max_count` without `multiple: true`, a
  name given twice or one the engine sets (`job_id`, `client_ip`, `client_host`, `_…`), or `files`
  on a route that isn't POST, PUT or PATCH.
- **`_uploads` is the engine's.** The engine lists the ids of a request's files in the data under
  `_uploads`; a `_uploads` a client sends is dropped, as `_injected_*` is.

What's new:

- `UploadedFiles.ReadBytes`, `GetPath` and `Discard` read and drop a file from its descriptor
  (`UploadedFile`); reading one that isn't kept any more throws `UploadGone` (a
  `KeyNotFoundException`, `StatusCode` 410), which isn't retried.
- A retried upload under the same `X-Job-ID` gets the first answer (D44), as on Python.
- `/openapi.json` shows such a route's form: each file as `format: binary`, with its types and size.

See [Files on every SDK](../../core/conformance/decisions.md#d45-files-on-every-sdk).

## Upgrading to 10.0.0

10.0.0 carries core 0.12.0's library, with decisions D36 to D39 and the tutorial's
fixes for issues 32, 33 and 37. What can break:

- **A step's catch-all `exceptions` entry answers (D36).** An entry with `exception: '*'` (or
  `exception`, `error`) on a step now answers that step's errors no named entry matched, before any
  middleware's entries and the global handler; it was never used. The order is: the step's named
  entries, the step's catch-all, the middlewares' named entries, their catch-all, the global handler.
  A catch-all is never matched as a name, and doesn't stop retries (D35 counts named entries only).
- **With a persistent store, a paused job resumes after a restart (D38).** A blueprint's
  `persistence:` store (SQLite, PostgreSQL, MySQL, SQL Server, Redis) keeps each job's wait in the
  store too (a table `octopus_waits`), so `POST signal/<job_id>` works after a restart, and a timeout
  that passed while the engine was down fires a few seconds after it starts. A wait is taken once
  however many engines share the store. A store you set in code keeps jobs but not their waits.

What's new:

- **A person's wait can declare `fields` (D37)**, checked before the wait is taken:
  `{"aproved": true}` answers `422 SignalDataInvalid` and the job keeps waiting for a signal that fits.

A timed-out activity is still abandoned on .NET (D39): it runs to its end after the step fails.
Give it its own deadline.

See [A step's catch-all](../../core/conformance/decisions.md#d36-a-steps-catch-all),
[What a signal must hold](../../core/conformance/decisions.md#d37-what-a-signal-must-hold),
[Waits kept with the jobs](../../core/conformance/decisions.md#d38-waits-kept-with-the-jobs) and
[A timed-out call is stopped where it can be](../../core/conformance/decisions.md#d39-a-timed-out-call-is-stopped-where-it-can-be).

## Upgrading to 9.0.0

9.0.0 carries core 0.11.0's library, with decisions D33, D34 and D35 and the tutorial's fixes. What
can break:

- **Middleware values reach activities only as `_injected_*` (D33).** What the bearer middleware's
  claims mapper returns (by default every claim) is in the data as `_injected_<name>` only:
  `data["sub"]` is now `data["_injected_sub"]`. The copies `InjectAuthContext` made without a
  mapper (`user_id`, else `sub`; `customer_tier`, `roles`, `email`) are gone. A bare name in the
  data is always what the client sent. The caller's user is new as `_injected_user_id`, beside
  `_injected_auth`, `_injected_client_id` and `_injected_roles`. The verified claims stay under
  `_auth_claims`.
- **More blueprints are refused when they load:** an operator no engine knows in a `condition` or
  `conditions` (it was false), and a `jump_to` naming no step of its flow (it was ignored).
- **An error mapped to a 4xx isn't retried (D35).** When an `exceptions` entry naming the error's
  type (the step's, then a middleware's; not a catch-all or the global handler) gives it a 4xx
  `code`, the attempt isn't retried. An entry without a `code` doesn't stop retries.
- **A failure's answer carries the `headers`** of the `exceptions` entry or global handler that
  mapped it, and a catch-all entry and the global handler record the error's own type, not `*`.
- **A `compensate` step's rollback (D34)** answers `error: "Compensated"` with its `reason` as
  `detail` (it was hidden), and its `status_code` (400–599) when it sets one. A compensation that
  fails marks the job `compensation_failed: true`. A stored `ROLLED_BACK` job is no longer read
  back as `FAILED`.
- **A loop step's failed item** fails the step with the item's own error, which the step's
  `exceptions` map as any step's (it was wrapped as "loop step '...' failed at item N"), and its
  `compensation` runs when a later step fails.
- **Masking:** a field a step masks is masked in every step's live events, and the step's own
  `mask_value` stays on its trace. A `masking:` block without a `mask_value` no longer resets the
  blueprint's to `********`.
- **A job's own webhook URL for a job that doesn't exist** answers `404 NotFound` and keeps
  nothing (it answered `202`).

What's new: the visualizer's rate-limit label shows the blueprint's limit ("Quota: 5 req/30s").

## Upgrading to 8.0.1

8.0.1 carries core 0.10.1's library, which fixes one D32 answer. 8.0.0 counted a token's claims,
which the bearer middleware copies into the data under their bare names, as part of the request, so a
retry with a refreshed token (a new `iat` and `exp`) was `422 JobIdReused`. Values middleware recorded
(under `_injected_<key>` or in `_auth_claims`) are now left out, and the retry gets the first answer. A
field the client sent still counts. A job a bearer caller started on 8.0.0 keeps the fingerprint it
was stored with, so retrying it after the upgrade is `422`: send a new ID.

## Upgrading to 8.0.0

8.0.0 carries core 0.10.0's library, which decides job IDs and repeats as decision D32 says (see
the blueprint reference's [Job IDs and repeats](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#job-ids-and-repeats)). What can break:

- **Tracing headers and `?job_id=` no longer name the job.** A job ID comes from `X-Job-ID`, else
  the body's `job_id`. Up to 7.0.0 `X-Request-ID` and `X-Correlation-ID` did too, so two requests
  sharing a trace got one job: the second got the first one's answer and nothing ran. Each now runs
  as a job of its own. A client that used one of them for its retries sends `X-Job-ID`.
- **A repeated job ID can be refused.** The same caller with the same request still gets the first
  answer. The same ID with a different request answers `422 JobIdReused`; from another caller, or
  on another workflow or route, `409 JobIdInUse`; while the job runs, `409 JobInProgress`. A
  refusal is `{error, detail, status_code, job_id, status: null}` with the ID in `X-Job-ID` and no
  `X-Execution-Status`; nothing runs and nothing is saved. `/initiate` answers it the same way.
  Query values are part of the request, so a repeat that adds or drops one (`?raw=1` included) is
  `422`.
- **A failed or rolled-back job replays its failure.** Up to 7.0.0 the same ID ran it again. Send a
  new ID to try again.
- **Repeats are found in the store after a restart**, and a new run never overwrites a stored job:
  the routes no longer save over a replayed or refused job. A job stored by 7.0.0 or before doesn't
  record who sent it, so its ID is now `409 JobIdInUse`.
- **From code**, `ExecuteSyncAsync` and `InitiateAsync` with a `job_id` follow the same rules, as
  one trusted caller. `ExecuteSyncAsync`'s refusal throws `OctopusCoreException` with `Kind`
  `JobIdReused`, `JobIdInUse` or `JobInProgress`, and an unsaved `State` whose `ErrorCode` is the
  code; `InitiateAsync`'s message starts with the type (`"JobIdReused: ..."`).
- **A request your middleware refuses** no longer stores a failed job over the one its `X-Job-ID`
  names.

What's new:

- The job keeps who sent it and a SHA-256 of the request, under `_job_origin` in its data. Answers
  and the visualizer leave it out; activities see it, as they see `_auth_claims`.
- A wait with `input` keeps `_auth_claims` and `_job_origin`, so the job's starter can still look
  it up at `result/{job_id}` once it has run on (7.0.0 refused them).
- The visualizer draws `jump_to` (and the index jumps) as a dashed edge to the target, lit when the
  job took it.

## Upgrading to 7.0.0

7.0.0 carries core 0.9.0's library, which implements decision D24, waiting for a signal (see
the blueprint reference's
[Waiting for a signal](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#waiting-for-a-signal)).
What can break:

- **A request that reaches an `await_signal` step answers `202 Accepted`**, on `/execute` and
  on declared routes (it answered the route's code, `200`, with the data so far). The answer has
  `Location` and `{job_id, status, waiting_for, expires_at, status_url}`, plus `output` when the
  route returned something before the wait. Look the job up at `status_url`
  (`GET .../result/{job_id}`).
- **The long form of `await_signal`** (a map) waits, and is checked: an unknown key, a webhook
  wait without `verify`, or a key of the other kind of wait is refused. 6.0.0 loaded it and ran
  past the wait without stopping.
- **A condition or branches on a wait step are refused at load** (`condition`, `conditions`,
  `then_steps`, `else_steps`, `branching_step`): they were ignored, as the job pauses first and
  resumes at the next step. Put the wait in a branch.

What's new:

- **`POST .../signal/{job_id}`**: a person's signal (`?signal=` or the body's `signal`; the body
  is its data). The job resumes inside the request. It needs the engine API key, or one of the
  wait's `roles` when it has them (a middleware registered in code records them in
  `context.Items["roles"]`); without an engine key, a caller from another machine gets `401`
  unless `EngineOptions.ToolingAuthorizer` lets it in. Self-approval is refused unless
  `allow_self`.
- **Webhook signals**: `source: webhook` with `verify` (`hmac_sha256` or `api_key`), `events`,
  `event_field` and `correlate`, on `POST .../webhook/{name}` and `.../webhook/{name}/{job_id}`.
  The secret is read from the process environment (`secret_env`) on each request; on Linux and
  macOS, `Environment.SetEnvironmentVariable` doesn't reach the core, so set it before the
  process starts. Early deliveries are kept until the job reaches the wait; duplicates answer
  `already_received`. A blueprint's auth middleware also runs on these routes: exclude them
  (`excludes: ["/api/v1.0.0/<workflow>/webhook/*"]`) for a provider that can't send your token.
- **`GET .../result/{job_id}`**: `202` while the job waits, then what its request would have
  answered.
- **`engine.SignalAsync(jobId, name, data, by)`** sends a signal from code (no HTTP, no access
  check) and returns the job's state once it has run on.
- **The visualizer exports its picture** as PNG, SVG or PDF (see [the visualizer](#the-visualizer)
  above), and a failed job's end shows the code it answered (6.0.0 could show `0`). Both came
  after the 6.0.0 package was built.

## Upgrading to 6.0.0

6.0.0 carries core 0.8.0's library. What can break (decision D31):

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

  The package on nuget.org was built before the core refused D24's long form
  of `await_signal` (a map or a list), so 6.0.0 loads it and runs past the
  wait without stopping. 7.0.0 waits.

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
  role check: set `context.Items["roles"]` to a list of names.

See the blueprint reference's
[Roles](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#roles).

## Upgrading to 5.0.0

5.0.0 carries core 0.7.0's library. What can break:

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
- **`MiddlewareConfig.ApiKeys` and `ValidKeys` are `object?`**, a list or a
  map from a name to a key; they were `List<string>?`. Code that sets them
  to a list still compiles; code that reads them as a list needs a cast.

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
  `engine.RegisterCustomMiddleware("SessionAuth", factory, auth: true,
  credential: "a session cookie")`. It sets `context.Items["auth"]` (and
  `client_id` or `user_id`) for the caller it accepts, and lets a request
  without its credential on.

See the blueprint reference's [Who called, and
how](https://github.com/martinkatamba/octopus_live_engine/blob/main/docs/blueprint-reference.md#who-called-and-how).

Also: `WorkflowBlueprint.Auth` is new. The audit's `user_id` is the
caller's: the token's `user_id` claim, else `sub`, as before, and null for
an API key.

## Upgrading to 4.0.0

4.0.0 carries core 0.6.0's library. (3.0.1 and 3.1.0 were never published;
their changes are here.) What can break:

- **`POST /initiate` answers `202 Accepted`**, with the same body. Up to
  3.0.0 it answered `200`. A client that checks for `200` must accept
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
  `ExecutionState.StatusCode` (and `WorkflowStep.StatusCode` holds a settle
  step's) and in the SQL store's new `status_code` column, added to an
  existing database: a declared route's code or its settle step's, a
  failure's code, or `202` for `/initiate`. A repeated `job_id` answers with
  the first request's code. The job lists report it, and `settled_by`, the
  step that settled the job.
- **Background compensations are recorded in the stored job** (decision
  D4). With `compensation_mode: async`, each compensation's
  `<step>.compensation` trace in the stored job goes from `DISPATCHED` to
  `COMPENSATED` with its output, or `FAILED` with the error, when it
  finishes, and its output is merged into the stored job's data, masked.
- **A security fix** (decision D27): the `?raw=1` answer of `/execute` and of
  a declared route leaves `_injected_*` and `_auth_claims` out of its steps'
  traces too. In 3.0.0 its `data` left them out, but each step's
  `input_payload` still had them, the token's claims included.
- **Each compensation leaves a trace**, `<step>.compensation`, in the order
  they ran, with the status `COMPENSATED`, `FAILED`, `SKIPPED` or
  `DISPATCHED`. A rolled-back job's traces include them, so code that counts
  a job's traces sees more.
- **The visualizer:**
  - The step inspector says whether a step's compensation ran in the job,
    and the banner counts the compensations that ran, or says "NO
    COMPENSATION RAN".
  - A `settle` step ends at an end node of its own, labelled with its code
    (its `status_code`, else the route's), instead of leading on to the next
    step.
  - The jobs list shows a job's state and its HTTP code in separate
    columns, with a filter for each.

## Upgrading to 3.0.0

3.0.0 carries core 0.4.0's library.

- **A job started over HTTP without a `job_id`** gets `job_` and a random
  UUID (decision D16), as the core and the other SDKs make them. Up to
  2.1.0 it was `job_<milliseconds>_<8 hex digits>`. Job IDs are opaque:
  don't parse them. A `job_id` you send is still used.
- **A background step (`async: true`) without `input`** gets a masked field
  deeper in the data (`profile.password`) masked, as the stored job shows
  it (decision D25). Up to 2.1.0 only top-level masked fields were left
  out. A field listed in the step's `input` is sent as it is, masked or
  not.
- **A job started by `POST /initiate` records its route, method and
  client**, as a declared route's job does (decision D26). Up to 2.1.0
  they were empty. From code,
  `engine.InitiateFromAsync(workflow, route, method, payload)` does the same.
- **A client can't send what auth middleware sets** (security fix), on
  `/execute`, `/initiate` and declared routes, as in the other SDKs. Up to
  2.1.0 the authenticated user already won, but `_injected_*` and
  `_auth_claims` sent in the request reached the activities, so an activity
  that trusted them could be fooled. Now they're dropped, and each injected
  value is also set as `_injected_<key>`, with the token's claims as
  `_auth_claims`. The `/execute` answer, and a declared route's when it
  falls back to the job data, leave those keys out.
- **The engine's API key is read from the `X-API-Key` header only.** Up to
  2.1.0 `?api_key=` worked too, on every route and the tooling; URLs end up
  in logs and browser history, so it's now refused (401) unless you opt in
  with `new EngineOptions { AllowApiKeyInQuery = true }`, as in the other
  SDKs. A blueprint's `ApiKeyAuthMiddleware` already read only its header.
- Also fixed: a middleware listed by bare name (`- CorrelationIdMiddleware`)
  loads, as blueprint-reference shows. Up to 2.1.0 the app stopped at load
  with "Exception during deserialization".

## Upgrading from 1.x

2.0 drops the SDK's own .NET engine: every workflow runs on the core, as it
already did by default in 1.x. Gone with it:

- the `engine:` and `asyncDispatcher:` constructor arguments,
  `OCTOPUS_LIVE_ENGINE` and `EngineName`;
- `SetAsyncDispatcher` and `TemporalAsyncActivityDispatcher` (the core runs
  Temporal itself), and `StartWorkerAsync`'s executor argument;
- `PipelineManager`, `VisualizerService` and the services behind them; use
  `engine.Workflows` and `engine.CompileX6DiagramAsync`;
- `MapOctopusLiveEndpoints`; use `app.MapLiveEndpoints(engine)`.

## Licences

MIT. The core's library includes Rust crates under their own licences; their
notices are in `THIRD_PARTY_LICENSES.txt` in the package.
