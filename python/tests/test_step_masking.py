"""The tutorial's 16 and 17, on both engines: a field a step masks is masked
in every step's live events and traces, not only its own (the live stream
masked each step's event with that step's fields alone), and the step's own
`mask_value` stays on its trace (the stored job re-masked it with the
blueprint's)."""

import asyncio
import importlib.util
import json

import pytest

from octopus_live.engine import OctopusLiveEngine

needs_core = pytest.mark.skipif(importlib.util.find_spec("octopus_core") is None,
                                reason="octopus_core is not installed")

CARD = "4242424242424242"

BLUEPRINT = """
workflow_name: cards
version: "1.0.0"
masking:
  fields: [cvv]
  mask_value: "[hidden]"
steps:
  - id: tokenize
    activity: Tokenize
    masking:
      fields: [card_number]
      mask_value: "[tok]"
  - id: save
    activity: Save
"""


@pytest.fixture(params=[pytest.param("core", marks=needs_core), "python"])
def engine(request, tmp_path):
    e = OctopusLiveEngine(engine=request.param)
    e.register_activity("Tokenize", lambda p: {"token": "tok_1"})
    e.register_activity("Save", lambda p: {"saved": True})
    (tmp_path / "cards.yaml").write_text(BLUEPRINT)
    e.load_blueprint_file(str(tmp_path / "cards.yaml"))
    return e


def test_a_step_s_masked_field_is_masked_everywhere(engine):
    async def run():
        events = []

        async def collect():
            async for ev in engine.stream_events("job_cards"):
                events.append(json.dumps(ev, default=str))

        task = asyncio.create_task(collect())
        await asyncio.sleep(0.05)
        await engine.execute_sync("cards", {"job_id": "job_cards", "card_number": CARD, "cvv": "123"})
        await asyncio.sleep(0.2)
        task.cancel()
        return events, await engine.get_execution_state("job_cards")

    events, stored = asyncio.run(run())
    assert events, "no live events"
    for e in events:
        assert CARD not in e, e
        assert '"123"' not in e, e
    by_step = {t.step_id: t for t in stored.traces}
    assert by_step["tokenize"].input_payload["card_number"] == "[tok]"
    assert by_step["save"].input_payload["card_number"] == "[hidden]"
