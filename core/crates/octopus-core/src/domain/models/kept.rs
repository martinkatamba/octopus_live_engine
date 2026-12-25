//! A paused job's wait as the job store keeps it (D38): JSON that holds
//! the steps still to run as the maps they were read from, so an engine
//! started later reads the same steps back.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::domain::models::{CompensationRecord, StepExecutionTrace, Suspension, WorkflowStep};
use crate::json::{self, Value, ValueMap};

/// The kept form's version; a wait kept in another one isn't read.
const KEPT_VERSION: i64 = 1;

fn text(m: &ValueMap, k: &str) -> String {
    m.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

fn object(m: &ValueMap, k: &str) -> ValueMap {
    m.get(k)
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default()
}

fn unix_ms(at: SystemTime) -> i64 {
    at.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl Suspension {
    /// The wait as the job store keeps it, or `None` when a step it would
    /// run was built in code rather than read from a blueprint.
    pub fn to_kept(&self) -> Option<String> {
        let mut steps = Vec::with_capacity(self.steps.len());
        for s in &self.steps {
            steps.push((**s.source.as_ref()?).clone());
        }
        let wait_step = (**self.wait_step.as_ref()?).clone();
        let deadline = self.deadline.map(|d| {
            let left = d.saturating_duration_since(Instant::now());
            Value::Int(unix_ms(SystemTime::now() + left))
        });
        let mut m = ValueMap::new();
        m.insert("v".into(), Value::Int(KEPT_VERSION));
        for (k, v) in [
            ("job_id", &self.job_id),
            ("workflow_name", &self.workflow_name),
            ("step_id", &self.step_id),
            ("signal", &self.signal),
            ("route", &self.route),
            ("method", &self.method),
            ("idem_key", &self.idem_key),
            ("started_at", &self.started_at),
            ("correlation", &self.correlation),
        ] {
            m.insert(k.into(), Value::String(v.clone()));
        }
        m.insert(
            "expires_at".into(),
            self.expires_at
                .clone()
                .map(Value::String)
                .unwrap_or_default(),
        );
        m.insert("deadline_ms".into(), deadline.unwrap_or_default());
        m.insert("wait_step".into(), wait_step);
        m.insert("steps".into(), Value::Array(steps));
        m.insert("data".into(), Value::Object(self.data.clone()));
        m.insert(
            "output_data".into(),
            self.output_data
                .clone()
                .map(Value::Object)
                .unwrap_or_default(),
        );
        m.insert(
            "traces".into(),
            Value::Array(self.traces.iter().map(|t| t.to_value()).collect()),
        );
        m.insert(
            "compensations".into(),
            Value::Array(
                self.compensations
                    .iter()
                    .map(|c| {
                        let mut cm = ValueMap::new();
                        cm.insert("step_id".into(), Value::String(c.step_id.clone()));
                        cm.insert("compensation".into(), Value::String(c.compensation.clone()));
                        cm.insert("payload".into(), Value::Object(c.payload.clone()));
                        Value::Object(cm)
                    })
                    .collect(),
            ),
        );
        Some(json::map_to_json(&m))
    }

    /// A wait the job store kept, read back; `None` when it can't be read
    /// (another version, a step that no longer parses as a wait).
    pub fn from_kept(body: &str) -> Option<Suspension> {
        let v = json::parse(body).ok()?;
        let m = v.as_object()?;
        if m.get("v").and_then(|v| v.as_i64()) != Some(KEPT_VERSION) {
            return None;
        }
        let wait_src = m.get("wait_step")?.clone();
        let wait = WorkflowStep::from_value(&wait_src)?.signal_wait()?;
        let steps = m
            .get("steps")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(WorkflowStep::from_value).collect())
            .unwrap_or_default();
        let deadline = m.get("deadline_ms").and_then(|v| v.as_i64()).map(|ms| {
            let at = UNIX_EPOCH + Duration::from_millis(ms.max(0) as u64);
            let left = at.duration_since(SystemTime::now()).unwrap_or_default();
            Instant::now() + left
        });
        let traces = m
            .get("traces")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(StepExecutionTrace::from_value)
                    .collect()
            })
            .unwrap_or_default();
        let compensations = m
            .get("compensations")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|c| {
                        let cm = c.as_object()?;
                        Some(CompensationRecord {
                            step_id: text(cm, "step_id"),
                            compensation: text(cm, "compensation"),
                            payload: object(cm, "payload"),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Suspension {
            job_id: text(m, "job_id"),
            workflow_name: text(m, "workflow_name"),
            step_id: text(m, "step_id"),
            signal: text(m, "signal"),
            route: text(m, "route"),
            method: text(m, "method"),
            idem_key: text(m, "idem_key"),
            started_at: text(m, "started_at"),
            deadline,
            steps,
            data: object(m, "data"),
            output_data: m.get("output_data").and_then(|v| v.as_object()).cloned(),
            traces,
            compensations,
            wait,
            correlation: text(m, "correlation"),
            expires_at: m
                .get("expires_at")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            kept: true,
            wait_step: Some(Arc::new(wait_src)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::models::WorkflowBlueprint;

    #[test]
    fn a_kept_wait_reads_back_with_its_steps_and_deadline() {
        let bp = WorkflowBlueprint::from_yaml_str(
            r#"
workflow_name: refunds
version: "1.0.0"
steps:
  - id: step_wait
    await_signal:
      name: decision
      roles: [refund_manager]
      fields: {approved: boolean}
    timeout_seconds: 600
  - id: step_check
    condition:
      rule: "signal.data.approved == true"
      then_steps:
        - {id: step_pay, activity: PayRefund, compensation: Unpay}
"#,
        )
        .unwrap();
        let wait_step = bp.steps[0].clone();
        let susp = Suspension {
            job_id: "job_1".into(),
            workflow_name: "refunds".into(),
            step_id: "step_wait".into(),
            signal: "decision".into(),
            route: String::new(),
            method: String::new(),
            idem_key: String::new(),
            started_at: "2026-12-25T00:00:00Z".into(),
            deadline: Some(Instant::now() + Duration::from_secs(600)),
            steps: bp.steps[1..].to_vec(),
            data: json::parse_json_object(r#"{"order": "A-1"}"#).unwrap(),
            output_data: None,
            traces: vec![],
            compensations: vec![CompensationRecord {
                step_id: "step_hold".into(),
                compensation: "Release".into(),
                payload: ValueMap::new(),
            }],
            wait: wait_step.signal_wait().unwrap(),
            correlation: String::new(),
            expires_at: Some("2026-12-25T00:10:00Z".into()),
            kept: false,
            wait_step: wait_step.source.clone(),
        };
        let back = Suspension::from_kept(&susp.to_kept().unwrap()).unwrap();
        assert!(back.kept);
        assert_eq!(back.steps.len(), 1);
        assert_eq!(back.steps[0].get_then_steps()[0].activity, "PayRefund");
        assert_eq!(back.wait.roles, vec!["refund_manager".to_string()]);
        assert_eq!(back.wait.fields.len(), 1);
        assert_eq!(back.compensations[0].compensation, "Release");
        assert_eq!(back.data.get("order").and_then(|v| v.as_str()), Some("A-1"));
        let left = back
            .deadline
            .unwrap()
            .saturating_duration_since(Instant::now());
        assert!(left > Duration::from_secs(590) && left <= Duration::from_secs(600));

        // A step built in code has no map: the wait stays in memory only.
        let mut coded = susp.clone();
        coded.steps.push(WorkflowStep::default());
        assert!(coded.to_kept().is_none());
        // Another version isn't read.
        assert!(Suspension::from_kept(r#"{"v": 2}"#).is_none());
    }
}
