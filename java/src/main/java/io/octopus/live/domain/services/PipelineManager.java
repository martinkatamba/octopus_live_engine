package io.octopus.live.domain.services;

import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.models.ExecutionStatus;
import io.octopus.live.domain.models.LiveEvent;
import io.octopus.live.domain.models.MiddlewareExceptionConfig;
import io.octopus.live.domain.models.StepExecutionTrace;
import io.octopus.live.domain.models.WorkflowBlueprint;
import io.octopus.live.domain.models.WorkflowStep;
import io.octopus.live.domain.ports.IActivityExecutor;
import io.octopus.live.domain.ports.IBlueprintRepository;
import io.octopus.live.domain.ports.ILiveWorkflowUseCase;
import io.octopus.live.domain.ports.IStateStore;
import io.octopus.live.domain.services.middleware.ActivityTimeoutException;
import io.octopus.live.domain.services.middleware.OctopusMiddlewareException;

import com.fasterxml.jackson.databind.ObjectMapper;
import com.fasterxml.jackson.databind.SerializationFeature;

import java.io.PrintWriter;
import java.io.StringWriter;
import java.time.Instant;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import java.util.concurrent.Flow;

import io.octopus.live.domain.ports.IAsyncActivityDispatcher;
import io.octopus.live.adapters.outbound.InMemoryAsyncActivityDispatcher;

public class PipelineManager implements ILiveWorkflowUseCase {
    private final IBlueprintRepository blueprintRepo;
    private final IActivityExecutor activityExecutor;
    private final IStateStore stateStore;
    private final IAsyncActivityDispatcher asyncDispatcher;
    private final ConditionEvaluator conditionEvaluator;
    private final SagaManager sagaManager;
    private final IdempotencyManager idempotencyManager;
    /** The job IDs running here (decision D32): claimed before a run, released when it ends. */
    private final Set<String> claims = ConcurrentHashMap.newKeySet();

    /**
     * The data key a job keeps who started it and what they sent (decision
     * D32). Answers and the visualizer leave it out; activities see it.
     */
    public static final String JOB_ORIGIN = "_job_origin";
    /** The data key listing the ids of the files a request uploaded (D44): the engine sets it, a client can't. */
    public static final String UPLOADS = "_uploads";
    private static final ObjectMapper CANONICAL = new ObjectMapper()
            .configure(SerializationFeature.ORDER_MAP_ENTRIES_BY_KEYS, true);

    /** Async outcomes by "jobId|stepId", oldest first; at most MAX_ASYNC_OUTCOMES. */
    private final LinkedHashMap<String, AsyncOutcome> asyncOutcomes = new LinkedHashMap<>();
    private static final int MAX_ASYNC_OUTCOMES = 2000;
    /** Serializes saves, so a finished async step and the running job don't overwrite each other. */
    private final Object saveLock = new Object();

    private record AsyncOutcome(Map<String, Object> result, String error, String at) {}

    public PipelineManager(
            IBlueprintRepository blueprintRepo,
            IActivityExecutor activityExecutor,
            IStateStore stateStore
    ) {
        this(blueprintRepo, activityExecutor, stateStore, new InMemoryAsyncActivityDispatcher());
    }

    public PipelineManager(
            IBlueprintRepository blueprintRepo,
            IActivityExecutor activityExecutor,
            IStateStore stateStore,
            IAsyncActivityDispatcher asyncDispatcher
    ) {
        this.blueprintRepo = blueprintRepo;
        this.activityExecutor = activityExecutor;
        this.stateStore = stateStore;
        this.asyncDispatcher = asyncDispatcher != null ? asyncDispatcher : new InMemoryAsyncActivityDispatcher();
        this.conditionEvaluator = new ConditionEvaluator();
        this.sagaManager = new SagaManager(activityExecutor);
        this.idempotencyManager = new IdempotencyManager();
        this.asyncDispatcher.setCompletionHook(this::onAsyncDone);
    }

    @Override
    public ExecutionState executeSync(String workflowName, Map<String, Object> payload) {
        return executeEndpointSync(workflowName, null, "", "", payload);
    }

    @Override
    public ExecutionState executeEndpointSync(
            String workflowName,
            WorkflowBlueprint.ApiEndpointConfig endpoint,
            String route,
            String method,
            Map<String, Object> payload
    ) {
        return execute(workflowName, endpoint, route, method, payload, null, null, false);
    }

    /**
     * Runs a job for a request that isn't a declared route (/execute),
     * recording where it came from on it, so a repeat of the request is
     * recognised (decision D32).
     */
    public ExecutionState executeFrom(String workflowName, String route, String method, String clientHost,
                                      Map<String, Object> payload) {
        return execute(workflowName, null, "", "", payload, new Origin(route, method, clientHost), null, false);
    }

    /** Where a job was started from, recorded on it instead of the route matched (/initiate). */
    private record Origin(String route, String method, String clientHost) {}

    /**
     * Runs a job. A job ID the engine already has replays or is refused
     * (decision D32): a refusal throws {@link JobIdRefusalException}, a
     * replayed failure {@link ReplayedFailureException}, and a replay comes
     * back {@linkplain ExecutionState#isReplayed() marked}. {@code claimed}:
     * the ID was checked and claimed already, as /initiate does before its run.
     */
    private ExecutionState execute(
            String workflowName,
            WorkflowBlueprint.ApiEndpointConfig endpoint,
            String route,
            String method,
            Map<String, Object> payload,
            Origin origin,
            Integer answered,
            boolean claimed
    ) {
        WorkflowBlueprint blueprint = blueprintRepo.getBlueprint(workflowName);
        if (blueprint == null) {
            throw new IllegalArgumentException("Workflow blueprint '" + workflowName + "' not found.");
        }

        String jobId = payload != null && payload.get("job_id") != null && !payload.get("job_id").toString().isBlank()
                ? payload.get("job_id").toString()
                : JobIds.newJobId();
        String[] place = requestPlace(blueprint, endpoint, route, method, origin);
        String idemKey = replayKey(workflowName, place[0], place[1], jobId);
        Map<String, Object> jobOrigin = requestOrigin(payload);
        if (!claimed) {
            ExecutionState repeat = claimJobId(blueprint, jobId, idemKey, place[0], place[1], jobOrigin);
            if (repeat != null) return repeat;
        }
        Map<String, Object> runPayload = payload != null ? new HashMap<>(payload) : new HashMap<>();
        runPayload.put("job_id", jobId);
        runPayload.put(JOB_ORIGIN, jobOrigin);
        try {
            return runJob(blueprint, workflowName, endpoint, route, method, runPayload, origin, answered, idemKey);
        } finally {
            claims.remove(jobId);
        }
    }

    private static String replayKey(String workflowName, String route, String method, String jobId) {
        return workflowName + "|" + (method != null ? method.toUpperCase() : "") + "|" + (route != null ? route : "") + "|" + jobId;
    }

    /** The declared route a request matched, if any. */
    private static WorkflowBlueprint.ApiEndpointConfig targetEndpoint(WorkflowBlueprint blueprint,
            WorkflowBlueprint.ApiEndpointConfig endpoint, String route, String method) {
        if (endpoint == null && route != null && !route.isBlank() && blueprint.getApi() != null) {
            for (WorkflowBlueprint.ApiEndpointConfig ep : blueprint.getApi()) {
                if (route.equalsIgnoreCase(ep.getRoute()) || route.endsWith(ep.getRoute()) || ep.getRoute().endsWith(route)) {
                    if (method == null || method.isBlank() || ep.getMethod() == null || method.equalsIgnoreCase(ep.getMethod())) {
                        return ep;
                    }
                }
            }
        }
        return endpoint;
    }

    /** The route and method a job records: the request's, else its declared route's, else where it started. */
    private static String[] requestPlace(WorkflowBlueprint blueprint, WorkflowBlueprint.ApiEndpointConfig endpoint,
                                         String route, String method, Origin origin) {
        WorkflowBlueprint.ApiEndpointConfig target = targetEndpoint(blueprint, endpoint, route, method);
        String reqRoute = (route != null && !route.isBlank()) ? route : (target != null ? target.getRoute() : "");
        String reqMethod = (method != null && !method.isBlank()) ? method : (target != null ? target.getMethod() : "");
        if (origin != null) {
            if (origin.route() != null) reqRoute = origin.route();
            if (origin.method() != null) reqMethod = origin.method();
        }
        return new String[] {reqRoute, reqMethod};
    }

    /**
     * Who sent a request and what (decision D32). The caller is what auth
     * middleware recorded (D30): {@code _injected_auth},
     * {@code _injected_client_id} and the verified claims' {@code sub} as
     * {@code user_id}, each null when nobody authenticated. The fingerprint
     * is the SHA-256 of the client's fields as JSON with sorted keys: every
     * key but {@code job_id}, {@code client_ip}, {@code client_host}, those
     * starting with {@code _}, which the engine and its middleware own, and
     * those holding what middleware recorded for them, under
     * {@code _injected_<key>} or in {@code _auth_claims} (a token's claims
     * copied under their bare names, whose {@code iat} and {@code exp}
     * change with every token).
     */
    @SuppressWarnings("unchecked")
    public static Map<String, Object> requestOrigin(Map<String, Object> payload) {
        Map<String, Object> sent = new java.util.TreeMap<>();
        Object userId = null;
        Map<String, Object> caller = new LinkedHashMap<>();
        if (payload != null) {
            Map<?, ?> claims = payload.get("_auth_claims") instanceof Map<?, ?> m ? m : Map.of();
            // A file the request uploaded counts as the client sent it: its
            // descriptor without the id the engine gave it (D44).
            java.util.Set<Object> listed = new java.util.HashSet<>();
            if (payload.get(UPLOADS) instanceof List<?> ids) {
                for (Object id : ids) if (id instanceof String) listed.add(id);
            }
            for (Map.Entry<String, Object> e : payload.entrySet()) {
                String k = e.getKey();
                if (k.startsWith("_") || "job_id".equals(k) || "client_ip".equals(k) || "client_host".equals(k)) continue;
                if (fromMiddleware(payload, claims, k, e.getValue())) continue;
                sent.put(k, asSent(e.getValue(), listed));
            }
            userId = claims.get("sub");
            caller.put("auth", payload.get("_injected_auth"));
            caller.put("client_id", payload.get("_injected_client_id"));
        } else {
            caller.put("auth", null);
            caller.put("client_id", null);
        }
        caller.put("user_id", userId);
        Map<String, Object> origin = new LinkedHashMap<>();
        origin.put("caller", caller);
        origin.put("sha256", sha256(canonical(sent)));
        return origin;
    }

    /** An uploaded file as the client sent it: its descriptor without a listed id (D44). */
    private static Object asSent(Object value, java.util.Set<Object> listed) {
        if (value instanceof Map<?, ?> d && d.containsKey("id") && listed.contains(d.get("id"))) {
            Map<Object, Object> out = new LinkedHashMap<>(d);
            out.remove("id");
            return out;
        }
        if (value instanceof List<?> items) {
            List<Object> out = new java.util.ArrayList<>(items.size());
            for (Object x : items) out.add(asSent(x, listed));
            return out;
        }
        return value;
    }

    /** Whether a key holds what middleware recorded for it (decision D32). */
    private static boolean fromMiddleware(Map<String, Object> payload, Map<?, ?> claims, String k, Object v) {
        String json = canonical(v);
        return (payload.containsKey("_injected_" + k) && canonical(payload.get("_injected_" + k)).equals(json))
                || (claims.containsKey(k) && canonical(claims.get(k)).equals(json));
    }

    private static String canonical(Object value) {
        try {
            return CANONICAL.writeValueAsString(value);
        } catch (Exception e) {
            return String.valueOf(value);
        }
    }

    private static String sha256(String text) {
        try {
            byte[] digest = java.security.MessageDigest.getInstance("SHA-256")
                    .digest(text.getBytes(java.nio.charset.StandardCharsets.UTF_8));
            StringBuilder hex = new StringBuilder();
            for (byte b : digest) hex.append(String.format("%02x", b));
            return hex.toString();
        } catch (java.security.NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }

    /**
     * Checks a job ID before a run (decision D32). A new ID is claimed for
     * the run, which releases it when it ends, and null comes back. An ID the
     * engine already has (running here, in the replay cache, or in the job
     * store) is a repeat: the first answer for the same caller sending the
     * same request, a refusal otherwise. Nothing is run or saved for a
     * repeat, so a stored job is never overwritten.
     */
    private ExecutionState claimJobId(WorkflowBlueprint blueprint, String jobId, String idemKey,
                                      String route, String method, Map<String, Object> origin) {
        // Claimed before the store is read, so a second request meanwhile sees it.
        boolean claimedNow = claims.add(jobId);
        ExecutionState cached = idempotencyManager.get(idemKey);
        ExecutionState existing = cached;
        if (existing == null) {
            try {
                existing = stateStore.getState(jobId);
            } catch (RuntimeException e) {
                existing = null;
            }
        }
        if (existing == null) {
            if (claimedNow) return null;
            throw new JobIdRefusalException(JobIdRefusalException.IN_PROGRESS, jobId);
        }
        if (claimedNow) claims.remove(jobId);

        // Another workflow's or route's job, or one stored before D32 (no
        // origin to compare): in use, and nothing about it is shown.
        boolean samePlace = blueprint.getWorkflowName().equals(existing.getWorkflowName())
                && Objects.equals(nullToEmpty(existing.getRoute()), nullToEmpty(route))
                && nullToEmpty(existing.getMethod()).equalsIgnoreCase(nullToEmpty(method));
        Object first = existing.getData() != null ? existing.getData().get(JOB_ORIGIN) : null;
        if (!samePlace || !(first instanceof Map<?, ?> firstOrigin)
                || !canonical(firstOrigin.get("caller")).equals(canonical(origin.get("caller")))) {
            throw new JobIdRefusalException(JobIdRefusalException.IN_USE, jobId);
        }
        if (!Objects.equals(firstOrigin.get("sha256"), origin.get("sha256"))) {
            throw new JobIdRefusalException(JobIdRefusalException.REUSED, jobId);
        }
        switch (existing.getStatus()) {
            case COMPLETED -> {
                // The first answer again (D6): from the replay cache with the
                // real output, else from the store, masked.
                ExecutionState replay = cached != null ? cached.copyWithoutRouteOutput() : returned(existing, blueprint);
                if (cached != null) replay.setRouteOutput(cached.getRouteOutput());
                replay.setReplayed(true);
                return replay;
            }
            case FAILED, ROLLED_BACK, CANCELLED -> throw new ReplayedFailureException(snapshot(existing, blueprint));
            default -> throw new JobIdRefusalException(JobIdRefusalException.IN_PROGRESS, jobId);
        }
    }

    private static String nullToEmpty(String s) {
        return s != null ? s : "";
    }

    private ExecutionState runJob(
            WorkflowBlueprint blueprint,
            String workflowName,
            WorkflowBlueprint.ApiEndpointConfig endpoint,
            String route,
            String method,
            Map<String, Object> payload,
            Origin origin,
            Integer answered,
            String idemKey
    ) {
        String jobId = payload.get("job_id").toString();

        WorkflowBlueprint.ApiEndpointConfig targetEndpoint = endpoint;
        if (targetEndpoint == null && route != null && !route.isBlank() && blueprint.getApi() != null) {
            for (WorkflowBlueprint.ApiEndpointConfig ep : blueprint.getApi()) {
                if (route.equalsIgnoreCase(ep.getRoute()) || route.endsWith(ep.getRoute()) || ep.getRoute().endsWith(route)) {
                    if (method == null || method.isBlank() || ep.getMethod() == null || method.equalsIgnoreCase(ep.getMethod())) {
                        targetEndpoint = ep;
                        break;
                    }
                }
            }
        }

        List<WorkflowStep> stepsToRun = (targetEndpoint != null && targetEndpoint.getSteps() != null && !targetEndpoint.getSteps().isEmpty())
                ? new ArrayList<>(targetEndpoint.getSteps())
                : ((blueprint.getSteps() != null && !blueprint.getSteps().isEmpty())
                    ? new ArrayList<>(blueprint.getSteps())
                    : (blueprint.getApi() != null && !blueprint.getApi().isEmpty() && blueprint.getApi().get(0).getSteps() != null
                        ? new ArrayList<>(blueprint.getApi().get(0).getSteps())
                        : new ArrayList<>()));

        String reqRoute = (route != null && !route.isBlank()) ? route : (targetEndpoint != null ? targetEndpoint.getRoute() : "");
        String reqMethod = (method != null && !method.isBlank()) ? method : (targetEndpoint != null ? targetEndpoint.getMethod() : "");
        String clientHost = payload != null && payload.get("client_host") != null
                ? payload.get("client_host").toString()
                : (payload != null && payload.get("client_ip") != null ? payload.get("client_ip").toString() : "127.0.0.1");
        if (origin != null) {
            if (origin.route() != null) reqRoute = origin.route();
            if (origin.method() != null) reqMethod = origin.method();
            if (origin.clientHost() != null) clientHost = origin.clientHost();
        }

        long startNanos = System.nanoTime();
        ExecutionState state = new ExecutionState();
        state.setJobId(jobId);
        state.setWorkflowName(workflowName);
        state.setStatus(ExecutionStatus.RUNNING);
        state.setRoute(reqRoute);
        state.setMethod(reqMethod);
        state.setClientHost(clientHost);
        state.setTotalSteps(stepsToRun.size());
        state.setData(payload != null ? new HashMap<>(payload) : new HashMap<>());
        state.getData().put("job_id", jobId);
        state.setStartedAt(Instant.now().toString());
        // The code its request was already answered with (202 for /initiate),
        // or the route's own until the job records what it answered (D29).
        state.setStatusCode(answered);
        if (targetEndpoint != null) {
            state.setRouteStatusCode(targetEndpoint.getStatusCode() > 0 ? targetEndpoint.getStatusCode() : 200);
        }

        save(state, blueprint);
        stateStore.publishEvent(jobId, new LiveEvent("workflow_started", snapshot(state, blueprint)));

        List<SagaManager.SagaAction> sagaActions = new ArrayList<>();
        List<WorkflowStep> steps = stepsToRun;
        int stepIndex = 0;

        while (stepIndex < steps.size()) {
            WorkflowStep step = steps.get(stepIndex);
            state.setCurrentIndex(stepIndex);
            state.setCurrentStepId(step.getId());

            // Pre-execution delay
            if (step.getDelaySeconds() > 0) {
                try {
                    Thread.sleep((long) (step.getDelaySeconds() * 1000));
                } catch (InterruptedException ignored) {}
            }

            // Early termination / settlement
            if (step.isTerminate()) {
                String reason = step.getReason() != null ? step.getReason() : "Workflow settled gracefully";
                StepExecutionTrace settleTrace = new StepExecutionTrace();
                settleTrace.setStepId(step.getId());
                settleTrace.setActivityName(ExecutionState.SETTLE_ACTIVITY);
                settleTrace.setStatus("COMPLETED");
                Map<String, Object> settleOut = new HashMap<>();
                settleOut.put("settled", true);
                settleOut.put("reason", reason);
                Map<String, Object> maskedOut = new HashMap<>(maskPayload(blueprint, step, settleOut));
                if (step.getStatusCode() != null) {
                    // The code a declared route answers with (decision D29).
                    maskedOut.put("status_code", step.getStatusCode());
                }
                settleTrace.setOutputPayload(maskedOut);
                settleTrace.setStartedAt(Instant.now().toString());
                settleTrace.setFinishedAt(Instant.now().toString());
                state.getTraces().add(settleTrace);
                state.setStatus(ExecutionStatus.COMPLETED);
                break;
            }

            // Declarative compensation trigger
            if (step.isCompensate()) {
                String reason = step.getReason() != null ? step.getReason() : "Declarative compensation triggered at step '" + step.getId() + "'";
                // D34: the blueprint's own reason, shown, with the step's
                // status_code (400-599), else 500.
                state.setError(reason);
                state.setErrorType("Compensated");
                state.setErrorCode(step.getStatusCode() != null ? step.getStatusCode() : 500);
                state.setStatus(ExecutionStatus.ROLLED_BACK);

                if ("async".equalsIgnoreCase(blueprint.getCompensationMode())) {
                    List<SagaManager.SagaAction> actionsCopy = new ArrayList<>(sagaActions);
                    CompletableFuture.runAsync(() -> sagaManager.executeCompensations(actionsCopy));
                } else {
                    compensate(state, sagaActions);
                }

                state.setFinishedAt(Instant.now().toString());
                state.recordAnswerCode();
                save(state, blueprint);
                stateStore.publishEvent(jobId, new LiveEvent("workflow_rolled_back", snapshot(state, blueprint)));
                throw new IllegalStateException(reason);
            }

            List<WorkflowStep> thenSteps = step.getThenSteps();
            List<WorkflowStep> elseSteps = step.getElseSteps();
            boolean hasBranches = !thenSteps.isEmpty() || !elseSteps.isEmpty()
                || step.getCondition() != null || step.getConditions() != null
                || (step.getBranchingStep() != null && !step.getBranchingStep().isBlank());

            // Condition evaluation & branching. D1 and D21: a false condition
            // skips the step's own activity or loop; only the else branch runs.
            if (hasBranches) {
                boolean condResult = conditionEvaluator.evaluateStep(step, state.getData());
                List<WorkflowStep> branchSteps = condResult ? thenSteps : elseSteps;
                boolean runsWork = (step.getActivity() != null && !step.getActivity().isBlank())
                    || step.getLoop() != null || step.getForEach() != null;
                boolean skipped = runsWork && !condResult;

                // D20: the condition is traced when it decides a step with no
                // work of its own, or skips one that has.
                if (!runsWork || skipped) {
                    String now = Instant.now().toString();
                    StepExecutionTrace condTrace = new StepExecutionTrace();
                    condTrace.setStepId(step.getId());
                    condTrace.setActivityName("condition");
                    condTrace.setStatus("COMPLETED");
                    condTrace.setInputPayload(maskPayload(blueprint, step, conditionEvaluator.conditionFields(step, state.getData())));
                    Map<String, Object> condOut = new LinkedHashMap<>();
                    condOut.put("result", condResult);
                    condOut.put("branch", branchSteps.isEmpty() ? "skip" : (condResult ? "then" : "else"));
                    if (skipped) condOut.put("skipped", true);
                    condTrace.setOutputPayload(condOut);
                    condTrace.setStartedAt(now);
                    condTrace.setFinishedAt(now);
                    state.getTraces().add(condTrace);
                }

                if (!branchSteps.isEmpty()) {
                    steps.addAll(stepIndex + 1, branchSteps);
                    state.setTotalSteps(steps.size());
                }
                if (!runsWork || skipped) {
                    stepIndex++;
                    continue;
                }
            }

            // Loop execution
            if (step.getLoop() != null || step.getForEach() != null) {
                String loopStartIso = Instant.now().toString();
                long loopStart = System.nanoTime();
                try {
                    executeLoopStep(step, blueprint, state);
                } catch (LoopItemFailure failure) {
                    // The loop has added the step's FAILED trace. The item's
                    // own error is what the step's exceptions, the
                    // middlewares' and the global handler map, as for any
                    // step (the tutorial's 23).
                    double durationMs = (System.nanoTime() - loopStart) / 1_000_000.0;
                    Exception itemError = failure.getCause() instanceof Exception cause ? cause : failure;
                    throw failStep(step, blueprint, state, itemError, loopStartIso, durationMs, sagaActions, jobId, startNanos, 0);
                }
                // A loop step is compensated like any other (the tutorial's 24).
                if (step.getCompensation() != null && !step.getCompensation().trim().isEmpty()) {
                    sagaActions.add(new SagaManager.SagaAction(step.getId(), step.getCompensation(), new HashMap<>(state.getData())));
                }
                stepIndex++;
                continue;
            }

            // Activity Execution (Sync or Async)
            if (step.getActivity() != null && !step.getActivity().trim().isEmpty()) {
                if (step.isAsync()) {
                    dispatchAsyncActivity(step, blueprint, state);
                } else {
                    Map<String, Object> stepStartedData = new HashMap<>();
                    stepStartedData.put("step_id", step.getId());
                    stepStartedData.put("activity", step.getActivity());
                    stepStartedData.put("index", stepIndex);
                    stepStartedData.put("total_steps", state.getTotalSteps());
                    stateStore.publishEvent(jobId, new LiveEvent("step_started", stepStartedData));

                    long startTime = System.nanoTime();
                    String startIso = Instant.now().toString();

                    int[] attempts = {1};
                    try {
                        Map<String, Object> outPayload = runActivity(step, blueprint, step.getActivity(), state.getData(), attempts);
                        long durationNano = System.nanoTime() - startTime;
                        double durationMs = durationNano / 1_000_000.0;

                        StepExecutionTrace trace = new StepExecutionTrace();
                        trace.setStepId(step.getId());
                        trace.setActivityName(step.getActivity());
                        trace.setStatus("COMPLETED");
                        trace.setInputPayload(maskPayload(blueprint, step, state.getData()));
                        trace.setOutputPayload(maskPayload(blueprint, step, outPayload != null ? outPayload : new HashMap<>()));
                        trace.setStartedAt(startIso);
                        trace.setFinishedAt(Instant.now().toString());
                        trace.setDurationMs(durationMs);
                        trace.setAttempts(attempts[0]);

                        state.getTraces().add(trace);

                        if (outPayload != null) {
                            state.getData().putAll(outPayload);
                        }

                        if (step.isOutput() || state.getOutputData() == null) {
                            state.setOutputData(outPayload != null ? new HashMap<>(outPayload) : new HashMap<>(state.getData()));
                        }

                        if (step.getCompensation() != null && !step.getCompensation().trim().isEmpty()) {
                            sagaActions.add(new SagaManager.SagaAction(step.getId(), step.getCompensation(), new HashMap<>(state.getData())));
                        }

                        stateStore.publishEvent(jobId, new LiveEvent("step_completed", trace));
                    } catch (Exception ex) {
                        double durationMs = (System.nanoTime() - startTime) / 1_000_000.0;
                        throw failStep(step, blueprint, state, ex, startIso, durationMs, sagaActions, jobId, startNanos, attempts[0]);
                    }
                }
            }

            // A pivot is the point of no return: once it has run, earlier
            // steps are no longer compensated if a later step fails (D9).
            if (step.isPivot() && !sagaActions.isEmpty()) {
                sagaActions.clear();
                String now = Instant.now().toString();
                StepExecutionTrace pivotTrace = new StepExecutionTrace();
                pivotTrace.setStepId(step.getId() + ".pivot");
                pivotTrace.setActivityName("pivot");
                pivotTrace.setStatus("COMPLETED");
                pivotTrace.setOutputPayload(new HashMap<>(Map.of("compensations_cleared", true)));
                pivotTrace.setStartedAt(now);
                pivotTrace.setFinishedAt(now);
                state.getTraces().add(pivotTrace);
            }

            // Handle jump to step index
            if (step.getJumpToStepIndex() != null && step.getJumpToStepIndex() >= 0 && step.getJumpToStepIndex() < steps.size()) {
                stepIndex = step.getJumpToStepIndex();
                continue;
            }
            if (step.getRewindToStepIndex() != null && step.getRewindToStepIndex() >= 0 && step.getRewindToStepIndex() < steps.size()) {
                stepIndex = step.getRewindToStepIndex();
                continue;
            }

            // Handle jump_to named step
            if (step.getJumpTo() != null && !step.getJumpTo().isBlank()) {
                int targetIdx = -1;
                for (int i = 0; i < steps.size(); i++) {
                    if (step.getJumpTo().equals(steps.get(i).getId())) {
                        targetIdx = i;
                        break;
                    }
                }
                if (targetIdx >= 0) {
                    stepIndex = targetIdx;
                    continue;
                }
            }

            stepIndex++;
        }

        if (state.getStatus() == ExecutionStatus.RUNNING) {
            state.setStatus(ExecutionStatus.COMPLETED);
        }
        if (state.getOutputData() == null) {
            state.setOutputData(new HashMap<>(state.getData()));
        }
        state.setFinishedAt(Instant.now().toString());
        state.setDurationMs(Math.round((System.nanoTime() - startNanos) / 10000.0) / 100.0);
        state.recordAnswerCode();
        ExecutionState result = returned(state, blueprint);
        idempotencyManager.set(idemKey, result);
        save(state, blueprint);

        stateStore.publishEvent(jobId, new LiveEvent("workflow_completed", snapshot(state, blueprint)));

        return result;
    }

    /**
     * Runs the compensations in the request and merges their output into the
     * job data, so the final state shows what was undone (decision D4).
     */
    private void compensate(ExecutionState state, List<SagaManager.SagaAction> sagaActions) {
        // Each compensation leaves a trace, as the core's do and the
        // reference lists: "<step>.compensation", COMPENSATED with its
        // output, FAILED with its error, or SKIPPED when no activity has that
        // name. A FAILED one makes the job compensation_failed (D34).
        for (int i = sagaActions.size() - 1; i >= 0; i--) {
            SagaManager.SagaAction action = sagaActions.get(i);
            if (action.getCompensation() == null || action.getCompensation().trim().isEmpty()) {
                continue;
            }
            long start = System.nanoTime();
            StepExecutionTrace trace = new StepExecutionTrace();
            trace.setStepId(action.getStepId() + ".compensation");
            trace.setActivityName(action.getCompensation());
            trace.setInputPayload(action.getPayload());
            trace.setStartedAt(Instant.now().toString());
            if (activityExecutor.hasActivity(action.getCompensation())) {
                trace.setAttempts(1);
                try {
                    Map<String, Object> out = activityExecutor.executeActivity(action.getCompensation(), action.getPayload());
                    trace.setStatus("COMPENSATED");
                    trace.setOutputPayload(out != null ? out : new HashMap<>());
                    if (out != null) state.getData().putAll(out);
                } catch (Exception ex) {
                    trace.setStatus("FAILED");
                    trace.setErrorMessage("compensation '" + action.getCompensation() + "' failed for step '"
                        + action.getStepId() + "': " + ex.getMessage());
                }
            } else {
                trace.setStatus("SKIPPED");
                trace.setErrorMessage("no activity named '" + action.getCompensation() + "' is registered");
            }
            trace.setFinishedAt(Instant.now().toString());
            trace.setDurationMs((System.nanoTime() - start) / 1_000_000.0);
            state.getTraces().add(trace);
        }
    }

    /**
     * Marks the job failed by {@code ex} at {@code step}: the step's FAILED
     * trace (with {@code attempts}; 0 means the caller added the trace), the
     * blueprint's exception mapping, the saga rollback, then saves the job.
     * Returns the exception to throw.
     */
    private RuntimeException failStep(WorkflowStep step, WorkflowBlueprint blueprint, ExecutionState state, Exception ex,
                                      String startIso, double durationMs, List<SagaManager.SagaAction> sagaActions,
                                      String jobId, long startNanos, int attempts) {
        if (attempts > 0) {
            StepExecutionTrace failTrace = new StepExecutionTrace();
            failTrace.setStepId(step.getId());
            failTrace.setActivityName(step.getActivity());
            failTrace.setStatus("FAILED");
            failTrace.setErrorMessage(ex.getMessage());
            failTrace.setInputPayload(maskPayload(blueprint, step, state.getData()));
            failTrace.setStartedAt(startIso);
            failTrace.setFinishedAt(Instant.now().toString());
            failTrace.setDurationMs(durationMs);
            failTrace.setAttempts(attempts);

            state.getTraces().add(failTrace);
        }
        state.setError(ex.getMessage());
        state.setStatus(ExecutionStatus.FAILED);
        if (ex instanceof OctopusMiddlewareException) {
            // An error that carries its own status, such as ActivityTimeout
            // (504), keeps it unless an exceptions entry maps it.
            OctopusMiddlewareException mwEx = (OctopusMiddlewareException) ex;
            state.setErrorCode(mwEx.getStatusCode());
            state.setErrorType(mwEx.getErrorName());
        }

        MiddlewareExceptionConfig excCfg = findExceptionConfig(step, blueprint, ex);
        if (excCfg != null) {
            String msg = excCfg.getMessage() != null && !excCfg.getMessage().isBlank() ? excCfg.getMessage() : ex.getMessage();
            int code = excCfg.getCode() != 0 ? excCfg.getCode() : 400;
            // A catch-all (`*`, `exception`, `throwable`, the global handler)
            // names the error's own type, not `*` (the tutorial's 4).
            String errType = isCatchAll(excCfg.getException())
                ? (ex instanceof OctopusMiddlewareException mw && mw.getErrorName() != null && !mw.getErrorName().isBlank()
                    ? mw.getErrorName() : ex.getClass().getSimpleName())
                : excCfg.getException();
            state.setError(msg);
            state.setErrorCode(code);
            state.setErrorType(errType);
            // The entry's headers go with the answer (the tutorial's 1).
            state.setErrorHeaders(excCfg.getHeaders());

            if (excCfg.getActivity() != null && !excCfg.getActivity().isBlank() && activityExecutor != null) {
                StringWriter sw = new StringWriter();
                ex.printStackTrace(new PrintWriter(sw));
                String stackTrace = sw.toString();

                Map<String, Object> actPayload = new HashMap<>();
                actPayload.put("exception", errType);
                actPayload.put("error", errType);
                actPayload.put("error_type", isCatchAll(excCfg.getException()) ? errType : ex.getClass().getSimpleName());
                actPayload.put("error_message", ex.getMessage() != null ? ex.getMessage() : "");
                actPayload.put("message", msg);
                actPayload.put("status_code", code);
                actPayload.put("job_id", jobId);
                actPayload.put("workflow_name", blueprint.getWorkflowName());
                actPayload.put("failing_step_id", step.getId());
                actPayload.put("route", state.getRoute() != null ? state.getRoute() : "");
                actPayload.put("path", state.getRoute() != null ? state.getRoute() : "");
                actPayload.put("method", state.getMethod() != null ? state.getMethod() : "POST");
                actPayload.put("client_host", "127.0.0.1");
                actPayload.put("stack_trace", stackTrace);
                actPayload.put("traceback", stackTrace);
                actPayload.put("timestamp", Instant.now().toString());
                actPayload.put("data", new HashMap<>(state.getData()));

                if (excCfg.isAsync()) {
                    StepExecutionTrace excTrace = new StepExecutionTrace();
                    excTrace.setStepId("exc_" + excCfg.getActivity().toLowerCase());
                    excTrace.setActivityName(excCfg.getActivity());
                    excTrace.setStatus("ASYNC_DISPATCHED");
                    excTrace.setAsync(true);
                    excTrace.setInputPayload(maskPayload(blueprint, step, actPayload));
                    Map<String, Object> out = new HashMap<>();
                    out.put("async_dispatched", true);
                    out.put("dispatcher", asyncDispatcher.getDispatcherType());
                    excTrace.setOutputPayload(out);
                    excTrace.setStartedAt(Instant.now().toString());
                    excTrace.setFinishedAt(Instant.now().toString());
                    state.getTraces().add(excTrace);

                    asyncDispatcher.dispatch(excCfg.getActivity(), actPayload, jobId, "exc_" + excCfg.getActivity().toLowerCase(), activityExecutor);
                } else {
                    long actStart = System.nanoTime();
                    try {
                        Map<String, Object> actRes = activityExecutor.executeActivity(excCfg.getActivity(), actPayload);
                        double actDurMs = (System.nanoTime() - actStart) / 1_000_000.0;
                        StepExecutionTrace excTrace = new StepExecutionTrace();
                        excTrace.setStepId("exc_" + excCfg.getActivity().toLowerCase());
                        excTrace.setActivityName(excCfg.getActivity());
                        excTrace.setStatus("COMPLETED");
                        excTrace.setInputPayload(maskPayload(blueprint, step, actPayload));
                        excTrace.setOutputPayload(maskPayload(blueprint, step, actRes != null ? actRes : new HashMap<>()));
                        excTrace.setDurationMs(actDurMs);
                        excTrace.setStartedAt(Instant.now().toString());
                        excTrace.setFinishedAt(Instant.now().toString());
                        state.getTraces().add(excTrace);
                    } catch (Exception actErr) {
                        // logged
                    }
                }
            }
        }

        // Trigger Saga Rollback based on mode
        if (!sagaActions.isEmpty()) {
            if ("async".equalsIgnoreCase(blueprint.getCompensationMode())) {
                List<SagaManager.SagaAction> actionsCopy = new ArrayList<>(sagaActions);
                for (SagaManager.SagaAction action : actionsCopy) {
                    asyncDispatcher.dispatch(action.getCompensation(), action.getPayload(), jobId, "saga_" + action.getStepId(), activityExecutor);
                }
            } else {
                compensate(state, sagaActions);
            }
            state.setStatus(ExecutionStatus.ROLLED_BACK);
        }

        state.setFinishedAt(Instant.now().toString());
        state.setDurationMs(Math.round((System.nanoTime() - startNanos) / 10000.0) / 100.0);
        state.recordAnswerCode();

        save(state, blueprint);
        stateStore.publishEvent(jobId, new LiveEvent("workflow_failed", snapshot(state, blueprint)));
        return new RuntimeException(ex);
    }

    private void dispatchAsyncActivity(WorkflowStep step, WorkflowBlueprint blueprint, ExecutionState state) {
        StepExecutionTrace trace = new StepExecutionTrace();
        trace.setStepId(step.getId());
        trace.setActivityName(step.getActivity());
        trace.setStatus("ASYNC_DISPATCHED");
        trace.setAsync(true);
        Map<String, Object> dataCopy = asyncPayload(step, state.getData(), blueprint);
        trace.setInputPayload(maskPayload(blueprint, step, dataCopy));
        Map<String, Object> out = new HashMap<>();
        out.put("async_dispatched", true);
        out.put("dispatcher", asyncDispatcher.getDispatcherType());
        trace.setOutputPayload(out);
        trace.setStartedAt(Instant.now().toString());
        trace.setFinishedAt(Instant.now().toString());
        state.getTraces().add(trace);

        String actName = step.getActivity();
        asyncDispatcher.dispatch(actName, dataCopy, state.getJobId(), step.getId(), activityExecutor);
    }

    @SuppressWarnings("unchecked")
    private void executeLoopStep(WorkflowStep step, WorkflowBlueprint blueprint, ExecutionState state) {
        Map<String, Object> loopCfg = step.getLoop() != null ? step.getLoop() : step.getForEach();
        if (loopCfg == null) return;

        List<Object> items = new ArrayList<>();
        String itemsField = null;
        if (loopCfg.get("items_field") != null) itemsField = loopCfg.get("items_field").toString();
        else if (loopCfg.get("items") instanceof String) itemsField = loopCfg.get("items").toString();

        if (itemsField != null && state.getData().containsKey(itemsField)) {
            Object raw = state.getData().get(itemsField);
            if (raw instanceof List) {
                items.addAll((List<?>) raw);
            }
        } else if (loopCfg.get("items") instanceof List) {
            items.addAll((List<?>) loopCfg.get("items"));
        }

        int maxIter = 100;
        if (loopCfg.get("max_iterations") instanceof Number) {
            maxIter = ((Number) loopCfg.get("max_iterations")).intValue();
        }
        String itemVarName = loopCfg.get("item_variable") != null ? loopCfg.get("item_variable").toString() : "item";
        boolean continueOnError = Boolean.TRUE.equals(loopCfg.get("continue_on_error"));
        // collect names a data field for the per-item outcomes (D22).
        String collectField = loopCfg.get("collect") instanceof String ? ((String) loopCfg.get("collect")).trim() : "";
        List<Object> succeeded = new ArrayList<>();
        List<Object> failed = new ArrayList<>();

        List<Object> loopResults = new ArrayList<>();
        List<Object> failures = new ArrayList<>();
        String startIso = Instant.now().toString();

        for (int i = 0; i < Math.min(items.size(), maxIter); i++) {
            Object item = items.get(i);
            Map<String, Object> itemPayload = new HashMap<>(state.getData());
            itemPayload.put("_item", item);
            itemPayload.put("_index", i);
            itemPayload.put(itemVarName, item);

            if (step.getActivity() == null || step.getActivity().isBlank()) {
                continue;
            }
            Map<String, Object> out;
            try {
                out = runActivity(step, blueprint, step.getActivity(), itemPayload, new int[1]);
            } catch (RuntimeException ex) {
                // An item failure fails the step unless the loop sets
                // continue_on_error (decision D19).
                String message = ex.getMessage() != null ? ex.getMessage() : ex.toString();
                failures.add("item " + i + ": " + message);
                Map<String, Object> failure = new LinkedHashMap<>();
                failure.put("index", i);
                failure.put("item", item);
                failure.put("error", message);
                failed.add(failure);
                if (!continueOnError) {
                    writeCollected(state, collectField, succeeded, failed);
                    StepExecutionTrace failTrace = new StepExecutionTrace();
                    failTrace.setStepId(step.getId());
                    failTrace.setActivityName(step.getActivity());
                    failTrace.setStatus("FAILED");
                    failTrace.setErrorMessage(message);
                    failTrace.setInputPayload(maskPayload(blueprint, step, itemPayload));
                    failTrace.setStartedAt(startIso);
                    failTrace.setFinishedAt(Instant.now().toString());
                    state.getTraces().add(failTrace);
                    throw new LoopItemFailure("loop step '" + step.getId() + "' failed at item " + i + ": " + message, ex);
                }
                Map<String, Object> errResult = new LinkedHashMap<>();
                errResult.put("_error", message);
                errResult.put("_index", i);
                loopResults.add(errResult);
                continue;
            }
            if (out == null) {
                out = new HashMap<>();
            }
            loopResults.add(out);
            Map<String, Object> success = new LinkedHashMap<>();
            success.put("index", i);
            success.put("item", item);
            success.put("output", new HashMap<>(out));
            succeeded.add(success);
            state.getData().putAll(out);
        }

        state.getData().put(step.getId() + "_results", loopResults);
        writeCollected(state, collectField, succeeded, failed);
        StepExecutionTrace trace = new StepExecutionTrace();
        trace.setStepId(step.getId());
        trace.setActivityName(step.getActivity() != null ? step.getActivity() : "loop");
        trace.setStatus("COMPLETED");
        trace.setInputPayload(maskPayload(blueprint, step, state.getData()));
        Map<String, Object> traceOut = new HashMap<>();
        traceOut.put("iterations", loopResults.size());
        traceOut.put("results", loopResults);
        traceOut.put("failures", failures);
        trace.setOutputPayload(maskPayload(blueprint, step, traceOut));
        trace.setStartedAt(startIso);
        trace.setFinishedAt(Instant.now().toString());
        state.getTraces().add(trace);
    }

    /** Runs activities that have a timeout_seconds, so the step can stop waiting for them. */
    private static final ExecutorService TIMED_ACTIVITIES = Executors.newCachedThreadPool(r -> {
        Thread t = new Thread(r, "octopus-timed-activity");
        t.setDaemon(true);
        return t;
    });

    /**
     * Runs a step's activity under its {@code retry_policy} and
     * {@code timeout_seconds}, as the core does. Each failed attempt is tried
     * again, after a wait that starts at {@code initial_interval_ms} (200),
     * grows by {@code backoff_coefficient} (2, at least 1) and is capped at
     * {@code maximum_interval_ms}, until {@code max_attempts} (1) attempts in
     * all have run. An error isn't retried when {@link #retryable} says so (D35). Returns the
     * output, or throws the last attempt's error; {@code attempts[0]} is set
     * to the number of attempts either way.
     */
    private Map<String, Object> runActivity(WorkflowStep step, WorkflowBlueprint blueprint, String name, Map<String, Object> input, int[] attempts) {
        Map<String, Object> policy = step.getRetryPolicy() != null ? step.getRetryPolicy() : Map.of();
        int maxAttempts = (int) Math.max(1, policyNumber(policy.get("max_attempts"), 1));
        double delayMs = policyNumber(policy.get("initial_interval_ms"), 200);
        double coefficient = policyNumber(policy.get("backoff_coefficient"), 2);
        if (coefficient < 1) coefficient = 2;
        double maxIntervalMs = policyNumber(policy.get("maximum_interval_ms"), 0);

        for (int attempt = 1; ; attempt++) {
            attempts[0] = attempt;
            try {
                return runAttempt(step, name, input);
            } catch (RuntimeException ex) {
                if (attempt >= maxAttempts || !retryable(step, blueprint, ex)) {
                    throw ex;
                }
                try {
                    Thread.sleep((long) delayMs);
                } catch (InterruptedException ie) {
                    Thread.currentThread().interrupt();
                    throw ex;
                }
                delayMs *= coefficient;
                if (maxIntervalMs > 0 && delayMs > maxIntervalMs) {
                    delayMs = maxIntervalMs;
                }
            }
        }
    }

    /** One attempt, bounded by the step's timeout_seconds when it sets one (D17). */
    private Map<String, Object> runAttempt(WorkflowStep step, String name, Map<String, Object> input) {
        int timeout = step.getTimeoutSeconds();
        if (timeout <= 0) {
            return activityExecutor.executeActivity(name, input);
        }
        // The activity gets its own copy of the input: one that runs past the
        // timeout keeps going in the background while the job fails and is saved.
        Map<String, Object> copy = new HashMap<>(input);
        Future<Map<String, Object>> future = TIMED_ACTIVITIES.submit(() -> activityExecutor.executeActivity(name, copy));
        try {
            return future.get(timeout, TimeUnit.SECONDS);
        } catch (TimeoutException e) {
            future.cancel(true);
            throw new ActivityTimeoutException(name, timeout);
        } catch (ExecutionException e) {
            Throwable cause = e.getCause();
            if (cause instanceof RuntimeException) throw (RuntimeException) cause;
            if (cause instanceof Error) throw (Error) cause;
            throw new RuntimeException(cause);
        } catch (InterruptedException e) {
            future.cancel(true);
            Thread.currentThread().interrupt();
            throw new RuntimeException("interrupted while waiting for activity '" + name + "'", e);
        }
    }

    /**
     * Whether a failed attempt is tried again (D35): not when the error
     * carries a 4xx status of its own (a validation or authorization error),
     * nor when an {@code exceptions} entry that names its type (the step's,
     * then a middleware's; not a catch-all or the global handler) gives it a
     * 4xx {@code code}. Before D35 that entry's code didn't count, so a
     * declined card was charged {@code max_attempts} times before it
     * answered 402 (the tutorial's 8).
     */
    private boolean retryable(WorkflowStep step, WorkflowBlueprint blueprint, RuntimeException ex) {
        if (ex instanceof OctopusMiddlewareException) {
            int code = ((OctopusMiddlewareException) ex).getStatusCode();
            if (code >= 400 && code < 500) return false;
        }
        MiddlewareExceptionConfig ec = findExceptionEntry(step, blueprint, ex, false);
        return ec == null || ec.getCode() < 400 || ec.getCode() >= 500;
    }

    /** A retry_policy value, as a number or a numeric string; {@code fallback} when unset, unparseable or not positive. */
    private static double policyNumber(Object value, double fallback) {
        double v;
        if (value instanceof Number) {
            v = ((Number) value).doubleValue();
        } else if (value instanceof String) {
            try {
                v = Double.parseDouble(((String) value).trim());
            } catch (NumberFormatException e) {
                return fallback;
            }
        } else {
            return fallback;
        }
        return v > 0 ? v : fallback;
    }

    /**
     * Puts a loop's outcomes so far in its collect field, if it names one
     * (decision D22): {"total", "succeeded": [{"index", "item", "output"}],
     * "failed": [{"index", "item", "error"}]}, in item order.
     */
    private static void writeCollected(ExecutionState state, String field, List<Object> succeeded, List<Object> failed) {
        if (field == null || field.isEmpty()) {
            return;
        }
        Map<String, Object> collected = new LinkedHashMap<>();
        collected.put("total", succeeded.size() + failed.size());
        collected.put("succeeded", new ArrayList<>(succeeded));
        collected.put("failed", new ArrayList<>(failed));
        state.getData().put(field, collected);
    }

    /** A loop item failed and the loop doesn't continue on errors; the step fails. */
    private static final class LoopItemFailure extends RuntimeException {
        LoopItemFailure(String message, Throwable cause) {
            super(message, cause);
        }
    }

    @Override
    public ExecutionState initiateAsync(String workflowName, Map<String, Object> payload) {
        return initiateAsync(workflowName, payload, null, null, null);
    }

    /**
     * Saves the job as {@code RUNNING} and runs it in the background, under
     * the returned job ID. {@code route}, {@code method} and
     * {@code clientHost}, when given, are recorded on the job from the start;
     * nothing else saves it after the run has begun, so the run's own saves
     * are never overwritten.
     */
    public ExecutionState initiateAsync(String workflowName, Map<String, Object> payload,
                                        String route, String method, String clientHost) {
        String jobId = payload != null && payload.get("job_id") != null && !payload.get("job_id").toString().isBlank()
                ? payload.get("job_id").toString()
                : JobIds.newJobId();
        // The run uses the same ID: without it, it would make one of its own.
        Map<String, Object> runPayload = payload != null ? new HashMap<>(payload) : new HashMap<>();
        runPayload.put("job_id", jobId);
        Origin origin = new Origin(route, method, clientHost);

        // The same check as a run's (decision D32); the run this starts only
        // releases the claim. A refusal throws JobIdRefusalException.
        WorkflowBlueprint checked = blueprintRepo.getBlueprint(workflowName);
        boolean claimed = false;
        if (checked != null) {
            String[] place = requestPlace(checked, null, "", "", origin);
            Map<String, Object> jobOrigin = requestOrigin(payload);
            ExecutionState repeat;
            try {
                repeat = claimJobId(checked, jobId, replayKey(workflowName, place[0], place[1], jobId),
                        place[0], place[1], jobOrigin);
            } catch (ReplayedFailureException replayed) {
                repeat = replayed.getState();
                repeat.setReplayed(true);
            }
            if (repeat != null) return repeat;
            runPayload.put(JOB_ORIGIN, jobOrigin);
            claimed = true;
        }
        final boolean runClaimed = claimed;

        ExecutionState state = new ExecutionState();
        state.setJobId(jobId);
        state.setWorkflowName(workflowName);
        state.setStatus(ExecutionStatus.RUNNING);
        state.setStartedAt(Instant.now().toString());
        state.setData(new HashMap<>(runPayload));
        if (route != null) state.setRoute(route);
        if (method != null) state.setMethod(method);
        if (clientHost != null) state.setClientHost(clientHost);
        // /initiate answers 202 Accepted, and the job records it (D29).
        state.setStatusCode(202);

        // Masked like every stored job (D5); a missing blueprint fails in
        // executeSync below.
        WorkflowBlueprint blueprint = blueprintRepo.getBlueprint(workflowName);
        if (blueprint != null) {
            state = snapshot(state, blueprint);
        }
        stateStore.saveState(state);

        CompletableFuture.runAsync(() -> {
            try {
                execute(workflowName, null, "", "", runPayload, origin, 202, runClaimed);
            } catch (Exception ignored) {}
        });

        return state;
    }

    @Override
    public void streamEvents(String jobId, java.util.function.Consumer<LiveEvent> consumer) {
        stateStore.subscribeEvents(jobId, consumer);
    }

    public IStateStore getStateStore() {
        return stateStore;
    }

    @Override
    public ExecutionState getExecutionState(String jobId) {
        return stateStore.getState(jobId);
    }

    @Override
    public List<ExecutionState> listExecutionStates(String workflowName, int limit) {
        return stateStore.listStates(workflowName, limit);
    }

    /**
     * The simple names of the error's class and its base classes (up to, not
     * including, {@code Throwable}), and the same for each cause it wraps,
     * such as a failed loop item's error (decision D14).
     */
    static java.util.Set<String> exceptionTypeNames(Throwable ex) {
        java.util.Set<String> names = new java.util.TreeSet<>(String.CASE_INSENSITIVE_ORDER);
        java.util.Set<Throwable> seen = java.util.Collections.newSetFromMap(new java.util.IdentityHashMap<>());
        for (Throwable t = ex; t != null && seen.add(t); t = t.getCause()) {
            for (Class<?> c = t.getClass(); c != null && c != Throwable.class && c != Object.class; c = c.getSuperclass()) {
                names.add(c.getSimpleName());
            }
        }
        return names;
    }

    /**
     * Whether an {@code exceptions} entry names the error: its type or one of
     * its base types (D14), part of its own type's name, or part of its
     * message, ignoring case (D8).
     */
    private static boolean exceptionMatches(String entry, String exType, String exMsg, java.util.Set<String> exTypes) {
        String e = entry.toLowerCase();
        String t = exType.toLowerCase();
        if (exTypes.contains(entry) || t.contains(e) || e.contains(t)) {
            return true;
        }
        return !exMsg.isBlank() && exMsg.toLowerCase().contains(e);
    }

    private MiddlewareExceptionConfig findExceptionConfig(WorkflowStep step, WorkflowBlueprint blueprint, Exception ex) {
        return findExceptionEntry(step, blueprint, ex, true);
    }

    /**
     * The entry that answers an error: the step's named entries, its
     * catch-all, the middlewares' named entries, their catch-all, then the
     * global handler. With {@code catchAlls} false, only the named entries
     * (D35's retry rule, which a catch-all doesn't change).
     */
    private MiddlewareExceptionConfig findExceptionEntry(WorkflowStep step, WorkflowBlueprint blueprint, Exception ex,
                                                         boolean catchAlls) {
        if (ex == null) {
            return null;
        }
        String exType = ex.getClass().getSimpleName();
        String exMsg = ex.getMessage() != null ? ex.getMessage() : "";
        java.util.Set<String> exTypes = exceptionTypeNames(ex);

        // 1. The step's own entries: its named ones, then its catch-all
        // (D36; the tutorial's 37). A catch-all is never named: `error` and
        // `exception` used to match by type or message, and `*` never.
        if (step != null && step.getExceptions() != null && !step.getExceptions().isEmpty()) {
            for (var ec : step.getExceptions()) {
                if (ec.getException() == null || ec.getException().isBlank() || isCatchAll(ec.getException())) continue;

                if (exceptionMatches(ec.getException(), exType, exMsg, exTypes)) {
                    return ec;
                }
            }
            if (catchAlls) {
                for (var ec : step.getExceptions()) {
                    if (isCatchAll(ec.getException())) {
                        return ec;
                    }
                }
            }
        }

        // 2. Check workflow-level middleware exceptions
        if (blueprint != null && blueprint.getMiddlewares() != null) {
            for (var mw : blueprint.getMiddlewares()) {
                if (mw.getExceptions() == null) continue;
                for (var ec : mw.getExceptions()) {
                    if (ec.getException() == null || ec.getException().isBlank() || isCatchAll(ec.getException())) continue;

                    if (exceptionMatches(ec.getException(), exType, exMsg, exTypes)) {
                        return ec;
                    }
                }
            }
            if (!catchAlls) {
                return null;
            }

            // 3. Middleware Wildcard '*'
            for (var mw : blueprint.getMiddlewares()) {
                if (mw.getExceptions() == null) continue;
                for (var ec : mw.getExceptions()) {
                    if (isCatchAll(ec.getException())) {
                        return ec;
                    }
                }
            }
        }

        // 4. Global Exception Handler (Declarative Blueprint safety net)
        if (blueprint != null) {
            var gh = blueprint.getGlobalExceptionHandler();
            if (gh != null && gh.getActivity() != null && !gh.getActivity().isBlank()) {
                MiddlewareExceptionConfig cfg = new MiddlewareExceptionConfig();
                cfg.setException("*");
                cfg.setCode(gh.getCode() != 0 ? gh.getCode() : 500);
                cfg.setMessage(gh.getMessage());
                cfg.setActivity(gh.getActivity());
                cfg.setAsync(gh.isAsync());
                cfg.setHeaders(gh.getHeaders());
                return cfg;
            }
        }

        return null;
    }

    /**
     * A copy of the job for storage and events, with every field the
     * blueprint masks hidden in its data, output and traces (decision D5).
     * The running job keeps the real values, which activities receive.
     */
    private ExecutionState snapshot(ExecutionState state, WorkflowBlueprint blueprint) {
        ExecutionState cp = state.copyWithoutRouteOutput();
        applyAsyncOutcomes(cp);
        if (blueprint == null) return cp;
        WorkflowBlueprint.MaskConfigResult m = blueprint.allMaskFields();
        if (m.getFields().isEmpty()) return cp;
        cp.setData(MaskingService.maskPayload(state.getData(), m.getFields(), m.getMaskValue()));
        if (state.getOutputData() != null) {
            cp.setOutputData(MaskingService.maskPayload(state.getOutputData(), m.getFields(), m.getMaskValue()));
        }
        for (StepExecutionTrace t : cp.getTraces()) {
            if (t == null) continue;
            // A step's own mask_value stays on its trace (the tutorial's 17).
            String stepValue = blueprint.maskValueForStepId(t.getStepId());
            if (t.getInputPayload() != null) {
                t.setInputPayload(MaskingService.maskPayload(t.getInputPayload(), m.getFields(), stepValue));
            }
            if (t.getOutputPayload() != null) {
                t.setOutputPayload(MaskingService.maskPayload(t.getOutputPayload(), m.getFields(), stepValue));
            }
        }
        return cp;
    }

    /**
     * What execute hands back: masked like the stored job (D5), plus the real
     * output in {@link ExecutionState#getRouteOutput()} for a declared route's
     * response.
     */
    private ExecutionState returned(ExecutionState state, WorkflowBlueprint blueprint) {
        ExecutionState cp = snapshot(state, blueprint);
        if (state.getOutputData() != null) {
            cp.setRouteOutput(new HashMap<>(state.getOutputData()));
        }
        return cp;
    }

    private void save(ExecutionState state, WorkflowBlueprint blueprint) {
        synchronized (saveLock) {
            stateStore.saveState(snapshot(state, blueprint));
        }
    }

    /**
     * What an async step gets, and a durable dispatcher such as Temporal
     * stores: only the fields its {@code input} lists, plus {@code job_id};
     * without {@code input}, all the data except the fields masked anywhere
     * in the blueprint (also as {@code _injected_<field>}), with masked
     * fields deeper in the data masked too.
     */
    private static Map<String, Object> asyncPayload(WorkflowStep step, Map<String, Object> data, WorkflowBlueprint blueprint) {
        Map<String, Object> out = new HashMap<>();
        if (data == null) return out;
        if (step.getInput() != null && !step.getInput().isEmpty()) {
            for (String k : step.getInput()) {
                if (k != null && data.containsKey(k)) out.put(k, data.get(k));
            }
            if (data.containsKey("job_id")) out.put("job_id", data.get("job_id"));
            return out;
        }
        if (blueprint == null) {
            out.putAll(data);
            return out;
        }
        WorkflowBlueprint.MaskConfigResult m = blueprint.allMaskFields();
        java.util.Set<String> sensitive = new java.util.TreeSet<>(String.CASE_INSENSITIVE_ORDER);
        sensitive.addAll(m.getFields());
        for (Map.Entry<String, Object> e : data.entrySet()) {
            String k = e.getKey();
            String bare = k.regionMatches(true, 0, "_injected_", 0, 10) ? k.substring(10) : k;
            if (!sensitive.contains(k) && !sensitive.contains(bare)) out.put(k, e.getValue());
        }
        return sensitive.isEmpty() ? out : MaskingService.maskPayload(out, m.getFields(), m.getMaskValue());
    }

    /**
     * Saves a job the host changed after the run (the HTTP server adds the
     * route, method and client), keeping any async outcome that arrived since
     * the job was returned. The state is saved as given otherwise; it must
     * already be masked, as the state execute returns is.
     */
    public void saveExecutionState(ExecutionState state) {
        if (state == null) return;
        synchronized (saveLock) {
            ExecutionState cp = state.copyWithoutRouteOutput();
            applyAsyncOutcomes(cp);
            stateStore.saveState(cp);
        }
    }

    /**
     * Marks each {@code ASYNC_DISPATCHED} trace whose outcome is known as
     * {@code ASYNC_COMPLETED} with its output, or {@code ASYNC_FAILED} with
     * its error (decision D7). {@code st}'s traces must be its own copies.
     */
    private void applyAsyncOutcomes(ExecutionState st) {
        if (st.getTraces() == null || st.getJobId() == null) return;
        synchronized (asyncOutcomes) {
            if (asyncOutcomes.isEmpty()) return;
            for (StepExecutionTrace t : st.getTraces()) {
                if (t == null || !"ASYNC_DISPATCHED".equals(t.getStatus())) continue;
                AsyncOutcome o = asyncOutcomes.get(st.getJobId() + "|" + t.getStepId());
                if (o == null) continue;
                t.setFinishedAt(o.at());
                if (o.error() != null) {
                    t.setStatus("ASYNC_FAILED");
                    t.setErrorMessage(o.error());
                } else {
                    t.setStatus("ASYNC_COMPLETED");
                    t.setOutputPayload(o.result() != null ? new HashMap<>(o.result()) : new HashMap<>());
                }
            }
        }
    }

    /**
     * The dispatcher's completion hook: records an async step's outcome, then
     * updates the stored job so it shows {@code ASYNC_COMPLETED} or
     * {@code ASYNC_FAILED} instead of {@code ASYNC_DISPATCHED} forever. If the
     * job is still running, its next save applies the outcome too.
     */
    void onAsyncDone(String jobId, String stepId, Map<String, Object> result, Throwable error) {
        if (jobId == null || stepId == null) return;
        String message = null;
        if (error != null) {
            Throwable cause = error;
            while ((cause instanceof java.util.concurrent.CompletionException
                    || cause instanceof java.util.concurrent.ExecutionException)
                    && cause.getCause() != null) {
                cause = cause.getCause();
            }
            message = cause.getMessage() != null ? cause.getMessage() : cause.toString();
        }
        synchronized (asyncOutcomes) {
            asyncOutcomes.remove(jobId + "|" + stepId);
            asyncOutcomes.put(jobId + "|" + stepId, new AsyncOutcome(
                result != null ? new HashMap<>(result) : null, message, Instant.now().toString()));
            while (asyncOutcomes.size() > MAX_ASYNC_OUTCOMES) {
                asyncOutcomes.remove(asyncOutcomes.keySet().iterator().next());
            }
        }
        synchronized (saveLock) {
            ExecutionState stored = stateStore.getState(jobId);
            if (stored == null) return; // the running job applies it on its next save
            WorkflowBlueprint blueprint = blueprintRepo.getBlueprint(stored.getWorkflowName());
            stateStore.saveState(snapshot(stored, blueprint));
        }
    }

    private Map<String, Object> maskPayload(
            WorkflowBlueprint blueprint,
            WorkflowStep step,
            Map<String, Object> payload
    ) {
        if (payload == null) return new HashMap<>();
        WorkflowBlueprint.MaskConfigResult maskCfg = blueprint.stepMaskConfig(step);
        return MaskingService.maskPayload(payload, maskCfg.getFields(), maskCfg.getMaskValue());
    }

    /** An exceptions entry that matches any error: `*`, `exception` or `throwable` (the global handler matches as `*`). */
    private static boolean isCatchAll(String exception) {
        // `*`, `exception` and `error`, as every engine's; `throwable` too, in Java.
        return "*".equals(exception) || "exception".equalsIgnoreCase(exception)
                || "error".equalsIgnoreCase(exception) || "throwable".equalsIgnoreCase(exception);
    }
}
