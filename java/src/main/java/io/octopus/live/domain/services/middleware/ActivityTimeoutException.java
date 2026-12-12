package io.octopus.live.domain.services.middleware;

/**
 * An attempt of a step's activity ran past the step's {@code timeout_seconds}
 * (decision D17): {@code ActivityTimeout}, 504. An {@code exceptions} entry
 * naming {@code ActivityTimeout} matches it.
 */
public class ActivityTimeoutException extends OctopusMiddlewareException {
    public ActivityTimeoutException(String activityName, int timeoutSeconds) {
        super("ActivityTimeout", 504,
                "Activity '" + activityName + "' did not finish within " + timeoutSeconds + "s.");
    }
}
