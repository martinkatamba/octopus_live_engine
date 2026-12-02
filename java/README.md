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
    <version>1.0.0</version>
</dependency>
```

Or with Gradle: `implementation("io.github.martinkatamba:octopus-live-wire:1.0.0")`.

The same 1.0.0 was first published as `octopus-live-engine`; that name now
points Maven to this one. The package is `io.octopus.live` under either name.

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

### Without HTTP

`executeSync` runs a workflow's top-level `steps` in the request. The server
also serves every workflow under `/api/v1.0.0/<workflow>`: `POST /execute`
runs it in the request, and `POST /initiate` returns a job ID and runs it in
the background; follow it with `/status/<job_id>` or `/timeline/<job_id>`.
The Java SDK has no live stream (`/stream/<job_id>`) yet.

```java
ExecutionState state = engine.executeSync("order_tax_pipeline", Map.of("amount", 200.0));
System.out.println(state.getStatus() + " " + state.getData());
```

A `job_id` the client sends is used as the job's ID; leave it out and one is
generated.

## Keep jobs in a database

Jobs are kept in memory. A `persistence` block in the blueprint keeps them in a
database instead:

```yaml
persistence:
  store: postgres          # or mysql, sqlserver, redis
  dsn: "postgres://user:password@localhost:5432/octopus"
```

The tables are created when the engine starts. The Java SDK has no SQLite store
yet: `store: sqlite` keeps jobs in memory.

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

The blueprint format, middlewares and visualizer are documented in the [OCTOPUS Live Engine repository](https://github.com/martinkatamba/octopus_live_engine).

## Licence

MIT; see [LICENSE](https://github.com/martinkatamba/octopus_live_engine/blob/main/LICENSE).
