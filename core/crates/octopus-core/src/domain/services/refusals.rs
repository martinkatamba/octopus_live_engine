//! A request a middleware refuses is a job of its own (D48), as on Python's
//! engine: a failed job `job-mw-...` with the guard's error and code, kept in
//! the engine's store and listed with the other jobs. The answer carries its
//! ID in `X-Job-ID`, and the request's context gets it as `job_id`, so the
//! audit of an earlier middleware records it.

use std::sync::Arc;

use crate::adapters::outbound::YamlBlueprintRepository;
use crate::crypto::{new_job_id, now_utc};
use crate::domain::models::{ExecutionState, ExecutionStatus, StepExecutionTrace};
use crate::domain::ports::IBlueprintRepository;
use crate::domain::services::{
    declared_routes, Decision, Middleware, PipelineManager, RequestMeta, ResponseMeta,
};
use crate::json::{Value, ValueMap};
use crate::vmap;

/// The step a refusal's job failed at, as Python's engine names it.
pub const REFUSAL_STEP: &str = "ingress_guards";

/// A middleware whose refusals are recorded as jobs.
pub struct RecordsRefusals {
    inner: Arc<dyn Middleware>,
    /// The middleware's name, the failed step's activity.
    name: String,
    /// The blueprint that declared it: the job's workflow when the path is
    /// none of the blueprints' routes.
    declared_by: String,
    repo: Arc<YamlBlueprintRepository>,
    pipeline: Arc<PipelineManager>,
}

impl RecordsRefusals {
    pub fn new(
        inner: Arc<dyn Middleware>,
        name: &str,
        declared_by: &str,
        repo: Arc<YamlBlueprintRepository>,
        pipeline: Arc<PipelineManager>,
    ) -> Self {
        Self {
            inner,
            name: name.to_string(),
            declared_by: declared_by.to_string(),
            repo,
            pipeline,
        }
    }

    /// The workflow whose route the request was for: a declared route that
    /// matches the path and method, else an engine route
    /// (`/api/v<version>/<workflow>/...`), else the declaring blueprint.
    fn workflow_of(&self, method: &str, path: &str) -> String {
        let blueprints = self.repo.list_blueprints().unwrap_or_default();
        for route in declared_routes(&blueprints) {
            if route.method.eq_ignore_ascii_case(method) && path_matches(&route.route, path) {
                return route.workflow_name;
            }
        }
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        if parts.len() >= 3 && parts[0] == "api" && parts[1].starts_with('v') {
            if let Some(bp) = blueprints.iter().find(|bp| bp.workflow_name == parts[2]) {
                return bp.workflow_name.clone();
            }
        }
        self.declared_by.clone()
    }

    fn record(&self, req: &RequestMeta, status: u16, body: &[u8]) -> String {
        let job_id = format!("job-mw-{}", new_job_id().trim_start_matches("job_"));
        let answer = Value::parse_json(&String::from_utf8_lossy(body)).ok();
        let text = |key: &str| {
            answer
                .as_ref()
                .and_then(|a| a.get(key))
                .and_then(|v| v.as_str())
                .map(str::to_string)
        };
        let error = text("error").unwrap_or_else(|| self.name.clone());
        let message = text("detail")
            .or_else(|| text("message"))
            .unwrap_or_else(|| format!("Refused by {}", self.name));
        let now = now_utc();
        let refusal = vmap! {
            "exception" => error.clone(),
            "error" => error.clone(),
            "status_code" => status as i64,
            "path" => req.path,
            "method" => req.method,
            "client_host" => req.client_ip,
        };
        let state = ExecutionState {
            job_id: job_id.clone(),
            workflow_name: self.workflow_of(req.method, req.path),
            status: ExecutionStatus::Failed,
            route: req.path.to_string(),
            method: req.method.to_string(),
            current_step_id: REFUSAL_STEP.to_string(),
            data: refusal.clone(),
            traces: vec![StepExecutionTrace {
                step_id: REFUSAL_STEP.to_string(),
                activity_name: self.name.clone(),
                status: "FAILED".to_string(),
                input_payload: refusal,
                output_payload: ValueMap::new(),
                error_message: message.clone(),
                attempts: 1,
                started_at: now.clone(),
                finished_at: now.clone(),
                ..Default::default()
            }],
            started_at: now.clone(),
            finished_at: Some(now),
            client_host: req.client_ip.to_string(),
            error: Some(message),
            error_code: Some(status as i32),
            error_type: Some(error),
            status_code: Some(status as i32),
            ..Default::default()
        };
        // The answer doesn't wait on the store: a store that fails leaves
        // the refusal unrecorded, never a different answer.
        let _ = self.pipeline.state_store().save_state(state);
        job_id
    }
}

impl Middleware for RecordsRefusals {
    fn before(&self, req: &RequestMeta) -> Decision {
        let mut decision = self.inner.before(req);
        let refused = match &decision.respond {
            Some(r) if r.status >= 400 => Some((r.status, r.body.clone())),
            _ => None,
        };
        if let Some((status, body)) = refused {
            let job_id = self.record(req, status, &body);
            decision
                .headers
                .insert("X-Job-ID".to_string(), job_id.clone());
            decision
                .context
                .insert("job_id".to_string(), Value::String(job_id));
        }
        decision
    }

    fn after(&self, req: &RequestMeta, resp: &ResponseMeta) {
        self.inner.after(req, resp)
    }
}

/// Whether a declared route (`/orders/{id}`) matches a request's path.
fn path_matches(route: &str, path: &str) -> bool {
    let want: Vec<&str> = route.trim_matches('/').split('/').collect();
    let got: Vec<&str> = path.trim_matches('/').split('/').collect();
    want.len() == got.len()
        && want
            .iter()
            .zip(&got)
            .all(|(w, g)| (w.starts_with('{') && w.ends_with('}') && !g.is_empty()) || w == g)
}

#[cfg(test)]
mod tests {
    use super::path_matches;

    #[test]
    fn a_declared_route_matches_its_paths() {
        assert!(path_matches("/api/orders/{id}", "/api/orders/o-1"));
        assert!(path_matches("/api/orders", "/api/orders/"));
        assert!(!path_matches("/api/orders/{id}", "/api/orders"));
        assert!(!path_matches("/api/orders/{id}", "/api/orders/"));
        assert!(!path_matches("/api/orders", "/api/carts"));
    }
}
