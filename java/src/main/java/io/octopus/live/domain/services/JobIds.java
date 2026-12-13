package io.octopus.live.domain.services;

import java.util.UUID;

/** Job IDs (decision D16). */
public final class JobIds {
    private JobIds() {}

    /**
     * A new job ID: {@code job_} and a random (version 4) UUID, as in the
     * core and the other SDKs. Job IDs are opaque: nothing may parse them.
     */
    public static String newJobId() {
        return "job_" + UUID.randomUUID();
    }
}
