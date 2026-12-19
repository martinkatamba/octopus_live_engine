package io.octopus.live.domain.services.middleware;

/**
 * An API key middleware's lookup activity failed, is missing or answered
 * nonsense (D31): the key couldn't be checked, so the client may retry.
 */
public class ApiKeyLookupFailedException extends OctopusMiddlewareException {
    public ApiKeyLookupFailedException() {
        super("ApiKeyLookupFailed", 503, "The API key couldn't be checked; try again later");
    }
}
