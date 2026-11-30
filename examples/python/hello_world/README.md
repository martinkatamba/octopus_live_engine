# Hello world (Python)

The smallest useful OCTOPUS Live Engine service: one HTTP route whose steps are
declared in YAML and run in your process, with a branch, an error mapped to a
400, and the visualizer to watch it run.

```text
POST /api/v1/hello  {"name": "ada"}               → 200 {"message": "Hello, Ada!"}
POST /api/v1/hello  {"name": "ada", "vip": true}  → 200 {"message": "Welcome back, Ada! Your usual table is ready."}
POST /api/v1/hello  {}                            → 400 {"detail": "Tell us your name: send {\"name\": \"...\"}"}
```

## Run it

Python 3.11 or later.

```sh
pip install octopus-live-wire
python server.py
```

The server listens on port 8001 (`PORT` changes it).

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
- [`server.py`](server.py), the **activities**. Each step's `activity` names a
  Python function registered with `@engine.activity(...)`. A function takes a
  dict (the job's data so far) and returns a dict, which is merged into the
  job's data for the steps after it.

```python
from octopus_live import OctopusLiveEngine

engine = OctopusLiveEngine()

@engine.activity("CheckName")
def check_name(payload):
    name = str(payload.get("name") or "").strip()
    if not name:
        raise ValueError("name is required")
    return {"name": name.title()}

# ... Greeting, VipGreeting and Reply ...

engine.load_blueprint_file("hello_world.yaml")
app = engine.get_fastapi_app(title="Hello world")   # a FastAPI app: run it with uvicorn
```

The app also serves interactive API docs at `/docs`.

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
machine by default. The [package README](../../../python/README.md#who-can-see-the-visualizer)
explains how to open them up, or protect them with an API key.

## Test it

```sh
pip install pytest httpx
pytest test_hello_world.py
```

## Next

- The same example in [.NET](../../dotnet/hello_world), [Rust](../../rust/hello_world),
  [Go](../../go/hello_world) and [Java](../../java/hello_world): one blueprint,
  five SDKs.
- Bigger examples in this folder: [todo_api](../todo_api) (a CRUD API),
  [order_fulfillment_api](../order_fulfillment_api) (a loop over the order's
  items, and routing by order value) and [auth_portal_api](../auth_portal_api)
  (bearer-token, IP allow-list, rate-limit and validation middlewares).
