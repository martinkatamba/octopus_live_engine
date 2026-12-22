package io.octopus.live.domain.services;

import io.octopus.live.domain.models.ExecutionState;

/**
 * A repeat of a job that failed or was rolled back (decision D32 answer 3):
 * its failure again, from the stored job, which nothing changes. The client
 * sends a new job ID to try again.
 */
public class ReplayedFailureException extends RuntimeException {
    private final transient ExecutionState state;

    public ReplayedFailureException(ExecutionState state) {
        super(state.getError() != null ? state.getError() : "workflow failed");
        this.state = state;
    }

    /** The stored job, masked. */
    public ExecutionState getState() { return state; }
}
