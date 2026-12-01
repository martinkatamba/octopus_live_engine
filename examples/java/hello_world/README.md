# Hello world (Java)

The smallest useful OCTOPUS Live Engine service: one HTTP route whose steps are
declared in YAML and run in your process, with a branch, an error mapped to a
400, and the visualizer to watch it run.

```text
POST /api/v1/hello  {"name": "ada"}               → 200 {"message": "Hello, Ada!"}
POST /api/v1/hello  {"name": "ada", "vip": true}  → 200 {"message": "Welcome back, Ada! Your usual table is ready."}
POST /api/v1/hello  {}                            → 400 {"detail": "Tell us your name: send {\"name\": \"...\"}", ...}
```

## Run it

Java 17 or later, and Maven. The Java SDK isn't on Maven Central yet, so
install it from this repository first, once:

```sh
(cd ../../../java && mvn -q -DskipTests install)
mvn -q compile exec:java
```

The server listens on port 8001 (`PORT` changes it). Run it from this folder:
it loads every blueprint in the current directory.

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
- [`HelloWorld.java`](src/main/java/hello/HelloWorld.java), the **activities**.
  Each step's `activity` names a function registered with
  `engine.registerActivity(...)`. A function takes a map (the job's data so
  far) and returns one, which is merged into the job's data for the steps
  after it.

```java
LiveEngine engine = new LiveEngine();

engine.registerActivity("CheckName", input -> {
    String name = String.valueOf(input.getOrDefault("name", "")).trim();
    if (name.isEmpty()) throw new IllegalArgumentException("name is required");
    return Map.of("name", name);
});

// ... Greeting, VipGreeting and Reply ...

engine.loadBlueprintsFromDirectory(".");
engine.startServer(8001);   // your routes, the visualizer and the job history
```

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
`step_check_name` failed and the route answered 400.

![A failed job with the step inspector open](screenshots/03_failed_job.png)

**Job history.** *Jobs* lists recent jobs, with their status and duration.

![The job history](screenshots/04_jobs.png)

The visualizer, job history and API docs answer only requests from the same
machine by default, or require the engine's API key when it has one
(`new LiveEngine(apiKey)`).

## Next

- The same example in [Python](../../python/hello_world), [.NET](../../dotnet/hello_world),
  [Rust](../../rust/hello_world) and [Go](../../go/hello_world): one blueprint,
  five SDKs.
- Bigger examples in this folder: [todo_api](../todo_api) (a CRUD API),
  [order_fulfillment_api](../order_fulfillment_api) and
  [customer_auth_portal](../customer_auth_portal) (middlewares).
