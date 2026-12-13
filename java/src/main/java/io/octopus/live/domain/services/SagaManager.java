package io.octopus.live.domain.services;

import io.octopus.live.domain.ports.IActivityExecutor;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;

public class SagaManager {

    public static class SagaAction {
        private final String stepId;
        private final String compensation;
        private final Map<String, Object> payload;

        public SagaAction(String stepId, String compensation, Map<String, Object> payload) {
            this.stepId = stepId;
            this.compensation = compensation;
            this.payload = payload;
        }

        public String getStepId() { return stepId; }
        public String getCompensation() { return compensation; }
        public Map<String, Object> getPayload() { return payload; }
    }

    private final IActivityExecutor activityExecutor;

    public SagaManager(IActivityExecutor activityExecutor) {
        this.activityExecutor = activityExecutor;
    }

    public List<Exception> executeCompensations(List<SagaAction> actions) {
        return runCompensations(actions, null);
    }

    /**
     * Runs the compensations newest first, adding each one's output to
     * {@code output} when it isn't null, so the caller can merge what was
     * undone into the job data (decision D4). Returns the failures.
     */
    public List<Exception> runCompensations(List<SagaAction> actions, Map<String, Object> output) {
        List<Exception> errors = new ArrayList<>();
        for (int i = actions.size() - 1; i >= 0; i--) {
            SagaAction action = actions.get(i);
            if (action.getCompensation() == null || action.getCompensation().trim().isEmpty()) {
                continue;
            }
            if (activityExecutor.hasActivity(action.getCompensation())) {
                try {
                    Map<String, Object> out = activityExecutor.executeActivity(action.getCompensation(), action.getPayload());
                    if (output != null && out != null) {
                        output.putAll(out);
                    }
                } catch (Exception ex) {
                    errors.add(new RuntimeException("Compensation '" + action.getCompensation() + "' failed for step '" + action.getStepId() + "'", ex));
                }
            }
        }
        return errors;
    }
}
