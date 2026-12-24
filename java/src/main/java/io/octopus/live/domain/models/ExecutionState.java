package io.octopus.live.domain.models;

import com.fasterxml.jackson.annotation.JsonIgnore;
import com.fasterxml.jackson.annotation.JsonProperty;
import java.time.Instant;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

public class ExecutionState {
    @JsonProperty("job_id")
    private String jobId;
    @JsonProperty("workflow_name")
    private String workflowName;
    private ExecutionStatus status = ExecutionStatus.IDLE;
    private String route;
    private String method;
    @JsonProperty("current_step_id")
    private String currentStepId;
    @JsonProperty("current_index")
    private int currentIndex;
    @JsonProperty("total_steps")
    private int totalSteps;
    private Map<String, Object> data = new HashMap<>();
    @JsonProperty("output_data")
    private Map<String, Object> outputData;
    private List<StepExecutionTrace> traces = new ArrayList<>();
    @JsonProperty("started_at")
    private String startedAt = Instant.now().toString();
    @JsonProperty("finished_at")
    private String finishedAt;
    @JsonProperty("client_host")
    private String clientHost;
    @JsonProperty("duration_ms")
    private Double durationMs;
    private String error;
    @JsonProperty("error_code")
    private Integer errorCode;
    @JsonProperty("error_type")
    private String errorType;
    /**
     * The HTTP code the request that ran the job was answered with (decision
     * D29): a declared route's or its settle step's, the failure's, or 202
     * for /initiate. Null until the job is answered, and for one started from
     * code.
     */
    @JsonProperty("status_code")
    private Integer statusCode;
    /**
     * The headers of the exceptions entry or global handler that mapped the
     * job's failure, which its answer carries (the tutorial's issue 1).
     */
    @JsonProperty("error_headers")
    @com.fasterxml.jackson.annotation.JsonInclude(com.fasterxml.jackson.annotation.JsonInclude.Include.NON_EMPTY)
    private Map<String, String> errorHeaders = new java.util.LinkedHashMap<>();
    /** The declared route's own code while its request runs the job; never stored. */
    @JsonIgnore
    private int routeStatusCode;
    /**
     * The real (unmasked) output a declared {@code api:} route responds with
     * (decision D5). Only the state that execute returns carries it; it is
     * never serialized, stored or published.
     */
    @JsonIgnore
    private Map<String, Object> routeOutput;
    /**
     * Whether execute answered a repeat of a stored job (decision D32): the
     * host saves nothing over it. Never serialized or stored.
     */
    @JsonIgnore
    private boolean replayed;

    public String getJobId() { return jobId; }
    public void setJobId(String jobId) { this.jobId = jobId; }
    public String getWorkflowName() { return workflowName; }
    public void setWorkflowName(String workflowName) { this.workflowName = workflowName; }
    public ExecutionStatus getStatus() { return status; }
    public void setStatus(ExecutionStatus status) { this.status = status; }
    public String getRoute() { return route; }
    public void setRoute(String route) { this.route = route; }
    public String getMethod() { return method; }
    public void setMethod(String method) { this.method = method; }
    public String getCurrentStepId() { return currentStepId; }
    public void setCurrentStepId(String currentStepId) { this.currentStepId = currentStepId; }
    public int getCurrentIndex() { return currentIndex; }
    public void setCurrentIndex(int currentIndex) { this.currentIndex = currentIndex; }
    public int getTotalSteps() { return totalSteps; }
    public void setTotalSteps(int totalSteps) { this.totalSteps = totalSteps; }
    public Map<String, Object> getData() { return data; }
    public void setData(Map<String, Object> data) { this.data = data; }
    public Map<String, Object> getOutputData() { return outputData; }
    public void setOutputData(Map<String, Object> outputData) { this.outputData = outputData; }
    public List<StepExecutionTrace> getTraces() { return traces; }
    public void setTraces(List<StepExecutionTrace> traces) { this.traces = traces; }
    public String getStartedAt() { return startedAt; }
    public void setStartedAt(String startedAt) { this.startedAt = startedAt; }
    public String getFinishedAt() { return finishedAt; }
    public void setFinishedAt(String finishedAt) { this.finishedAt = finishedAt; }
    public String getClientHost() { return clientHost; }
    public void setClientHost(String clientHost) { this.clientHost = clientHost; }
    public Double getDurationMs() { return durationMs; }
    public void setDurationMs(Double durationMs) { this.durationMs = durationMs; }
    public String getError() { return error; }
    public void setError(String error) { this.error = error; }
    public Integer getErrorCode() { return errorCode; }
    public void setErrorCode(Integer errorCode) { this.errorCode = errorCode; }
    public Map<String, String> getErrorHeaders() { return errorHeaders; }
    public void setErrorHeaders(Map<String, String> errorHeaders) {
        this.errorHeaders = errorHeaders != null ? new java.util.LinkedHashMap<>(errorHeaders) : new java.util.LinkedHashMap<>();
    }
    public String getErrorType() { return errorType; }
    public void setErrorType(String errorType) { this.errorType = errorType; }
    public Integer getStatusCode() { return statusCode; }
    public void setStatusCode(Integer statusCode) { this.statusCode = statusCode; }
    @JsonIgnore
    public int getRouteStatusCode() { return routeStatusCode; }
    @JsonIgnore
    public void setRouteStatusCode(int routeStatusCode) { this.routeStatusCode = routeStatusCode; }

    /** The trace activity of the step that settled a job. */
    public static final String SETTLE_ACTIVITY = "terminate_settle";

    /**
     * Whether a compensation failed while the job rolled back (D34): a
     * {@code <step>.compensation} trace that is FAILED. The status stays
     * ROLLED_BACK; this says the undo didn't complete.
     */
    public boolean compensationFailed() {
        if (traces == null) return false;
        for (StepExecutionTrace t : traces) {
            if (t != null && "FAILED".equals(t.getStatus()) && t.getStepId() != null && t.getStepId().endsWith(".compensation")) {
                return true;
            }
        }
        return false;
    }

    /** The trace of the settle (or terminate) step that ended the job, when it completed by settling. */
    public StepExecutionTrace settledBy() {
        if (status != ExecutionStatus.COMPLETED || traces == null) return null;
        for (int i = traces.size() - 1; i >= 0; i--) {
            StepExecutionTrace t = traces.get(i);
            if (t != null && SETTLE_ACTIVITY.equals(t.getActivityName())) return t;
        }
        return null;
    }

    /** A failed job's answer: its error code, else 500. */
    public int failureCode() {
        return errorCode != null && errorCode > 0 ? errorCode : 500;
    }

    /**
     * The code a request that ran the job answers with (decision D29): the
     * code the job recorded (a repeated job id answers as the first request
     * did), a failure's code, the settle step's code, else {@code routeCode}.
     */
    public int answerCode(int routeCode) {
        if (statusCode != null && statusCode > 0) return statusCode;
        if (status == ExecutionStatus.FAILED || status == ExecutionStatus.ROLLED_BACK) return failureCode();
        StepExecutionTrace settle = settledBy();
        if (settle != null && settle.getOutputPayload() != null
                && settle.getOutputPayload().get("status_code") instanceof Number n && n.intValue() > 0) {
            return n.intValue();
        }
        return routeCode;
    }

    /** Records the code a declared route's request answers with, once, as the job ends. */
    public void recordAnswerCode() {
        if (statusCode == null && routeStatusCode > 0) statusCode = answerCode(routeStatusCode);
    }
    @JsonIgnore
    public Map<String, Object> getRouteOutput() { return routeOutput; }
    @JsonIgnore
    public void setRouteOutput(Map<String, Object> routeOutput) { this.routeOutput = routeOutput; }
    @JsonIgnore
    public boolean isReplayed() { return replayed; }
    @JsonIgnore
    public void setReplayed(boolean replayed) { this.replayed = replayed; }

    /**
     * A copy of this state with its own trace list and trace objects, but
     * without the route output. The data maps are shared; callers that change
     * them replace them instead.
     */
    public ExecutionState copyWithoutRouteOutput() {
        ExecutionState cp = new ExecutionState();
        cp.jobId = jobId;
        cp.workflowName = workflowName;
        cp.status = status;
        cp.route = route;
        cp.method = method;
        cp.currentStepId = currentStepId;
        cp.currentIndex = currentIndex;
        cp.totalSteps = totalSteps;
        cp.data = data;
        cp.outputData = outputData;
        cp.traces = new ArrayList<>(traces != null ? traces.size() : 0);
        if (traces != null) {
            for (StepExecutionTrace t : traces) cp.traces.add(t != null ? t.copy() : null);
        }
        cp.startedAt = startedAt;
        cp.finishedAt = finishedAt;
        cp.clientHost = clientHost;
        cp.durationMs = durationMs;
        cp.error = error;
        cp.errorCode = errorCode;
        cp.errorType = errorType;
        cp.statusCode = statusCode;
        cp.errorHeaders = new java.util.LinkedHashMap<>(errorHeaders != null ? errorHeaders : Map.of());
        cp.routeStatusCode = routeStatusCode;
        return cp;
    }
}
