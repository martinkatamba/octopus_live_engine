# OCTOPUS Live Engine (Go)

Runs OCTOPUS YAML workflow blueprints inside your process, behind a Gin router: no Temporal server, worker or queue. It suits request-reply APIs that answer from memory, such as fraud scoring, tax and pricing, or login flows.

- Steps with conditions, loops, jumps, retries, timeouts and saga compensation.
- Declarative middlewares: API key, HS256 JWT, IP allow-list, rate limit, payload validation, caching and audit.
- An interactive visualizer at `/visualizer`, and live events per job at `/stream/<job_id>`.
- Jobs in memory, or in Redis, Postgres, MySQL or SQL Server.

## Install

```sh
go get github.com/martinkatamba/octopus_live_engine/go@latest
```

Go 1.26 or later. Import `github.com/martinkatamba/octopus_live_engine/go/pkg/octopus_live`.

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

### Without HTTP

`ExecuteSync` runs a workflow's top-level `steps` in the request. The router
also serves every workflow under `/api/v1.0.0/<workflow>`: `POST /execute` runs
it in the request, and `POST /initiate` returns a job ID and runs it in the
background.

```go
state, err := engine.ExecuteSync(ctx, "order_tax_pipeline", map[string]interface{}{"amount": 200.0})
fmt.Println(state.Status, state.Data)
```

The engine generates every job ID. A `job_id` the client sends is ignored
unless `AllowClientJobIDs` is set (see below), so use the one in the response.

## Keep jobs in a database

Jobs are kept in memory, up to 1000. A `persistence` block in the blueprint
keeps them in a database instead:

```yaml
persistence:
  store: postgres          # or mysql, sqlserver, redis
  dsn: "postgres://user:password@localhost:5432/octopus"
```

The tables are created when the engine starts. The Go SDK has no SQLite store
yet: `store: sqlite` keeps jobs in memory.

## Who can see the visualizer

The visualizer, the job history, each job's status, timeline, live stream and diagram, and the API docs show your requests' data. By default they answer only requests from the same machine; others get 403. With an API key (`octopus_live.NewLiveEngine("<key>")`), they require it in the `X-API-Key` header instead, from anywhere. `/health`, `/execute`, `/initiate` and your declared routes are not affected by this rule.

```go
import "github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"

engine.SetOptions(models.EngineOptions{
    Tooling:           models.ToolingAPIKey,   // ToolingLocalOnly (default), ToolingAPIKey, ToolingOpen or ToolingDisabled
    TrustedProxies:    []string{"10.0.0.0/8"}, // proxies whose X-Forwarded-For names the client
    AllowClientJobIDs: false,                  // true: use the job_id the client sends
})
```

`engine.SetToolingAuthorizer(func(c *gin.Context) bool { ... })` decides
instead, per request.

Behind a reverse proxy, list it in `TrustedProxies`. Otherwise every request comes from the proxy's address: with the proxy on the same machine, everyone counts as local.

The blueprint format, middlewares and visualizer are documented in the [OCTOPUS Live Engine repository](https://github.com/martinkatamba/octopus_live_engine).

## Licence

MIT; see `LICENSE`.
