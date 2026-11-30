# Hello world (.NET)

The smallest useful OCTOPUS Live Engine service: one HTTP route whose steps are
declared in YAML and run in your process, with a branch, an error mapped to a
400, and the visualizer to watch it run.

```text
POST /api/v1/hello  {"name": "ada"}               → 200 {"message": "Hello, Ada!"}
POST /api/v1/hello  {"name": "ada", "vip": true}  → 200 {"message": "Welcome back, Ada! Your usual table is ready."}
POST /api/v1/hello  {}                            → 400 {"detail": "Tell us your name: send {\"name\": \"...\"}", ...}
```

## Run it

.NET 8 or later.

```sh
dotnet run
```

The project references the [`OctopusLiveWire`](https://www.nuget.org/packages/OctopusLiveWire)
package, which carries the engine's native core for Linux, macOS and Windows
(x64, and arm64 on Linux and macOS). The server listens on port 8001 (`PORT`
changes it).

> With `OctopusLiveWire` 2.0.0, the last call answers 500 instead of 400:
> 2.0.0 matches an `exceptions` entry by the exception's type name only. The
> next release also matches the message, as the other SDKs do.

## Call it

```sh
curl -X POST localhost:8001/api/v1/hello -H 'Content-Type: application/json' -d '{"name": "ada"}'
curl -X POST localhost:8001/api/v1/hello -H 'Content-Type: application/json' -d '{"name": "ada", "vip": true}'
curl -i -X POST localhost:8001/api/v1/hello -H 'Content-Type: application/json' -d '{}'
```

Each response carries its job's ID in the `X-Job-ID` header.

## How it works

There are two files:

- [`hello_world.yaml`](hello_world.yaml), the **blueprint**. It declares the
  route and its steps. `step_check_name` runs first. `step_pick_greeting` is a
  condition: when `vip` is true, the `then_steps` run, otherwise the
  `else_steps`. `step_reply` is marked `is_output: true`, so its output is the
  response. The `exceptions` entry on `step_check_name` turns an error whose
  message contains "name is required" into a 400 with a friendlier message.
- [`Program.cs`](Program.cs), the **activities**. Each step's `activity` names a
  function registered with `engine.RegisterActivity(...)`. A function takes a
  dictionary (the job's data so far) and returns one, which is merged into the
  job's data for the steps after it.

```csharp
using Octopus.LiveEngine;
using Octopus.LiveEngine.Adapters.Inbound;

var app = WebApplication.CreateBuilder(args).Build();
var engine = new OctopusLiveEngine();

engine.RegisterActivity("CheckName", input =>
{
    var name = input.GetValueOrDefault("name")?.ToString()?.Trim();
    if (string.IsNullOrEmpty(name))
        throw new ArgumentException("name is required");
    return new Dictionary<string, object> { ["name"] = name };
});

// ... Greeting, VipGreeting and Reply ...

engine.LoadBlueprintFile("hello_world.yaml");
app.MapLiveEndpoints(engine);   // your routes, the visualizer and the job history
app.Run();
```

The app also serves its OpenAPI document and API docs at `/docs`.

## Watch it in the visualizer

Open <http://localhost:8001/visualizer?domain=hello_world>.

**The blueprint.** Before any call, the visualizer draws the route: each step,
the condition's two branches, and where the response comes from.

![The hello_world route in the visualizer](screenshots/01_blueprint.png)

**A job.** Paste a job ID from `X-Job-ID` into the search box (or open
`/visualizer?domain=hello_world&job_id=<id>`). The path the job took is lit up.
Here a VIP request took the `then` branch, and the `else` branch stayed dark.

![A VIP job's path through the route](screenshots/02_vip_job.png)

**A failed job, and the step inspector.** Click any step to see its input,
output, status and errors. Here the request had no name, so
`step_check_name` failed, and the job ended in the 400 that its `exceptions`
entry maps the error to.

![A failed job with the step inspector open](screenshots/03_failed_job.png)

**Job history.** *Jobs* lists recent jobs, with their status and duration.

![The job history](screenshots/04_jobs.png)

The visualizer, job history and API docs answer only requests from the same
machine by default, or require the engine's API key when it has one
(`new OctopusLiveEngine(apiKey)`). `EngineOptions.Tooling` changes that.

## Build against this repository

To try changes to the SDK itself, build the native core and point the example
at the source instead of the package:

```sh
(cd ../../../core && cargo build --release -p octopus-live-ffi)
OCTOPUS_CORE_LIB=$PWD/../../../core/target/release/liboctopus_ffi.dylib \
  dotnet run -p:OctopusFromSource=true      # .so on Linux, .dll on Windows
```

## Next

- The same example in [Python](../../python/hello_world), [Rust](../../rust/hello_world),
  [Go](../../go/hello_world) and [Java](../../java/hello_world): one blueprint,
  five SDKs.
- Bigger examples in this folder: [todo_api](../todo_api) (a CRUD API),
  [order_fulfillment_api](../order_fulfillment_api) and
  [auth_portal_api](../auth_portal_api) (bearer-token, IP allow-list,
  rate-limit and validation middlewares).
