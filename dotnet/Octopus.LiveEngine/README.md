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

## The core

The workflows run on the OCTOPUS core, a Rust library shared with the other
SDKs. The package carries it for linux-x64, linux-arm64, osx-x64, osx-arm64 and
win-x64; on any other platform, point `OCTOPUS_CORE_LIB` at a build of
`core/crates/octopus-ffi` (0.5.0, as 3.1.0 carries; 3.0.0 and later need at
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

## Upgrading to 3.1.0

3.1.0 carries core 0.5.0's library. No API change. (3.0.1 was never
published; its fix is here.)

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
  - A `settle` step ends at an end node of its own, labelled with the
    route's code, instead of leading on to the next step.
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
