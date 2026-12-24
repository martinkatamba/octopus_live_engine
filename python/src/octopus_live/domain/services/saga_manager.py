import logging
from typing import Any, Dict, List, Optional
from ..models.models import StepExecutionTrace
from ..ports.outbound import IActivityExecutor

logger = logging.getLogger("OctopusLive.SagaManager")


class SagaManager:
    """Handles in-memory reverse rollback of executed steps on workflow failure."""

    @classmethod
    async def rollback(
        cls,
        executed_traces: List[StepExecutionTrace],
        activity_executor: IActivityExecutor,
        current_data: Dict[str, Any],
        traces: Optional[List[StepExecutionTrace]] = None,
    ) -> Dict[str, Any]:
        logger.warning("🔄 Initiating in-memory Saga rollback across %d executed steps...", len(executed_traces))
        data = dict(current_data)

        # Rollback in reverse order
        for trace in reversed(executed_traces):
            comp_activity = trace.input_payload.get("_compensation_activity")
            if not comp_activity:
                continue
            # Each compensation leaves a trace in `traces` when given, as the
            # core's do and the reference lists: "<step>.compensation",
            # COMPENSATED, FAILED or SKIPPED. A FAILED one makes the job
            # compensation_failed (D34).
            record = StepExecutionTrace(
                step_id=f"{trace.step_id}.compensation",
                activity_name=comp_activity,
                status="SKIPPED",
                input_payload=dict(trace.input_payload or {}),
                error_message=f"no activity named '{comp_activity}' is registered",
            )
            if activity_executor.has_activity(comp_activity):
                logger.info("↩️ Executing compensation activity '%s' for step '%s'", comp_activity, trace.step_id)
                record.attempts = 1
                record.error_message = None
                try:
                    res = await activity_executor.execute_activity(comp_activity, data)
                    record.status = "COMPENSATED"
                    record.output_payload = res if isinstance(res, dict) else {}
                    if isinstance(res, dict):
                        data.update(res)
                except Exception as ex:
                    logger.error("Failed compensation '%s': %s", comp_activity, ex)
                    record.status = "FAILED"
                    record.error_message = f"compensation '{comp_activity}' failed for step '{trace.step_id}': {ex}"
            if traces is not None:
                traces.append(record)

        return data
