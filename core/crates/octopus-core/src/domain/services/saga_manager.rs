use std::sync::Arc;
use std::time::Instant;

use crate::crypto::now_utc;
use crate::domain::models::StepExecutionTrace;
use crate::domain::ports::IActivityExecutor;
use crate::json::ValueMap;

/// The trace status of a compensation that ran and returned.
pub const COMPENSATED: &str = "COMPENSATED";

/// The step ID a compensation's trace is recorded under: the step it undoes,
/// with `.compensation`, as a pivot's is with `.pivot`.
pub fn compensation_trace_id(step_id: &str) -> String {
    format!("{}.compensation", step_id)
}

/// The ID a background compensation is dispatched under
/// (`compensation_mode: async`). It names the Temporal workflow too, so it
/// stays as it was before compensations were traced.
pub fn compensation_dispatch_id(step_id: &str) -> String {
    format!("saga_{}", step_id)
}

/// The error a failed compensation records, in either mode.
pub fn compensation_error(compensation: &str, step_id: &str, err: &str) -> String {
    format!(
        "compensation '{}' failed for step '{}': {}",
        compensation, step_id, err
    )
}

#[derive(Debug, Clone)]
pub struct SagaAction {
    pub step_id: String,
    pub compensation: String,
    pub payload: ValueMap,
}

pub struct SagaManager {
    activity_executor: Arc<dyn IActivityExecutor>,
}

impl SagaManager {
    pub fn new(executor: Arc<dyn IActivityExecutor>) -> Self {
        Self {
            activity_executor: executor,
        }
    }

    pub fn execute_compensations(&self, actions: &[SagaAction]) -> Vec<String> {
        self.run_compensations(actions).1
    }

    /// Runs the compensations newest first. Returns their outputs merged in
    /// that order (so the job data shows what was undone) and the errors.
    pub fn run_compensations(&self, actions: &[SagaAction]) -> (ValueMap, Vec<String>) {
        let (output, errs, _) = self.run_compensations_traced(actions);
        (output, errs)
    }

    /// As [`run_compensations`](Self::run_compensations), and a trace for each
    /// compensation, in the order they ran, under
    /// [`compensation_trace_id`]: `COMPENSATED` with its output, `FAILED`
    /// with its error, or `SKIPPED` when no activity has that name.
    pub fn run_compensations_traced(
        &self,
        actions: &[SagaAction],
    ) -> (ValueMap, Vec<String>, Vec<StepExecutionTrace>) {
        let mut output = ValueMap::new();
        let mut errs = Vec::new();
        let mut traces = Vec::new();
        for action in actions.iter().rev() {
            if action.compensation.is_empty() {
                continue;
            }
            let started_at = now_utc();
            let start = Instant::now();
            let mut trace = StepExecutionTrace {
                step_id: compensation_trace_id(&action.step_id),
                activity_name: action.compensation.clone(),
                input_payload: action.payload.clone(),
                started_at,
                ..Default::default()
            };
            if self.activity_executor.has_activity(&action.compensation) {
                trace.attempts = 1;
                match self
                    .activity_executor
                    .execute_activity(&action.compensation, &action.payload)
                {
                    Ok(out) => {
                        trace.status = COMPENSATED.to_string();
                        trace.output_payload = out.clone();
                        output.extend(out);
                    }
                    Err(err) => {
                        let msg = compensation_error(&action.compensation, &action.step_id, &err);
                        trace.status = "FAILED".to_string();
                        trace.error_message = msg.clone();
                        errs.push(msg);
                    }
                }
            } else {
                trace.status = "SKIPPED".to_string();
                trace.error_message =
                    format!("no activity named '{}' is registered", action.compensation);
            }
            trace.finished_at = now_utc();
            trace.duration_ms = start.elapsed().as_micros() as f64 / 1000.0;
            traces.push(trace);
        }
        (output, errs, traces)
    }
}
