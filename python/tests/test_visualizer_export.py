"""What the visualizer's exports read from the diagram (Python's own engine;
the core's is tested in the core)."""
from octopus_live.adapters.inbound.visualizer_html import VisualizerHtmlRenderer
from octopus_live.domain.models.models import (
    ExecutionState,
    ExecutionStatus,
    StepExecutionTrace,
    WorkflowBlueprint,
    WorkflowStep,
)


def _blueprint():
    return WorkflowBlueprint(
        workflow_name="pay",
        steps=[
            WorkflowStep(id="reserve", activity="Reserve", compensation="Release"),
            WorkflowStep(id="charge", activity="Charge"),
        ],
    )


def test_an_open_job_brings_its_timings_and_code_without_payloads():
    state = ExecutionState(
        job_id="job-1",
        workflow_name="pay",
        status=ExecutionStatus.ROLLED_BACK,
        started_at="2026-12-20T10:00:00+00:00",
        duration_ms=12.5,
        status_code=402,
        traces=[
            StepExecutionTrace(step_id="reserve", status="COMPLETED", duration_ms=4.0,
                               output_payload={"card": "4111"}),
            StepExecutionTrace(step_id="charge", status="FAILED", duration_ms=7.5,
                               error_message="declined", attempts=2),
        ],
    )
    diagram = VisualizerHtmlRenderer.compile_x6_diagram(_blueprint(), state)
    job = diagram["job"]
    assert job["job_id"] == "job-1"
    assert job["status"] == "ROLLED_BACK"
    assert job["status_code"] == 402
    assert job["duration_ms"] == 12.5
    assert [t["step_id"] for t in job["timings"]] == ["reserve", "charge"]
    assert job["timings"][1] == {
        "step_id": "charge",
        "status": "FAILED",
        "started_at": state.traces[1].started_at,
        "duration_ms": 7.5,
        "attempts": 2,
    }
    assert "4111" not in repr(job) and "declined" not in repr(job)


def test_a_blueprint_has_no_job():
    assert "job" not in VisualizerHtmlRenderer.compile_x6_diagram(_blueprint())


def test_the_page_offers_the_three_exports():
    html = VisualizerHtmlRenderer.render_html("pay", "/api/v1", [])
    for button in ("exportPngBtn", "exportSvgBtn", "exportPdfBtn"):
        assert f'id="{button}"' in html
    assert "x6-plugin-export@2.1.6" in html
    assert "@media print" in html
