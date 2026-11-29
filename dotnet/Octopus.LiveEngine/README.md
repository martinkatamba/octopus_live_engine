# OctopusLiveWire

The .NET SDK of the OCTOPUS Live Engine. It runs YAML workflow blueprints behind
ASP.NET Core minimal APIs, with middlewares, sagas, retries, async steps and a
live visualizer.

```
dotnet add package OctopusLiveWire
```

The namespace is `Octopus.LiveEngine`.

## A route in a few lines

`hello.yaml`:

```yaml
workflow_name: hello
version: "1.0.0"
api:
  - route: /api/v1/hello
    method: POST
    steps:
      - id: step_greet
        activity: Greet
        is_output: true
```

`Program.cs`:

```csharp
using Octopus.LiveEngine;
using Octopus.LiveEngine.Adapters.Inbound;

var app = WebApplication.CreateBuilder(args).Build();
var engine = new OctopusLiveEngine();

engine.RegisterActivity("Greet", input =>
    new Dictionary<string, object> { ["greeting"] = $"hello {input["name"]}" });

engine.LoadBlueprintFile("hello.yaml");
app.MapLiveEndpoints(engine);
app.Run();
```

`POST /api/v1/hello` with `{"name": "ada"}` answers `{"greeting": "hello ada"}`.
The visualizer is at `/visualizer?domain=hello`; it and the other tooling routes
answer this machine only, unless `EngineOptions` says otherwise.

## The core

The workflows run on the OCTOPUS core, a Rust library shared with the other
SDKs. The package carries it for linux-x64, linux-arm64, osx-x64, osx-arm64 and
win-x64; on any other platform, point `OCTOPUS_CORE_LIB` at a build of
`core/crates/octopus-ffi`, or `new OctopusLiveEngine()` throws.

## Stores

A blueprint's `persistence:` block picks where jobs are kept: in memory,
SQLite, PostgreSQL, MySQL, SQL Server or Redis. Or keep them in your own
`IStateStore` with `engine.SetStateStore(store)`; a blueprint's `persistence:`
store then doesn't replace it. The core calls your store from its own threads.

`mode: hybrid` blueprints send their async steps to Temporal
(`persistence.temporal`). The core runs the worker when the routes are mounted,
or when you call `StartWorkerAsync`.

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
