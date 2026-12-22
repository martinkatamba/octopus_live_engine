package io.octopus.live.domain.services;

/**
 * A request refused for its repeated job ID (decision D32): nothing was run
 * or saved, and nothing of the job it named is in it. {@link #getType()} is
 * {@code JobIdInUse} (409), {@code JobIdReused} (422) or
 * {@code JobInProgress} (409).
 */
public class JobIdRefusalException extends RuntimeException {
    public static final String IN_USE = "JobIdInUse";
    public static final String REUSED = "JobIdReused";
    public static final String IN_PROGRESS = "JobInProgress";

    private final String type;
    private final int code;
    private final String jobId;
    private final String detail;

    public JobIdRefusalException(String type, String jobId) {
        super(type + ": " + detailOf(type, jobId));
        this.type = type;
        this.code = REUSED.equals(type) ? 422 : 409;
        this.jobId = jobId;
        this.detail = detailOf(type, jobId);
    }

    private static String detailOf(String type, String jobId) {
        if (REUSED.equals(type)) return "Job ID '" + jobId + "' was already used for a different request.";
        if (IN_PROGRESS.equals(type)) return "Job '" + jobId + "' is still running.";
        return "Job ID '" + jobId + "' is already in use.";
    }

    public String getType() { return type; }
    public int getCode() { return code; }
    public String getJobId() { return jobId; }
    /** The message without its type. */
    public String getDetail() { return detail; }
}
