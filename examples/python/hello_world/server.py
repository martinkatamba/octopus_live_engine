"""Hello world for the OCTOPUS Live Engine.

    pip install octopus-live-wire
    python server.py

Then call it, and open the visualizer:

    curl -X POST localhost:8001/api/v1/hello -H 'Content-Type: application/json' -d '{"name": "Ada"}'
    open http://localhost:8001/visualizer?domain=hello_world
"""

import os

from octopus_live import OctopusLiveEngine

engine = OctopusLiveEngine()


# Activities are plain functions: a dict in, a dict out. The blueprint
# (hello_world.yaml) names them and decides the order they run in. What each
# returns is merged into the job's data, so later steps see it.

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


engine.load_blueprint_file(os.path.join(os.path.dirname(os.path.abspath(__file__)), "hello_world.yaml"))

# The FastAPI app: your declared routes, plus the visualizer and job history.
app = engine.get_fastapi_app(title="Hello world", version="1.0.0")

if __name__ == "__main__":
    import uvicorn

    uvicorn.run(app, host="127.0.0.1", port=int(os.environ.get("PORT", "8001")))
