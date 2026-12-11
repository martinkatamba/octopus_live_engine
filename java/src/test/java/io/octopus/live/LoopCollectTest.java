package io.octopus.live;

import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.models.ExecutionStatus;
import io.octopus.live.domain.models.StepExecutionTrace;
import io.octopus.live.domain.models.WorkflowBlueprint;
import io.octopus.live.domain.models.WorkflowStep;
import org.junit.jupiter.api.Test;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.atomic.AtomicInteger;

import static org.junit.jupiter.api.Assertions.*;

/**
 * Loop steps as the conformance cases define them (Java has no runner):
 * failed items and continue_on_error (D19, case 036), and the collect field
 * (D22, cases 039 and 040).
 */
class LoopCollectTest {

    /** ProcessItem returns {ok: 1}, fails with "bad item", then returns {ok: 3}. */
    private static LiveEngine engine(Map<String, Object> loopCfg, AtomicInteger calls, AtomicInteger afterCalls) {
        LiveEngine engine = new LiveEngine();
        engine.registerActivity("ProcessItem", input -> {
            int n = calls.incrementAndGet();
            if (n == 2) {
                throw new IllegalStateException("bad item");
            }
            Map<String, Object> out = new HashMap<>();
            out.put("ok", n);
            return out;
        });
        engine.registerActivity("After", input -> {
            afterCalls.incrementAndGet();
            return Map.of("after", true);
        });

        WorkflowStep each = new WorkflowStep();
        each.setId("step_each");
        each.setActivity("ProcessItem");
        each.setLoop(loopCfg);
        WorkflowStep after = new WorkflowStep();
        after.setId("step_after");
        after.setActivity("After");

        WorkflowBlueprint bp = new WorkflowBlueprint();
        bp.setWorkflowName("loop_collect");
        bp.setSteps(List.of(each, after));
        engine.registerBlueprint(bp);
        return engine;
    }

    private static Map<String, Object> loop(boolean continueOnError, String collect) {
        Map<String, Object> cfg = new HashMap<>();
        cfg.put("items_field", "items");
        cfg.put("continue_on_error", continueOnError);
        if (collect != null) {
            cfg.put("collect", collect);
        }
        return cfg;
    }

    private static Map<String, Object> input(String jobId, List<Object> items) {
        Map<String, Object> payload = new HashMap<>();
        payload.put("job_id", jobId);
        payload.put("items", new ArrayList<>(items));
        return payload;
    }

    private static Map<String, Object> outcome(int index, Object item, String key, Object value) {
        Map<String, Object> m = new HashMap<>();
        m.put("index", index);
        m.put("item", item);
        m.put(key, value);
        return m;
    }

    @Test
    @SuppressWarnings("unchecked")
    void continueOnErrorRecordsTheFailureAndGoesOn() {
        AtomicInteger calls = new AtomicInteger();
        LiveEngine engine = engine(loop(true, null), calls, new AtomicInteger());

        ExecutionState state = engine.executeSync("loop_collect", input("j-036", List.of("a", "b", "c")));

        assertEquals(ExecutionStatus.COMPLETED, state.getStatus());
        assertEquals(3, calls.get());
        assertEquals(3, state.getData().get("ok"));
        List<Object> results = (List<Object>) state.getData().get("step_each_results");
        assertEquals(3, results.size());
        assertEquals(Map.of("_error", "bad item", "_index", 1), results.get(1));

        StepExecutionTrace trace = state.getTraces().get(0);
        assertEquals("COMPLETED", trace.getStatus());
        assertEquals(3, trace.getOutputPayload().get("iterations"));
        assertEquals(List.of("item 1: bad item"), trace.getOutputPayload().get("failures"));
        assertFalse(state.getData().containsKey("batch"), "no collect field without collect");
    }

    @Test
    void collectHoldsEachItemsOutcome() {
        LiveEngine engine = engine(loop(true, "batch"), new AtomicInteger(), new AtomicInteger());

        ExecutionState state = engine.executeSync("loop_collect", input("j-039", List.of("a", "b", "c")));

        assertEquals(ExecutionStatus.COMPLETED, state.getStatus());
        Map<String, Object> expected = new HashMap<>();
        expected.put("total", 3);
        expected.put("succeeded", List.of(
            outcome(0, "a", "output", Map.of("ok", 1)),
            outcome(2, "c", "output", Map.of("ok", 3))));
        expected.put("failed", List.of(outcome(1, "b", "error", "bad item")));
        assertEquals(expected, state.getData().get("batch"));
    }

    @Test
    void collectWithNoItemsHasEmptyLists() {
        LiveEngine engine = engine(loop(true, "batch"), new AtomicInteger(), new AtomicInteger());

        ExecutionState state = engine.executeSync("loop_collect", input("j-039-empty", List.of()));

        assertEquals(Map.of("total", 0, "succeeded", List.of(), "failed", List.of()), state.getData().get("batch"));
    }

    @Test
    void aFailedItemFailsTheJobAndKeepsWhatWasCollected() {
        AtomicInteger calls = new AtomicInteger();
        AtomicInteger afterCalls = new AtomicInteger();
        LiveEngine engine = engine(loop(false, "batch"), calls, afterCalls);

        assertThrows(RuntimeException.class,
            () -> engine.executeSync("loop_collect", input("j-040", List.of("a", "b", "c"))));

        assertEquals(2, calls.get(), "the items after the failed one don't run");
        assertEquals(0, afterCalls.get());
        ExecutionState stored = engine.getStateStore().getState("j-040");
        assertEquals(ExecutionStatus.FAILED, stored.getStatus());
        assertTrue(stored.getError().contains("bad item"), stored.getError());
        Map<String, Object> expected = new HashMap<>();
        expected.put("total", 2);
        expected.put("succeeded", List.of(outcome(0, "a", "output", Map.of("ok", 1))));
        expected.put("failed", List.of(outcome(1, "b", "error", "bad item")));
        assertEquals(expected, stored.getData().get("batch"));
        StepExecutionTrace last = stored.getTraces().get(stored.getTraces().size() - 1);
        assertEquals("FAILED", last.getStatus());
        assertEquals("step_each", last.getStepId());
    }
}
