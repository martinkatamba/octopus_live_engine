#!/usr/bin/env python3
"""Runs the conformance cases on the Python SDK and prints the results as JSON.

    run.py [CASES_DIR] [--engine python|core]

With `--engine python` (the default) the SDK runs its own engine and reports
as "python". With `--engine core` it runs on octopus-core (the `octopus_core`
binding must be installed) and reports as "python-core", which checks the
binding and the SDK's routes as well as the core. Requests go to the SDK's
FastAPI app in this process (httpx's ASGI transport)."""

import asyncio
import json
import os
import time
import sys
from pathlib import Path

ENGINE_SRC = Path(__file__).resolve().parents[4] / "python" / "src"
sys.path.insert(0, str(ENGINE_SRC))

from octopus_live.engine import OctopusLiveEngine  # noqa: E402
from octopus_live import file_bytes  # noqa: E402


def scripted(name, script, calls, sequence):
    def activity(payload):
        n = calls.get(name, 0)
        calls[name] = n + 1
        sequence.append(name)
        entry = script[min(n, len(script) - 1)]
        if entry.get("delay_ms"):
            time.sleep(entry["delay_ms"] / 1000)
        if "fail" in entry:
            raise typed_error(entry)
        out = {key: payload.get(src) for key, src in entry.get("echo", {}).items()}
        # D43, D45: the bytes of the file whose descriptor is in `src`, as text.
        for key, src in entry.get("read_file", {}).items():
            out[key] = file_bytes(payload.get(src)).decode("utf-8")
        out.update(entry.get("return", {}))
        return out
    return activity


def typed_error(entry):
    """The script's failure. With error_type, an exception of that class whose
    base classes are error_bases, most specific first (D14)."""
    if "error_type" not in entry:
        return RuntimeError(entry["fail"])
    parent = Exception
    for name in reversed(entry.get("error_bases", [])):
        parent = type(name, (parent,), {})
    return type(entry["error_type"], (parent,), {})(entry["fail"])


def diagram(engine, workflow):
    """The visualizer graph with nothing named: {"nodes": [node ids]}."""
    d = engine.compile_x6_diagram(workflow)
    return {"nodes": [n.get("id") for n in d.get("nodes", [])]}


async def collect_events(engine, job_id, events):
    async for ev in engine.stream_events(job_id):
        events.append({"event": ev.get("event"), "data": ev.get("data")})


ASYNC_WAIT_SECONDS = 5.0


def dump(st):
    out = st.model_dump(mode="json") if hasattr(st, "model_dump") else json.loads(json.dumps(st, default=vars))
    # The real output for a declared route's response is never part of the
    # serialized state (decision D5), as in the Go and Rust engines.
    out.pop("route_output", None)
    return out


async def stored_state(engine, job_id, wait_async):
    """The job as the state store holds it; with wait_async, once no step is still ASYNC_DISPATCHED."""
    deadline = asyncio.get_running_loop().time() + ASYNC_WAIT_SECONDS
    while True:
        try:
            st = dump(await engine.get_execution_state(job_id))
        except Exception:  # noqa: BLE001
            st = None
        pending = st and any(t.get("status") == "ASYNC_DISPATCHED" for t in st.get("traces") or [])
        if not wait_async or not pending or asyncio.get_running_loop().time() > deadline:
            return st
        await asyncio.sleep(0.02)


ENGINE = "python"


def new_engine(case_dir, case, calls, sequence, store=None):
    engine = OctopusLiveEngine(engine=ENGINE, state_store=store) if store is not None else OctopusLiveEngine(engine=ENGINE)
    if engine.engine_backend != ENGINE:
        raise SystemExit(f"asked for the {ENGINE} engine, got {engine.engine_backend}: is octopus_core installed?")
    engine.load_blueprint_file(str(case_dir / "blueprint.yaml"))
    for name, script in case["activities"].items():
        engine.register_activity(name, scripted(name, script, calls, sequence))
    return engine


class HttpHost:
    """The SDK's FastAPI app for an engine, made at the first request (the
    routes are mounted from the loaded blueprints)."""

    def __init__(self, engine, api_key):
        self.engine, self.api_key, self.client = engine, api_key, None

    async def send(self, template, job_id):
        """Sends a case's request; returns {status, headers, body}."""
        import httpx

        if self.client is None:
            app = self.engine.create_api_app(api_key=self.api_key)
            self.client = httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://127.0.0.1")
        req = with_job_id(template, job_id)
        headers = {k: text(v) for k, v in (req.get("headers") or {}).items()}
        content = None
        if "raw_body" in req:
            content = req["raw_body"].encode("utf-8")
        elif "body" in req:
            content = json.dumps(req["body"]).encode("utf-8")
            if not any(k.lower() == "content-type" for k in headers):
                headers["Content-Type"] = "application/json"
        params = {k: text(v) for k, v in (req.get("query") or {}).items()}
        resp = await self.client.request(
            (req.get("method") or "GET").upper(), req.get("path") or "/", params=params, headers=headers, content=content
        )
        body = None
        if resp.content:
            try:
                body = resp.json()
            except ValueError:
                body = resp.text
        return {"status": resp.status_code, "headers": dict(resp.headers.items()), "body": body}

    async def close(self):
        if self.client is not None:
            await self.client.aclose()


def text(v):
    return v if isinstance(v, str) else json.dumps(v)


def with_job_id(node, job_id):
    """`{job_id}` replaced in every string."""
    if isinstance(node, dict):
        return {k: with_job_id(v, job_id) for k, v in node.items()}
    if isinstance(node, list):
        return [with_job_id(v, job_id) for v in node]
    if isinstance(node, str):
        return node.replace("{job_id}", job_id)
    return node


def answered_job(http):
    """The job an answer names in X-Job-ID."""
    return next((v for k, v in http["headers"].items() if k.lower() == "x-job-id"), "")


async def settled_state(engine, job_id):
    """The job once it is no longer AWAITING_SIGNAL, waiting up to 5 s."""
    deadline = asyncio.get_running_loop().time() + ASYNC_WAIT_SECONDS
    while True:
        st = await stored_state(engine, job_id, False)
        if not st or st.get("status") != "AWAITING_SIGNAL" or asyncio.get_running_loop().time() > deadline:
            return st
        await asyncio.sleep(0.02)


class Live:
    """The run's engine and HTTP host, which a `restart` replaces."""

    def __init__(self, case_dir, case, calls, sequence, store):
        self.case_dir, self.case, self.calls, self.sequence, self.store = case_dir, case, calls, sequence, store
        self.engine = new_engine(case_dir, case, calls, sequence, store)
        self.host = HttpHost(self.engine, case.get("api_key"))

    async def restart(self):
        """A new engine on the same state store, as after a process restart:
        no replay cache, no claims; call counts carry on."""
        await self.host.close()
        self.engine = new_engine(self.case_dir, self.case, self.calls, self.sequence, self.store)
        self.host = HttpHost(self.engine, self.case.get("api_key"))


def restarts(case):
    """Whether any action in the case is a `restart` (its engines then share a store)."""
    return any("restart" in a for run in case["runs"] for key in ("before", "then") for a in run.get(key, []))


async def act_all(live, run, key, job_id, calls, sequence):
    """A run's `before` or `then` actions, in order (README: "Signals, time and HTTP")."""
    if key not in run:
        return None
    return [await act(live, action, job_id, calls, sequence) for action in run[key]]


async def act(live, action, job_id, calls, sequence):
    if "restart" in action:
        try:
            await live.restart()
        except Exception as e:  # noqa: BLE001
            return {"load_error": f"{type(e).__name__}: {e}"}
        stored = await stored_state(live.engine, job_id, False) if job_id else None
        result = {"state": None, "stored": stored, "error": None}
        result.update({"calls": dict(calls), "sequence": list(sequence)})
        return result
    engine, host = live.engine, live.host
    if "request" in action:
        http = await host.send(action["request"], job_id)
        if not job_id:
            stored = None
        elif action.get("settle"):
            stored = await settled_state(engine, job_id)
        else:
            stored = await stored_state(engine, job_id, False)
        result = {"http": http, "state": None, "stored": stored, "error": None}
    elif "signal" in action:
        sig = action["signal"]
        state, error = None, None
        try:
            state = dump(await engine.signal(job_id, sig.get("name") or "", sig.get("data") or {}, sig.get("by") or {}))
        except Exception as e:  # noqa: BLE001
            error = f"{type(e).__name__}: {e}"
        result = {"state": state, "stored": await stored_state(engine, job_id, False), "error": error}
    elif "advance_clock_s" in action:
        # The engine's clock can't be moved: let the time pass.
        await asyncio.sleep(max(0.0, float(action["advance_clock_s"])))
        stored = await settled_state(engine, job_id)
        result = {"state": stored, "stored": stored, "error": None}
    else:
        return {"unsupported": "this action"}
    result.update({"calls": dict(calls), "sequence": list(sequence)})
    return result


async def run_case(case_dir):
    case = json.loads((case_dir / "case.json").read_text())
    for name, value in (case.get("env") or {}).items():
        os.environ[name] = value
    runs = []
    calls, sequence = {}, []
    live = None
    for run in case["runs"]:
        if live is None or not case.get("shared_engine"):
            if live is not None:
                await live.host.close()
            calls, sequence = {}, []
            store = None
            if restarts(case):
                from octopus_live.adapters.outbound.in_memory_store import InMemoryStateStore
                store = InMemoryStateStore()
            try:
                live = Live(case_dir, case, calls, sequence, store)
            except Exception as e:  # noqa: BLE001
                runs.append({"load_error": f"{type(e).__name__}: {e}"})
                live = None
                continue
        engine, host = live.engine, live.host
        if run.get("diagram"):
            runs.append({"diagram": diagram(engine, case["workflow"])})
            continue
        if "request" in run:
            # The job starts through the HTTP app, as a client would start it.
            before = await act_all(live, run, "before", "", calls, sequence)
            http = await host.send(run["request"], "")
            job = answered_job(http)
            result = {"http": http, "state": None, "stored": await stored_state(engine, job, False) if job else None,
                      "error": None, "calls": dict(calls), "sequence": list(sequence)}
            if before is not None:
                result["before"] = before
            then = await act_all(live, run, "then", job, calls, sequence)
            if then is not None:
                result["then"] = then
            runs.append(result)
            continue
        input_job = str(run.get("input", {}).get("job_id") or "")
        before = await act_all(live, run, "before", input_job, calls, sequence)
        events, listener = None, None
        if run.get("events"):
            events = []
            listener = asyncio.create_task(collect_events(engine, run["input"].get("job_id"), events))
            await asyncio.sleep(0.05)  # subscribed before the run starts
        state, error, stored = None, None, None
        try:
            state = dump(await engine.execute_sync(case["workflow"], dict(run["input"])))
        except Exception as e:  # noqa: BLE001
            error = f"{type(e).__name__}: {e}"
        if state and state.get("job_id"):
            stored = await stored_state(engine, state["job_id"], run.get("wait_async", False))
        if listener:
            try:
                await asyncio.wait_for(listener, 1.0)  # ends at the last workflow event
            except asyncio.TimeoutError:
                pass
        result = {"events": events, "state": state, "stored": stored, "error": error, "calls": dict(calls), "sequence": list(sequence)}
        if before is not None:
            result["before"] = before
        then = await act_all(live, run, "then", (state or {}).get("job_id") or input_job, calls, sequence)
        if then is not None:
            result["then"] = then
        runs.append(result)
    if live is not None:
        await live.host.close()
    return runs


async def main(cases_dir):
    results = {}
    for d in sorted(Path(cases_dir).iterdir()):
        if (d / "case.json").exists():
            results[d.name] = await run_case(d)
    name = "python" if ENGINE == "python" else "python-core"
    print(json.dumps({"engine": name, "cases": results}, default=str))


if __name__ == "__main__":
    args = sys.argv[1:]
    if "--engine" in args:
        i = args.index("--engine")
        ENGINE = args[i + 1]
        del args[i:i + 2]
    if ENGINE not in ("python", "core"):
        raise SystemExit(f"--engine is python or core, not {ENGINE!r}")
    asyncio.run(main(args[0] if args else Path(__file__).resolve().parents[2] / "cases"))
