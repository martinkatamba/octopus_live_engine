package io.octopus.live.domain.services.middleware;

public class CorrelationIdMiddleware extends LiveMiddleware {
    private String headerName = "X-Correlation-ID";

    public CorrelationIdMiddleware() {
        super("CorrelationIdMiddleware");
    }

    public String getHeaderName() { return headerName; }
    public void setHeaderName(String headerName) { this.headerName = headerName != null ? headerName : "X-Correlation-ID"; }

    @Override
    public void process(LiveRequestContext ctx) throws OctopusMiddlewareException {
        if (shouldSkip(ctx.getPath())) {
            return;
        }

        String corrId = ctx.getHeaders().get(headerName);
        if (corrId == null || corrId.isBlank()) {
            corrId = ctx.getHeaders().get(headerName.toLowerCase());
        }
        if (corrId == null || corrId.isBlank()) {
            corrId = ctx.getHeaders().get("X-Request-ID");
        }
        if (corrId == null || corrId.isBlank()) {
            corrId = ctx.getHeaders().get("x-request-id");
        }
        if (corrId == null || corrId.isBlank()) {
            corrId = ctx.getHeaders().get("X-Job-ID");
        }
        if (corrId == null || corrId.isBlank()) {
            corrId = ctx.getHeaders().get("x-job-id");
        }
        if (corrId == null || corrId.isBlank()) {
            // Echoed as X-Job-ID, and the job's ID unless the request names
            // one, so it has the job ID format (D16).
            corrId = io.octopus.live.domain.services.JobIds.newJobId();
        }

        ctx.setCorrelationId(corrId);
        ctx.getResponseHeaders().put(headerName, corrId);
        ctx.getResponseHeaders().put("X-Job-ID", corrId);
    }
}
