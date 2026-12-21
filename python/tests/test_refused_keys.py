"""Keys every engine refuses when the blueprint loads (blueprint-reference,
"Refused keys"), on both engines.

`allowed_initiator_roles` was accepted up to 1.4.0 and checked only on
`/execute`, against the caller's own `X-User-Roles` header, so it didn't
restrict who could call. From 2.0.0 it is refused, as on the core, Go and Java.

`await_signal` and `human_step` were dropped when the YAML was parsed, so the
job didn't wait and the steps after the wait ran without the signal. From 8.0.0
the core waits (decision D24, `test_d24_signals`); the Python engine still
refuses them, wherever the step is.
"""

import pytest

from octopus_live.domain.models.models import WorkflowBlueprint, WorkflowStep
from octopus_live.engine import OctopusLiveEngine

ENGINES = ["python"]
CORE_WAITS = False
try:
    import octopus_core

    ENGINES.append("core")
    CORE_WAITS = hasattr(octopus_core.Engine, "call_signal")
except ImportError:
    pass

GUARDED = """\
workflow_name: guarded
{key}: [admin]
steps:
  - id: step_one
    activity: One
"""


@pytest.mark.parametrize("engine", ENGINES)
def test_allowed_initiator_roles_is_refused_in_code(engine):
    e = OctopusLiveEngine(engine=engine)
    bp = WorkflowBlueprint(
        workflow_name="guarded",
        allowed_initiator_roles=["admin"],
        steps=[WorkflowStep(id="step_one", activity="One")],
    )
    with pytest.raises(ValueError) as err:
        e.register_blueprint(bp)
    msg = str(err.value)
    assert "'guarded'" in msg
    assert "allowed_initiator_roles is not supported" in msg
    assert "RoleAuthorizationMiddleware" in msg
    assert e.blueprint_repo.get("guarded") is None


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("key", ["allowed_initiator_roles", "allowed_roles"])
def test_a_blueprint_file_with_the_key_fails_to_load(engine, key, tmp_path):
    path = tmp_path / "guarded.yaml"
    path.write_text(GUARDED.format(key=key))
    e = OctopusLiveEngine(engine=engine)
    with pytest.raises(ValueError, match=f"{key} is not supported"):
        e.load_blueprint_file(str(path))
    assert e.blueprint_repo.get("guarded") is None


@pytest.mark.parametrize("engine", ENGINES)
def test_a_folder_load_skips_the_refused_blueprint(engine, tmp_path, capsys):
    (tmp_path / "guarded.yaml").write_text(GUARDED.format(key="allowed_initiator_roles"))
    (tmp_path / "open.yaml").write_text("workflow_name: open\nsteps:\n  - id: step_one\n    activity: One\n")
    e = OctopusLiveEngine(engine=engine)
    e.load_blueprints_from_directory(str(tmp_path))
    # The refused blueprint serves no route, so nothing runs unguarded.
    assert e.blueprint_repo.get("guarded") is None
    assert e.blueprint_repo.get("open") is not None
    assert "allowed_initiator_roles is not supported" in capsys.readouterr().out


@pytest.mark.parametrize("engine", ENGINES)
def test_an_empty_list_is_accepted(engine):
    e = OctopusLiveEngine(engine=engine)
    e.register_blueprint(
        WorkflowBlueprint(workflow_name="open", allowed_initiator_roles=[], steps=[WorkflowStep(id="s", activity="One")])
    )
    assert e.blueprint_repo.get("open") is not None


WAITS = """\
workflow_name: approval
steps:
  - id: step_request
    activity: RequestExpense
  - id: step_wait
    {key}: manager_approval
    timeout_seconds: 3600
  - id: step_pay
    activity: PayExpense
"""

NESTED_WAIT = """\
workflow_name: approval
api:
  - route: /api/v1/expenses
    method: POST
    steps:
      - id: step_gate
        condition:
          field: amount
          operator: greater_than
          value: 500
          then_steps:
            - id: step_wait
              await_signal: manager_approval
      - id: step_pay
        activity: PayExpense
        is_output: true
"""


@pytest.mark.parametrize("key", ["await_signal", "human_step"])
def test_a_signal_wait_fails_to_load_on_the_python_engine(key, tmp_path):
    path = tmp_path / "approval.yaml"
    path.write_text(WAITS.format(key=key))
    e = OctopusLiveEngine(engine="python")
    with pytest.raises(ValueError) as err:
        e.load_blueprint_file(str(path))
    msg = str(err.value)
    assert "'approval', step 'step_wait'" in msg
    assert f"{key} needs the core" in msg
    assert "D24" in msg
    assert e.blueprint_repo.get("approval") is None


def test_a_signal_wait_in_a_route_branch_fails_to_load_on_the_python_engine(tmp_path):
    path = tmp_path / "approval.yaml"
    path.write_text(NESTED_WAIT)
    e = OctopusLiveEngine(engine="python")
    with pytest.raises(ValueError, match="step 'step_wait': await_signal needs the core"):
        e.load_blueprint_file(str(path))
    assert e.blueprint_repo.get("approval") is None


def test_a_signal_wait_is_refused_in_code_on_the_python_engine():
    e = OctopusLiveEngine(engine="python")
    bp = WorkflowBlueprint(
        workflow_name="approval",
        steps=[WorkflowStep(id="step_wait", await_signal="manager_approval"), WorkflowStep(id="step_pay", activity="Pay")],
    )
    with pytest.raises(ValueError, match="await_signal needs the core"):
        e.register_blueprint(bp)
    assert e.blueprint_repo.get("approval") is None


def test_a_folder_load_on_the_python_engine_skips_a_blueprint_that_waits(tmp_path, capsys):
    (tmp_path / "approval.yaml").write_text(WAITS.format(key="await_signal"))
    (tmp_path / "open.yaml").write_text("workflow_name: open\nsteps:\n  - id: step_one\n    activity: One\n")
    e = OctopusLiveEngine(engine="python")
    e.load_blueprints_from_directory(str(tmp_path))
    assert e.blueprint_repo.get("approval") is None
    assert e.blueprint_repo.get("open") is not None
    assert "await_signal needs the core" in capsys.readouterr().out


@pytest.mark.skipif(not CORE_WAITS, reason="needs octopus_core 0.9.0 or newer (D24)")
@pytest.mark.parametrize("key", ["await_signal", "human_step"])
def test_the_core_loads_a_signal_wait(key, tmp_path):
    path = tmp_path / "approval.yaml"
    path.write_text(WAITS.format(key=key))
    e = OctopusLiveEngine(engine="core")
    e.load_blueprint_file(str(path))
    assert e.blueprint_repo.get("approval") is not None
    path.write_text(NESTED_WAIT)
    e.load_blueprint_file(str(path))
    assert e.blueprint_repo.get("approval").api
