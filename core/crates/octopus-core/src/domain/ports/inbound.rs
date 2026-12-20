use crate::domain::models::{APIEndpointConfig, ExecutionState, WorkflowBlueprint};
use crate::json::ValueMap;

pub trait IWorkflowEngine: Send + Sync {
    fn execute_sync(
        &self,
        workflow_name: &str,
        payload: ValueMap,
    ) -> Result<ExecutionState, (Option<ExecutionState>, String)>;

    fn execute_endpoint_sync(
        &self,
        workflow_name: &str,
        endpoint: Option<&APIEndpointConfig>,
        route: &str,
        method: &str,
        payload: ValueMap,
    ) -> Result<ExecutionState, (Option<ExecutionState>, String)>;

    fn initiate_async(
        &self,
        workflow_name: &str,
        payload: ValueMap,
    ) -> Result<ExecutionState, String> {
        self.initiate_async_from(workflow_name, "", "", payload)
    }

    /// Starts the workflow in the background, recording where the request
    /// came from (`POST /initiate`'s path and method) on the job, as a
    /// declared route's job records its own.
    fn initiate_async_from(
        &self,
        workflow_name: &str,
        route: &str,
        method: &str,
        payload: ValueMap,
    ) -> Result<ExecutionState, String>;

    fn signal(
        &self,
        job_id: &str,
        name: &str,
        data: ValueMap,
        by: ValueMap,
    ) -> Result<ExecutionState, (Option<ExecutionState>, String)>;

    /// Delivers a webhook's signal the route has verified (D24): takes the
    /// wait of the job it names or correlates to, and resumes the job in the
    /// background; keeps it for a job that hasn't reached the wait yet.
    fn deliver_webhook(
        &self,
        delivery: crate::domain::models::WebhookDelivery,
    ) -> Result<crate::domain::models::WebhookOutcome, String> {
        let _ = delivery;
        Err("this engine doesn't take webhook signals".to_string())
    }

    fn stream_events(
        &self,
        job_id: &str,
    ) -> Result<crate::domain::ports::EventSubscription, String>;

    fn get_execution_state(&self, job_id: &str) -> Result<ExecutionState, String>;

    fn list_execution_states(
        &self,
        workflow_name: &str,
        limit: usize,
    ) -> Result<Vec<ExecutionState>, String>;
}

pub trait IVisualizerCompiler: Send + Sync {
    fn compile_x6_diagram(
        &self,
        workflow_name: &str,
        job_id: Option<&str>,
        route: Option<&str>,
        method: Option<&str>,
    ) -> Result<ValueMap, String>;

    fn list_blueprints(&self) -> Result<Vec<WorkflowBlueprint>, String>;
}
