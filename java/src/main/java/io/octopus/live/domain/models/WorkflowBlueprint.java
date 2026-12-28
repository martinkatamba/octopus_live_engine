package io.octopus.live.domain.models;

import com.fasterxml.jackson.annotation.JsonIgnoreProperties;
import com.fasterxml.jackson.annotation.JsonProperty;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

@JsonIgnoreProperties(ignoreUnknown = true)
public class WorkflowBlueprint {
    @JsonProperty("workflow_name")
    private String workflowName;
    private String version = "1.0.0";
    private String namespace = "default";
    private String description = "";
    private String mode = "sync";
    @JsonProperty("compensation_mode")
    private String compensationMode = "sync";
    @JsonProperty("allowed_initiator_roles")
    private List<String> allowedInitiatorRoles = new ArrayList<>();
    // How the auth middlewares covering a path combine (D30): all (the default when empty) or any.
    private String auth = "";
    private List<MiddlewareConfig> middlewares = new ArrayList<>();
    private List<WorkflowStep> steps = new ArrayList<>();
    private List<ApiEndpointConfig> api = new ArrayList<>();
    private Map<String, Object> persistence = new HashMap<>();
    private Map<String, Object> metadata = new HashMap<>();
    private MaskingConfig masking;
    private TelemetryConfig telemetry;
    private MaskingConfig redaction;
    @JsonProperty("error_handling")
    private ErrorHandlingConfig errorHandling;
    @JsonProperty("global_exception_handler")
    private GlobalExceptionHandlerConfig globalExceptionHandler;

    public MaskingConfig getMasking() { return masking; }
    public void setMasking(MaskingConfig masking) { this.masking = masking; }
    public TelemetryConfig getTelemetry() { return telemetry; }
    public void setTelemetry(TelemetryConfig telemetry) { this.telemetry = telemetry; }
    public MaskingConfig getRedaction() { return redaction; }
    public void setRedaction(MaskingConfig redaction) { this.redaction = redaction; }
    public ErrorHandlingConfig getErrorHandling() { return errorHandling; }
    public void setErrorHandling(ErrorHandlingConfig errorHandling) { this.errorHandling = errorHandling; }
    public GlobalExceptionHandlerConfig getGlobalExceptionHandler() {
        if (globalExceptionHandler != null) return globalExceptionHandler;
        return errorHandling != null ? errorHandling.getGlobalHandler() : null;
    }
    public void setGlobalExceptionHandler(GlobalExceptionHandlerConfig globalExceptionHandler) { this.globalExceptionHandler = globalExceptionHandler; }

    public String getWorkflowName() { return workflowName; }
    public void setWorkflowName(String workflowName) { this.workflowName = workflowName; }
    public String getVersion() { return version; }
    public void setVersion(String version) { this.version = version; }
    public String getNamespace() { return namespace; }
    public void setNamespace(String namespace) { this.namespace = namespace; }
    public String getDescription() { return description; }
    public void setDescription(String description) { this.description = description; }
    public String getMode() { return mode; }
    public void setMode(String mode) { this.mode = mode; }
    public String getCompensationMode() { return compensationMode; }
    public void setCompensationMode(String compensationMode) { this.compensationMode = compensationMode; }
    public Map<String, Object> getPersistence() { return persistence; }
    public void setPersistence(Map<String, Object> persistence) { this.persistence = persistence != null ? persistence : new HashMap<>(); }
    public List<String> getAllowedInitiatorRoles() { return allowedInitiatorRoles; }
    public void setAllowedInitiatorRoles(List<String> allowedInitiatorRoles) { this.allowedInitiatorRoles = allowedInitiatorRoles; }
    public String getAuth() { return auth; }
    public void setAuth(String auth) { this.auth = auth != null ? auth : ""; }

    /**
     * Refuses the keys this engine won't run, so they fail when the blueprint
     * loads instead of being ignored. The core and the Go SDK refuse
     * {@code allowed_initiator_roles} the same way.
     *
     * @throws IllegalArgumentException naming the key and what to use instead
     */
    public void validate() {
        if (allowedInitiatorRoles != null && !allowedInitiatorRoles.isEmpty()) {
            throw new IllegalArgumentException("blueprint \"" + workflowName + "\": allowed_initiator_roles is not supported;"
                + " use an auth middleware, such as BearerAuthAndClaimsMiddleware with RoleAuthorizationMiddleware");
        }
        if (persistence != null) {
            Object store = persistence.get("store") != null ? persistence.get("store") : persistence.get("type");
            if (store != null && isSqlite(store.toString())) {
                throw new IllegalArgumentException("blueprint \"" + workflowName + "\": " + SQLITE_REFUSED);
            }
        }
        refuseSignalWaits(steps);
        checkSettleSteps(steps);
        if (api != null) {
            for (ApiEndpointConfig ep : api) {
                if (ep != null) {
                    refuseSignalWaits(ep.getSteps());
                    checkSettleSteps(ep.getSteps());
                }
            }
            // D43, D45: a route's files, refused when they're wrong, never ignored.
            for (ApiEndpointConfig ep : api) {
                if (ep == null) continue;
                String m = ep.getMethod() != null && !ep.getMethod().isBlank() ? ep.getMethod().toUpperCase(java.util.Locale.ROOT) : "POST";
                try {
                    ep.files = io.octopus.live.uploads.FileSpec.parse(ep.rawFiles, "route " + m + " " + ep.getRoute(), m);
                } catch (IllegalArgumentException e) {
                    throw new IllegalArgumentException("blueprint \"" + workflowName + "\": " + e.getMessage());
                }
            }
        }
        io.octopus.live.domain.services.ConditionEvaluator.validateBlueprintConditions(this);
        io.octopus.live.domain.services.middleware.Caller.validateBlueprint(this);
    }

    /**
     * Refuses {@code await_signal} and {@code human_step}, wherever the step
     * is. Java doesn't wait for signals yet (D24): the job would go on, and
     * the steps after the wait would run without the signal.
     */
    private void refuseSignalWaits(List<WorkflowStep> list) {
        if (list == null) return;
        for (WorkflowStep step : list) {
            if (step == null) continue;
            String key = null;
            if (step.getAwaitSignal() != null && !step.getAwaitSignal().toString().isBlank()) key = "await_signal";
            else if (step.getHumanStep() != null && !step.getHumanStep().isBlank()) key = "human_step";
            if (key != null) {
                throw new IllegalArgumentException("blueprint \"" + workflowName + "\", step \"" + step.getId() + "\": "
                    + key + " is not supported yet (decision D24): the job wouldn't wait, so the steps after it would"
                    + " run without the signal. Split the workflow at this step instead, and start the second part"
                    + " when the signal arrives");
            }
            refuseSignalWaits(step.getThenSteps());
            refuseSignalWaits(step.getElseSteps());
        }
    }

    /**
     * Refuses what a settle step can't do (decision D29), as the core does,
     * naming the step: a {@code status_code} outside 200-299 or on a step that
     * doesn't settle, and a condition or branches on a settle step (it
     * settles before any condition is checked).
     */
    private void checkSettleSteps(List<WorkflowStep> list) {
        if (list == null) return;
        for (WorkflowStep step : list) {
            if (step == null) continue;
            String where = "blueprint \"" + workflowName + "\" step \"" + step.getId() + "\"";
            Integer code = step.getStatusCode();
            if (code != null && step.isCompensate() && !step.settles()) {
                // D34: a compensate step's code is its rollback's answer.
                if (code < 400 || code > 599) {
                    throw new IllegalArgumentException(where + ": a compensate step's status_code must be from 400 to 599;"
                        + " a rolled-back job is a failure");
                }
            } else if (code != null) {
                if (!step.settles()) {
                    throw new IllegalArgumentException(where + ": status_code is only for a settle, terminate or compensate step");
                }
                if (code < 200 || code > 299) {
                    throw new IllegalArgumentException(where + ": a settle step's status_code must be from 200 to 299;"
                        + " a settled job is COMPLETED, and a failure takes its code from exceptions");
                }
            }
            if (step.settles()) {
                List<String> keys = new ArrayList<>();
                if (step.getCondition() != null) keys.add("condition");
                if (step.getConditions() != null) keys.add("conditions");
                if (step.getBranchingStep() != null && !step.getBranchingStep().isBlank()) keys.add("branching_step");
                if (!step.getThenSteps().isEmpty()) keys.add("then_steps");
                if (!step.getElseSteps().isEmpty()) keys.add("else_steps");
                if (!keys.isEmpty()) {
                    throw new IllegalArgumentException(where + ": a settle or terminate step can't have "
                        + String.join(", ", keys) + "; it settles before any condition is checked. To settle only"
                        + " sometimes, put the settle step in a branch: then_steps: [{id: stop, settle: true}]");
                }
            }
            checkSettleSteps(step.getThenSteps());
            checkSettleSteps(step.getElseSteps());
        }
    }

    /** Why {@code store: sqlite} is refused. */
    public static final String SQLITE_REFUSED = "the Java SDK has no SQLite store; use postgres, mysql, sqlserver"
        + " or redis, or leave persistence out to keep jobs in memory";

    /** Whether a store name means SQLite. */
    public static boolean isSqlite(String store) {
        String s = store.trim().toLowerCase();
        return s.equals("sqlite") || s.equals("sqlite3");
    }
    public List<MiddlewareConfig> getMiddlewares() { return middlewares; }
    public void setMiddlewares(List<MiddlewareConfig> middlewares) { this.middlewares = middlewares != null ? middlewares : new ArrayList<>(); }
    public List<WorkflowStep> getSteps() { return steps; }
    public void setSteps(List<WorkflowStep> steps) { this.steps = steps; }
    public List<ApiEndpointConfig> getApi() { return api; }
    
    @com.fasterxml.jackson.annotation.JsonSetter("api")
    public void setApiNode(com.fasterxml.jackson.databind.JsonNode node) {
        if (node == null || node.isNull()) {
            this.api = new ArrayList<>();
            return;
        }
        com.fasterxml.jackson.databind.ObjectMapper mapper = new com.fasterxml.jackson.databind.ObjectMapper()
                .configure(com.fasterxml.jackson.databind.DeserializationFeature.FAIL_ON_UNKNOWN_PROPERTIES, false);
        List<ApiEndpointConfig> list = new ArrayList<>();
        if (node.isArray()) {
            for (com.fasterxml.jackson.databind.JsonNode item : node) {
                try {
                    ApiEndpointConfig ep = mapper.treeToValue(item, ApiEndpointConfig.class);
                    if (ep != null) list.add(ep);
                } catch (Exception ignored) {}
            }
        } else if (node.isObject()) {
            com.fasterxml.jackson.databind.JsonNode epArray = null;
            if (node.has("endpoints") && node.get("endpoints").isArray()) {
                epArray = node.get("endpoints");
            } else if (node.has("routes") && node.get("routes").isArray()) {
                epArray = node.get("routes");
            }

            if (epArray != null) {
                String basePfx = node.has("base_prefix") ? node.get("base_prefix").asText() : (node.has("base_url") ? node.get("base_url").asText() : "/api");
                String apiVer = node.has("version") ? node.get("version").asText() : null;

                for (com.fasterxml.jackson.databind.JsonNode item : epArray) {
                    try {
                        ApiEndpointConfig ep = mapper.treeToValue(item, ApiEndpointConfig.class);
                        if (ep != null) {
                            list.add(ep);
                        }
                    } catch (Exception ignored) {}
                }
            } else {
                try {
                    ApiEndpointConfig ep = mapper.treeToValue(node, ApiEndpointConfig.class);
                    if (ep != null) list.add(ep);
                } catch (Exception ignored) {}
            }
        }
        this.api = list;
    }

    public void setApi(List<ApiEndpointConfig> api) { this.api = api != null ? api : new ArrayList<>(); }

    public void normalizeEndpoints() {
        if (this.api == null || this.api.isEmpty()) return;
        String wfName = this.workflowName != null ? this.workflowName.trim() : "";
        String ver = this.version != null ? this.version.trim() : "1.0.0";
        String verStr = ver.startsWith("v") || ver.startsWith("/") ? ver : "v" + ver;
        String prefix = "/api/" + verStr.replaceAll("^/+|/+$", "") + "/" + wfName.replaceAll("^/+|/+$", "");

        for (ApiEndpointConfig ep : this.api) {
            if (ep.getRoute() != null && !ep.getRoute().isEmpty()) {
                String r = ep.getRoute().trim();
                if (!r.startsWith("/api/") && !r.startsWith(prefix)) {
                    ep.setRoute(prefix + "/" + r.replaceAll("^/+", ""));
                }
            }
        }
    }
    public Map<String, Object> getMetadata() { return metadata; }
    public void setMetadata(Map<String, Object> metadata) { this.metadata = metadata; }

    public static class MaskConfigResult {
        private final List<String> fields;
        private final String maskValue;

        public MaskConfigResult(List<String> fields, String maskValue) {
            this.fields = fields;
            this.maskValue = maskValue;
        }

        public List<String> getFields() { return fields; }
        public String getMaskValue() { return maskValue; }
    }

    /**
     * What a step's payloads are masked with: every field masked anywhere in
     * the blueprint (a step's fields are hidden in every step, not only its
     * own), and the step's own mask_value when its masking sets one, else
     * the blueprint's. The live stream and traces use it (the tutorial's 16
     * and 17).
     */
    public MaskConfigResult stepMaskConfig(WorkflowStep step) {
        MaskConfigResult all = allMaskFields();
        String value = all.getMaskValue();
        if (step != null && step.getMasking() != null && step.getMasking().isEnabled()
                && step.getMasking().getMaskValue() != null && !step.getMasking().getMaskValue().trim().isEmpty()) {
            value = step.getMasking().getMaskValue();
        }
        return new MaskConfigResult(all.getFields(), value);
    }

    /**
     * The mask_value a stored trace is masked with: its step's own (a
     * {@code <step>.compensation} trace counts as its step's), found in
     * branches and declared routes too, else the blueprint's.
     */
    public String maskValueForStepId(String stepId) {
        String id = stepId != null && stepId.endsWith(".compensation")
                ? stepId.substring(0, stepId.length() - ".compensation".length()) : stepId;
        WorkflowStep step = findStep(steps, id);
        if (step == null && api != null) {
            for (ApiEndpointConfig ep : api) {
                if (ep != null && (step = findStep(ep.getSteps(), id)) != null) break;
            }
        }
        return stepMaskConfig(step).getMaskValue();
    }

    private static WorkflowStep findStep(List<WorkflowStep> stepList, String id) {
        if (stepList == null || id == null) return null;
        for (WorkflowStep s : stepList) {
            if (s == null) continue;
            if (id.equals(s.getId())) return s;
            WorkflowStep found = findStep(s.getThenSteps(), id);
            if (found == null) found = findStep(s.getElseSteps(), id);
            if (found != null) return found;
        }
        return null;
    }

    public MaskConfigResult getMaskConfig(WorkflowStep step) {
        java.util.Set<String> fieldSet = new java.util.TreeSet<>(String.CASE_INSENSITIVE_ORDER);
        String maskVal = "********";

        // 1. Global blueprint configs
        if (masking != null && masking.isEnabled()) {
            if (masking.getFields() != null) {
                for (String f : masking.getFields()) {
                    if (f != null && !f.trim().isEmpty()) fieldSet.add(f.trim());
                }
            }
            if (masking.getMaskValue() != null && !masking.getMaskValue().trim().isEmpty()) {
                maskVal = masking.getMaskValue();
            }
        }

        if (telemetry != null) {
            if (telemetry.getMasking() != null && telemetry.getMasking().isEnabled()) {
                if (telemetry.getMasking().getFields() != null) {
                    for (String f : telemetry.getMasking().getFields()) {
                        if (f != null && !f.trim().isEmpty()) fieldSet.add(f.trim());
                    }
                }
                if (telemetry.getMasking().getMaskValue() != null && !telemetry.getMasking().getMaskValue().trim().isEmpty()) {
                    maskVal = telemetry.getMasking().getMaskValue();
                }
            }
            if (telemetry.getMaskFields() != null) {
                for (String f : telemetry.getMaskFields()) {
                    if (f != null && !f.trim().isEmpty()) fieldSet.add(f.trim());
                }
            }
        }

        if (redaction != null && redaction.isEnabled()) {
            if (redaction.getFields() != null) {
                for (String f : redaction.getFields()) {
                    if (f != null && !f.trim().isEmpty()) fieldSet.add(f.trim());
                }
            }
            if (redaction.getMaskValue() != null && !redaction.getMaskValue().trim().isEmpty()) {
                maskVal = redaction.getMaskValue();
            }
        }

        // 2. Step-level override
        if (step != null) {
            if (step.getMaskFields() != null) {
                for (String f : step.getMaskFields()) {
                    if (f != null && !f.trim().isEmpty()) fieldSet.add(f.trim());
                }
            }
            if (step.getMask() != null) {
                for (String f : step.getMask()) {
                    if (f != null && !f.trim().isEmpty()) fieldSet.add(f.trim());
                }
            }
            if (step.getMasking() != null && step.getMasking().isEnabled()) {
                if (step.getMasking().getFields() != null) {
                    for (String f : step.getMasking().getFields()) {
                        if (f != null && !f.trim().isEmpty()) fieldSet.add(f.trim());
                    }
                }
                if (step.getMasking().getMaskValue() != null && !step.getMasking().getMaskValue().trim().isEmpty()) {
                    maskVal = step.getMasking().getMaskValue();
                }
            }
        }

        return new MaskConfigResult(new ArrayList<>(fieldSet), maskVal);
    }

    /**
     * Every field masked anywhere in the blueprint: the blueprint-wide lists
     * plus each step's own, in branches and declared routes too, with the
     * blueprint-wide mask value. The stored job, its events and the state
     * that execute returns are masked with these (decision D5).
     */
    public MaskConfigResult allMaskFields() {
        MaskConfigResult global = getMaskConfig(null);
        java.util.Set<String> fieldSet = new java.util.TreeSet<>(String.CASE_INSENSITIVE_ORDER);
        fieldSet.addAll(global.getFields());
        collectStepMaskFields(steps, fieldSet);
        if (api != null) {
            for (ApiEndpointConfig ep : api) {
                if (ep != null) collectStepMaskFields(ep.getSteps(), fieldSet);
            }
        }
        return new MaskConfigResult(new ArrayList<>(fieldSet), global.getMaskValue());
    }

    private void collectStepMaskFields(List<WorkflowStep> stepList, java.util.Set<String> fieldSet) {
        if (stepList == null) return;
        for (WorkflowStep step : stepList) {
            if (step == null) continue;
            fieldSet.addAll(getMaskConfig(step).getFields());
            collectStepMaskFields(step.getThenSteps(), fieldSet);
            collectStepMaskFields(step.getElseSteps(), fieldSet);
        }
    }

    @JsonIgnoreProperties(ignoreUnknown = true)
    public static class ApiEndpointConfig {
        private String route;
        private String method = "POST";
        @JsonProperty("input_model")
        private String inputModel;
        @JsonProperty("output_model")
        private String outputModel;
        @JsonProperty("status_code")
        private int statusCode = 200;
        private String summary;
        private String description;
        private List<String> tags = new ArrayList<>();
        private List<WorkflowStep> steps = new ArrayList<>();
        /** {@code files:} as the blueprint wrote it (D43, D45); {@link WorkflowBlueprint#validate()} reads it. */
        @JsonProperty("files")
        private Object rawFiles;
        /** The files the route takes, as multipart/form-data. */
        @com.fasterxml.jackson.annotation.JsonIgnore
        private List<io.octopus.live.uploads.FileSpec> files = new ArrayList<>();

        public Object getRawFiles() { return rawFiles; }
        public void setRawFiles(Object rawFiles) { this.rawFiles = rawFiles; }
        @com.fasterxml.jackson.annotation.JsonIgnore
        public List<io.octopus.live.uploads.FileSpec> getFiles() { return files; }

        public String getRoute() { return route; }
        public void setRoute(String route) { this.route = route; }
        public String getMethod() { return method; }
        public void setMethod(String method) { this.method = method; }
        public String getInputModel() { return inputModel; }
        public void setInputModel(String inputModel) { this.inputModel = inputModel; }
        public String getOutputModel() { return outputModel; }
        public void setOutputModel(String outputModel) { this.outputModel = outputModel; }
        public int getStatusCode() { return statusCode; }
        public void setStatusCode(int statusCode) { this.statusCode = statusCode; }
        public String getSummary() { return summary; }
        public void setSummary(String summary) { this.summary = summary; }
        public String getDescription() { return description; }
        public void setDescription(String description) { this.description = description; }
        public List<String> getTags() { return tags; }
        public void setTags(List<String> tags) { this.tags = tags; }
        public List<WorkflowStep> getSteps() { return steps; }
        public void setSteps(List<WorkflowStep> steps) { this.steps = steps; }
    }
}
