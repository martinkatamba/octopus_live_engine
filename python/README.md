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

### Without HTTP

`execute_sync` runs a workflow's top-level `steps` in the request, and
`start_server` serves every workflow, each under `/api/v1.0.0/<workflow>`:
`POST /execute` runs it in the request, and `POST /initiate` returns a job ID
and runs it in the background.

```python
result = await engine.execute_sync("order_tax_pipeline", {"amount": 200.0})
print(result.data)

engine.start_server(port=8001)
```

## Who can see the visualizer

The visualizer, the job history, each job's status, timeline, live stream and diagram, and the API docs (`/docs`, `/openapi.json`, `/redoc`) show your requests' data. By default they answer only requests from the same machine; others get 403. With an API key (`create_api_app(api_key=...)`), they require the key instead, from anywhere. `/health`, `/execute`, `/initiate` and your declared routes are not affected.

```python
engine = OctopusLiveEngine(
    tooling="api_key",                 # "local" (default), "api_key", "open" or "disabled" (404)
    tooling_authorizer=None,           # or a function(request) -> bool (may be async); it decides instead
    trusted_proxies=["10.0.0.0/8"],    # proxies whose X-Forwarded-For names the client
)
```

Behind a reverse proxy, list it in `trusted_proxies`. Otherwise every request comes from the proxy's address: with the proxy on the same machine, everyone counts as local. `X-Forwarded-For` and `X-Real-IP` count only from a trusted proxy.

The blueprint format, middlewares and visualizer are documented in the [OCTOPUS Live Engine repository](https://github.com/martinkatamba/octopus_live_engine).

## Licence

MIT; see `LICENSE`.
