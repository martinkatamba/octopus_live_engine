package io.octopus.live.uploads;

import io.octopus.live.domain.services.middleware.OctopusMiddlewareException;

/**
 * A step read a file that isn't kept any more (D43, D45): its {@code keep}
 * ran out, it was discarded, the engine closed, or it was uploaded to another
 * process. A 410, so it isn't retried; the name is Python's and the core's,
 * so an {@code exceptions} entry naming UploadGone matches on every SDK.
 */
public class UploadGone extends OctopusMiddlewareException {
    public UploadGone(String filename) {
        super("UploadGone", 410, "the uploaded file '" + filename + "' isn't kept any more: its `keep` ran out,"
                + " the engine closed, it was discarded, or it was uploaded to another process");
    }
}
