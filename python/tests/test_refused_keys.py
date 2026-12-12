"""Keys every engine refuses when the blueprint loads (blueprint-reference,
"Refused keys"), on both engines.

`allowed_initiator_roles` was accepted up to 1.4.0 and checked only on
`/execute`, against the caller's own `X-User-Roles` header, so it didn't
restrict who could call. From 2.0.0 it is refused, as on the core, Go and Java.
"""

import pytest

from octopus_live.domain.models.models import WorkflowBlueprint, WorkflowStep
from octopus_live.engine import OctopusLiveEngine

ENGINES = ["python"]
try:
    import octopus_core  # noqa: F401

    ENGINES.append("core")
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
