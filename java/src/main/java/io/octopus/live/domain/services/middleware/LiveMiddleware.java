package io.octopus.live.domain.services.middleware;

import io.octopus.live.domain.models.MiddlewareExceptionConfig;
import io.octopus.live.domain.ports.IActivityExecutor;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CompletableFuture;

public abstract class LiveMiddleware {
    protected String name;
    protected String type = "pre-request";
    protected String activity;
    protected boolean async = true;
    protected List<String> excludes = new ArrayList<>();
    protected List<String> includes = new ArrayList<>();
    protected List<MiddlewareExceptionConfig> exceptions = new ArrayList<>();
    protected IActivityExecutor activityExecutor;
    protected io.octopus.live.domain.ports.IAsyncActivityDispatcher asyncDispatcher;
    protected Map<String, Object> config = new HashMap<>();
    /** The blueprint's top-level {@code auth} (D30), for an auth middleware. */
    protected String authMode = "";

    public LiveMiddleware(String name) {
        this.name = name;
    }

    public String getName() { return name; }
    public void setName(String name) { this.name = name; }

    public String getType() { return type; }
    public void setType(String type) { this.type = type != null ? type : "pre-request"; }

    public String getActivity() { return activity; }
    public void setActivity(String activity) { this.activity = activity; }

    public boolean isAsync() { return async; }
    public void setAsync(boolean async) { this.async = async; }

    public List<String> getExcludes() { return excludes; }
    public void setExcludes(List<String> excludes) { this.excludes = excludes != null ? excludes : new ArrayList<>(); }

    public List<String> getIncludes() { return includes; }
    public void setIncludes(List<String> includes) { this.includes = includes != null ? includes : new ArrayList<>(); }

    public List<MiddlewareExceptionConfig> getExceptions() { return exceptions; }
    public void setExceptions(List<MiddlewareExceptionConfig> exceptions) { this.exceptions = exceptions != null ? exceptions : new ArrayList<>(); }

    public IActivityExecutor getActivityExecutor() { return activityExecutor; }
    public void setActivityExecutor(IActivityExecutor activityExecutor) { this.activityExecutor = activityExecutor; }

    public io.octopus.live.domain.ports.IAsyncActivityDispatcher getAsyncDispatcher() { return asyncDispatcher; }
    public void setAsyncDispatcher(io.octopus.live.domain.ports.IAsyncActivityDispatcher asyncDispatcher) { this.asyncDispatcher = asyncDispatcher; }

    public Map<String, Object> getConfig() { return config; }
    public void setConfig(Map<String, Object> config) { this.config = config != null ? config : new HashMap<>(); }

    public String getAuthMode() { return authMode; }
    public void setAuthMode(String authMode) { this.authMode = authMode != null ? authMode : ""; }

    /** Under {@code auth: any}, or with {@code allow_anonymous}, an auth middleware lets a request without its credential on (D30). */
    protected boolean letsMissingCredentialOn() {
        Object anon = config.get("allow_anonymous");
        return Caller.authAny(authMode) || Boolean.TRUE.equals(anon) || "true".equalsIgnoreCase(String.valueOf(anon));
    }

    public boolean shouldSkip(String path) {
        return RouteMatcher.shouldSkip(path, excludes, includes);
    }

    public MiddlewareExceptionConfig findExceptionConfig(Exception exc) {
        String excName = exc instanceof OctopusMiddlewareException ome ? ome.getErrorName() : exc.getClass().getSimpleName();
        for (MiddlewareExceptionConfig ec : exceptions) {
            if (ec.getException() != null && ec.getException().equalsIgnoreCase(excName)) {
                return ec;
            }
        }
        for (MiddlewareExceptionConfig ec : exceptions) {
            if (ec.getException() != null && exc.getClass().getSimpleName().equalsIgnoreCase(ec.getException())) {
                return ec;
            }
        }
        return null;
    }

    /**
     * The error the client gets for {@code exc}: as the matching
     * {@code exceptions} entry answers it, with the entry's code and message
     * when it gives them and its headers added, and the error's own name, as
     * in the core. {@code exc} itself when no entry matches.
     */
    public OctopusMiddlewareException answered(OctopusMiddlewareException exc) {
        MiddlewareExceptionConfig ec = findExceptionConfig(exc);
        if (ec == null) return exc;
        int code = ec.getCode() > 0 ? ec.getCode() : exc.getStatusCode();
        String message = ec.getMessage() != null && !ec.getMessage().isEmpty() ? ec.getMessage() : exc.getDetail();
        Map<String, String> headers = new HashMap<>(exc.getHeaders());
        if (ec.getHeaders() != null) headers.putAll(ec.getHeaders());
        OctopusMiddlewareException out = new OctopusMiddlewareException(exc.getErrorName(), code, message, exc.getDetails(), headers);
        out.initCause(exc);
        return out;
    }

    public void handleException(LiveRequestContext ctx, Exception exc) {
        MiddlewareExceptionConfig excCfg = findExceptionConfig(exc);
        if (excCfg != null && excCfg.getActivity() != null && !excCfg.getActivity().isBlank()) {
            Map<String, Object> activityPayload = new HashMap<>();
            String excName = exc instanceof OctopusMiddlewareException ome ? ome.getErrorName() : exc.getClass().getSimpleName();
            int statusCode = exc instanceof OctopusMiddlewareException ome ? ome.getStatusCode() : (excCfg.getCode() > 0 ? excCfg.getCode() : 500);
            String message = excCfg.getMessage() != null ? excCfg.getMessage() : exc.getMessage();

            activityPayload.put("exception", excName);
            activityPayload.put("error", excName);
            activityPayload.put("message", message);
            activityPayload.put("status_code", statusCode);
            activityPayload.put("path", ctx.getPath());
            activityPayload.put("route", ctx.getPath());
            activityPayload.put("method", ctx.getMethod());
            activityPayload.put("client_ip", ctx.getClientIp());
            activityPayload.put("client_host", ctx.getClientIp());
            activityPayload.put("details", exc instanceof OctopusMiddlewareException ome ? ome.getDetails() : Map.of());
            activityPayload.put("original_error", exc.getMessage());
            // The core's input (D33): never the request's headers, query
            // string or body, which carry credentials.
            if (ctx.getAuthClaims() != null) {
                activityPayload.put("auth_claims", ctx.getAuthClaims());
            }
            String jobId = ctx.getHeaders().getOrDefault("x-job-id", io.octopus.live.domain.services.JobIds.newJobId());
            activityPayload.put("job_id", jobId);

            if (excCfg.isAsync() && asyncDispatcher != null) {
                String stepId = "exc_" + excCfg.getActivity().toLowerCase();
                asyncDispatcher.dispatch(excCfg.getActivity(), activityPayload, jobId, stepId, activityExecutor);
            } else if (excCfg.isAsync()) {
                CompletableFuture.runAsync(() -> {
                    try {
                        if (activityExecutor != null) activityExecutor.executeActivity(excCfg.getActivity(), activityPayload);
                    } catch (Exception ignored) {}
                });
            } else {
                try {
                    if (activityExecutor != null) activityExecutor.executeActivity(excCfg.getActivity(), activityPayload);
                } catch (Exception ignored) {}
            }
        }
    }

    public abstract void process(LiveRequestContext ctx) throws OctopusMiddlewareException;

    /** What a post-request activity gets (D30); the default set unless the audit has {@code fields}. */
    protected List<Caller.AuditField> auditFields() {
        return Caller.parseAuditFields(null, List.of());
    }

    public void processPost(LiveRequestContext ctx, Object responseData, int statusCode, double durationMs, io.octopus.live.domain.models.ExecutionState state) {
        if (shouldSkip(ctx.getPath())) return;

        if (activity != null && (activityExecutor != null || asyncDispatcher != null)) {
            // The job the request ran (D30): its state, else the ID the answer carries.
            String jobId = state != null && state.getJobId() != null ? state.getJobId() : ctx.getResponseHeaders().get("X-Job-ID");
            // What the activity gets (D30): the audit's fields, the same in
            // every engine. Never the claims or the answer: list a claim as
            // `claim:<name>` to record it.
            Map<String, Object> auditPayload = Caller.auditPayload(auditFields(), ctx, statusCode, durationMs, jobId);
            if (jobId == null) {
                jobId = "audit_" + System.nanoTime();
            }

            if (async && asyncDispatcher != null) {
                String stepId = "post_audit_" + activity.toLowerCase();
                asyncDispatcher.dispatch(activity, auditPayload, jobId, stepId, activityExecutor);
            } else if (async) {
                CompletableFuture.runAsync(() -> {
                    try {
                        if (activityExecutor != null) activityExecutor.executeActivity(activity, auditPayload);
                    } catch (Exception e) {
                        System.err.println("⚠️ [POST-REQUEST AUDIT] Error executing " + activity + ": " + e.getMessage());
                    }
                });
            } else {
                try {
                    if (activityExecutor != null) activityExecutor.executeActivity(activity, auditPayload);
                } catch (Exception e) {
                    System.err.println("⚠️ [POST-REQUEST AUDIT] Error executing " + activity + ": " + e.getMessage());
                }
            }
        }
    }
}
