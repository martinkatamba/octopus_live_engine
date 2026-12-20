#!/usr/bin/env python3
"""Compares each engine's recorded runs with the expectations in cases/*/case.json.

Usage: check.py RESULT.json [RESULT.json ...] [--report report.md] [--strict]
                [--report-only ENGINE ...]

A result file is what a runner prints (see README.md). Exits 1 with --strict
when any case fails, otherwise 0: in phase 0 failures are findings, not errors.
An engine named with --report-only is in the report, but its failures don't
count for --strict (an engine that is still being made to conform). Nor
do an engine's failures on a case that lists it as `pending` (a decided
behaviour it doesn't implement yet).
"""

import json
import re
import sys
from pathlib import Path

CASES_DIR = Path(__file__).resolve().parent / "cases"


def same(expected, actual):
    """Equality where 1 == 1.0, but True is not 1."""
    if isinstance(expected, bool) or isinstance(actual, bool):
        return expected is actual
    if isinstance(expected, (int, float)) and isinstance(actual, (int, float)):
        return abs(expected - actual) < 1e-9
    if isinstance(expected, dict) and isinstance(actual, dict):
        return expected.keys() == actual.keys() and all(same(v, actual[k]) for k, v in expected.items())
    if isinstance(expected, list) and isinstance(actual, list):
        return len(expected) == len(actual) and all(same(e, a) for e, a in zip(expected, actual))
    return expected == actual


def subset(expected, actual, path, problems):
    """Every key in `expected` exists in `actual` with the same value (dicts compared recursively)."""
    for key, want in expected.items():
        where = f"{path}.{key}"
        if not isinstance(actual, dict) or key not in actual:
            problems.append(f"{where}: missing (want {json.dumps(want)})")
        elif isinstance(want, dict) and isinstance(actual[key], dict):
            subset(want, actual[key], where, problems)
        elif not same(want, actual[key]):
            problems.append(f"{where}: got {json.dumps(actual[key])}, want {json.dumps(want)}")


def with_job_id(value, job_id):
    """`value` with every `{job_id}` in its strings replaced."""
    if isinstance(value, str):
        return value.replace("{job_id}", job_id) if job_id else value
    if isinstance(value, dict):
        return {k: with_job_id(v, job_id) for k, v in value.items()}
    if isinstance(value, list):
        return [with_job_id(v, job_id) for v in value]
    return value


def job_id_of(run, observed):
    """The run's job: the one its input names, else the one the engine made."""
    named = (run.get("input") or {}).get("job_id")
    if named:
        return named
    for key in ("state", "stored"):
        if isinstance(observed.get(key), dict) and observed[key].get("job_id"):
            return observed[key]["job_id"]
    headers = {k.lower(): v for k, v in ((observed.get("http") or {}).get("headers") or {}).items()}
    return headers.get("x-job-id") or ""


def check_http(expect, http, job_id, problems):
    """The `http_*` expectations against a request's answer."""
    if not any(k.startswith("http_") for k in expect):
        return
    if http is None:
        problems.append("http: the runner recorded no answer")
        return
    headers = {k.lower(): v for k, v in (http.get("headers") or {}).items()}
    body = http.get("body")
    if "http_status" in expect and http.get("status") != expect["http_status"]:
        problems.append(f"http status: got {http.get('status')}, want {expect['http_status']}"
                        + (f" (body: {json.dumps(body)[:200]})" if body else ""))
    for name, want in with_job_id(expect.get("http_headers", {}), job_id).items():
        if headers.get(name.lower()) != want:
            problems.append(f"http header {name}: got {json.dumps(headers.get(name.lower()))}, want {json.dumps(want)}")
    for name, pattern in expect.get("http_headers_match", {}).items():
        pattern = pattern.replace("{job_id}", re.escape(job_id))
        if not re.fullmatch(pattern, str(headers.get(name.lower()))):
            problems.append(f"http header {name}: got {json.dumps(headers.get(name.lower()))}, want it to match {pattern!r}")
    if "http_body" in expect:
        if isinstance(body, dict):
            subset(with_job_id(expect["http_body"], job_id), body, "http body", problems)
        else:
            problems.append(f"http body: got {json.dumps(body)}, want an object")
    for key in expect.get("http_body_absent", []):
        if isinstance(body, dict) and key in body:
            problems.append(f"http body.{key}: present ({json.dumps(body[key])}), want absent")


def check_run(expect, observed, job_id=""):
    problems = []
    if observed.get("unsupported"):
        return [f"the runner can't do {observed['unsupported']!r} yet"]
    expect = with_job_id(expect, job_id)
    if expect.get("load_fails"):
        return [] if observed.get("load_error") else ["blueprint loaded, want it refused"]
    if observed.get("load_error"):
        return [f"blueprint did not load: {observed['load_error']}"]
    if "diagram" in observed:
        nodes = (observed.get("diagram") or {}).get("nodes") or []
        problems += [f"diagram: no node {n!r} (nodes: {nodes})" for n in expect.get("diagram_nodes", []) if n not in nodes]
        problems += [f"diagram: node {n!r} present, want it absent" for n in expect.get("diagram_nodes_absent", []) if n in nodes]
        return problems
    state = observed.get("state") or {}
    error = observed.get("error") or ""
    data = state.get("data") or {}

    if "status" in expect and state.get("status") != expect["status"]:
        problems.append(f"status: got {state.get('status')!r}, want {expect['status']!r}"
                        + (f" (execute error: {error})" if error else ""))
    subset(expect.get("fields", {}), state, "state", problems)
    for key, pattern in expect.get("fields_match", {}).items():
        if not re.fullmatch(pattern, str(state.get(key))):
            problems.append(f"state.{key}: got {json.dumps(state.get(key))}, want it to match {pattern!r}")
    if "events" in expect:
        got = observed.get("events")
        if got is None:
            problems.append("events: the runner recorded none (set \"events\": true on the run)")
        else:
            names = [e.get("event") for e in got]
            want = [e["event"] for e in expect["events"]]
            if names != want:
                problems.append(f"events: got {names}, want {want}")
            else:
                for i, (w, h) in enumerate(zip(expect["events"], got)):
                    subset(w.get("data", {}), h.get("data") or {}, f"events[{i}].data", problems)
    subset(expect.get("data", {}), data, "data", problems)
    for key in expect.get("data_absent", []):
        if key in data:
            problems.append(f"data.{key}: present ({json.dumps(data[key])}), want absent")
    for key, n in expect.get("lengths", {}).items():
        got = data.get(key)
        if not isinstance(got, list) or len(got) != n:
            problems.append(f"data.{key}: got {json.dumps(got)}, want a list of {n}")
    if "traces" in expect:
        got = state.get("traces") or []
        brief = [(t.get("step_id"), t.get("status")) for t in got]
        if len(got) != len(expect["traces"]):
            problems.append(f"traces: got {len(got)} {brief}, want {len(expect['traces'])}")
        else:
            for i, (want, have) in enumerate(zip(expect["traces"], got)):
                for key, value in want.items():
                    actual = have.get(key, 1 if key == "attempts" else None)
                    if isinstance(value, dict):
                        subset(value, actual or {}, f"traces[{i}].{key}", problems)
                    elif not same(value, actual):
                        problems.append(f"traces[{i}].{key}: got {json.dumps(have.get(key))}, want {json.dumps(value)}")
    for name, n in expect.get("calls", {}).items():
        got = (observed.get("calls") or {}).get(name, 0)
        if got != n:
            problems.append(f"calls.{name}: got {got}, want {n}")
    if "sequence" in expect and observed.get("sequence") != expect["sequence"]:
        problems.append(f"sequence: got {observed.get('sequence')}, want {expect['sequence']}")
    if "error_contains" in expect:
        texts = [error, state.get("error") or ""] + [t.get("error_message") or "" for t in state.get("traces") or []]
        if not any(expect["error_contains"] in t for t in texts):
            problems.append(f"error: none of {json.dumps([t for t in texts if t])} contains {expect['error_contains']!r}")
    check_http(expect, observed.get("http"), job_id, problems)
    http_body = json.dumps((observed.get("http") or {}).get("body"))
    for text in expect.get("text_absent", []):
        if text in json.dumps(state) or text in http_body:
            problems.append(f"{text!r} appears in the state or the answer, want it nowhere")
    if "stored" in expect:
        stored = observed.get("stored")
        if stored is None:
            problems.append("stored: the job was not found in the state store")
        else:
            inner = {"state": stored, "calls": observed.get("calls"), "sequence": observed.get("sequence"), "error": None}
            problems += [f"stored: {p}" for p in check_run(expect["stored"], inner, job_id)]
    return problems


def check_case_run(run, observed):
    """A run's expectations, then those of its `before` and `then` actions."""
    job_id = job_id_of(run, observed)
    problems = check_run(run["expect"], observed, job_id)
    if observed.get("load_error") or observed.get("unsupported"):
        return problems
    for key in ("before", "then"):
        got = observed.get(key) or []
        for i, action in enumerate(run.get(key, [])):
            obs = got[i] if i < len(got) else {"unsupported": f"{key} actions"}
            problems += [f"{key}[{i}]: {p}" for p in check_run(action.get("expect", {}), obs, job_id)]
    return problems


def main(argv):
    strict = "--strict" in argv
    report_path = None
    files = []
    report_only = set()
    args = iter(a for a in argv if a != "--strict")
    for a in args:
        if a == "--report":
            report_path = next(args)
        elif a == "--report-only":
            report_only.add(next(args))
        else:
            files.append(a)
    if not files:
        print(__doc__)
        return 2

    cases = {d.name: json.loads((d / "case.json").read_text()) for d in sorted(CASES_DIR.iterdir()) if (d / "case.json").exists()}
    results = [json.loads(Path(f).read_text()) for f in files]
    engines = [r["engine"] for r in results]

    matrix = {}  # case -> engine -> list of problems (None = not run)
    for r in results:
        for name, case in cases.items():
            observed_runs = r["cases"].get(name)
            if observed_runs is None:
                matrix.setdefault(name, {})[r["engine"]] = None
                continue
            problems = []
            for i, run in enumerate(case["runs"]):
                obs = observed_runs[i] if i < len(observed_runs) else {"load_error": "run missing from results"}
                problems += [f"run {i + 1}: {p}" for p in check_case_run(run, obs)]
            matrix.setdefault(name, {})[r["engine"]] = problems

    # Cases with `decision_needed` test undocumented behaviour: a mismatch there
    # is a divergence to settle (⚠️), not a failure (❌).
    # A case that is `pending` for an engine is decided but not implemented
    # there yet: a mismatch is ⏳, not a failure, for that engine only.
    def pending_for(name, engine):
        return engine in (cases[name].get("pending") or {}).get("engines", [])

    decided = [n for n in cases if "decision_needed" not in cases[n]]
    lines = ["| Case | " + " | ".join(engines) + " |", "|---|" + "---|" * len(engines)]
    failed = 0
    for name in cases:
        cells = []
        for e in engines:
            p = matrix[name][e]
            open_question = "decision_needed" in cases[name]
            waiting = pending_for(name, e)
            cells.append("not run" if p is None else ("✅" if not p else ("⚠️" if open_question else ("⏳" if waiting else "❌"))))
            failed += bool(p) and not open_question and not waiting and e not in report_only
        lines.append(f"| {name} | " + " | ".join(cells) + " |")
    totals = []
    for e in engines:
        gated = [n for n in decided if not pending_for(n, e)]
        passed = sum(1 for n in gated if matrix[n][e] == [])
        totals.append(f"{e}: {passed}/{len(gated)}")
    n_pending = sum(1 for n in cases if cases[n].get("pending"))
    lines += ["", "Passed (documented behaviour, not pending): " + ", ".join(totals),
              f"⚠️ = undocumented behaviour the engines disagree on ({len(cases) - len(decided)} cases need a decision)."]
    if n_pending:
        lines.append(f"⏳ = decided, not implemented by that engine yet ({n_pending} pending cases).")
    gated_out = [e for e in engines if e in report_only]
    if gated_out:
        lines.append("Reported, not gated (--report-only): " + ", ".join(gated_out) + ".")
    lines.append("")
    details = []
    for name in decided:
        for e in engines:
            if matrix[name][e] and not pending_for(name, e):
                details.append(f"### {name} — {e}\n" + "\n".join(f"- {p}" for p in matrix[name][e]))
    if details:
        lines += ["## Failures", ""] + details + [""]
    questions = []
    for name in cases:
        if "decision_needed" in cases[name]:
            diverging = [e for e in engines if matrix[name][e]]
            questions.append(f"### {name}\n{cases[name]['decision_needed']}\n\n"
                             + (f"Not matching the case as written: {', '.join(diverging)}." if diverging else "All engines match the case as written."))
    if questions:
        lines += ["## Needs a decision", ""] + questions + [""]
    waiting = []
    for name in cases:
        pending = cases[name].get("pending")
        if not pending:
            continue
        listed = [e for e in engines if pending_for(name, e)]
        ready = [e for e in listed if matrix[name][e] == []]
        text = f"### {name}\nPending until {pending.get('until', '?')} for: {', '.join(listed) or 'none of these engines'}."
        if ready:
            text += f" Already passing, so they can come off the list: {', '.join(ready)}."
        first = next((e for e in listed if matrix[name][e]), None)
        if first:
            text += f"\n\nFirst mismatch ({first}): {matrix[name][first][0]}"
        waiting.append(text)
    if waiting:
        lines += ["## Pending", ""] + waiting

    text = "\n".join(lines) + "\n"
    print(text)
    if report_path:
        Path(report_path).write_text("# Conformance report\n\n" + text)
    return 1 if strict and failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
