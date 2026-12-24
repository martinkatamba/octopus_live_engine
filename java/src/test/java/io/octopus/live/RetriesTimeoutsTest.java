package io.octopus.live;

import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.models.ExecutionStatus;
import io.octopus.live.domain.models.StepExecutionTrace;
import io.octopus.live.domain.models.WorkflowStep;
import io.octopus.live.domain.services.middleware.ValidationException;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.atomic.AtomicInteger;

import static org.junit.jupiter.api.Assertions.*;

/**
 * A step's retry_policy and timeout_seconds (D17), as conformance cases 006,
 * 007 and 034 define them.
 */
class RetriesTimeoutsTest {

    private static LiveEngine engine(Path dir, String yaml) throws Exception {
        Files.writeString(dir.resolve("bp.yaml"), yaml);
        return new LiveEngine();
    }

    /** Runs the workflow as job {@code jobId}; a failed run's state is the stored job. */
    private static ExecutionState run(LiveEngine engine, String workflow, String jobId) {
        Map<String, Object> input = new HashMap<>();
        input.put("job_id", jobId);
        try {
            return engine.executeSync(workflow, input);
        } catch (RuntimeException e) {
            ExecutionState stored = engine.getStateStore().getState(jobId);
            assertNotNull(stored, "the failed job is stored");
            return stored;
        }
    }

    private static StepExecutionTrace trace(ExecutionState state, String stepId) {
        return state.getTraces().stream().filter(t -> stepId.equals(t.getStepId())).findFirst()
                .orElseThrow(() -> new AssertionError("no trace for " + stepId));
    }

    @Test
    void aFailingStepIsRetriedUntilItSucceeds(@TempDir Path dir) throws Exception {
        LiveEngine engine = engine(dir, """
            workflow_name: retry
            steps:
              - id: step_flaky
                activity: Flaky
                retry_policy: {max_attempts: 3, initial_interval_ms: 1}
            """);
        AtomicInteger calls = new AtomicInteger();
        engine.registerActivity("Flaky", in -> {
            if (calls.incrementAndGet() < 3) throw new RuntimeException("transient");
            return Map.of("ok", true);
        });
        engine.loadBlueprintsFromDirectory(dir.toString());

        ExecutionState state = run(engine, "retry", "j1");
        assertEquals(ExecutionStatus.COMPLETED, state.getStatus());
        assertEquals(true, state.getData().get("ok"));
        assertEquals(3, calls.get());
        assertEquals(3, trace(state, "step_flaky").getAttempts());
    }

    @Test
    void retriesStopAtMaxAttemptsAndTheJobFails(@TempDir Path dir) throws Exception {
        LiveEngine engine = engine(dir, """
            workflow_name: exhausted
            steps:
              - id: step_down
                activity: AlwaysFail
                retry_policy: {max_attempts: 2, initial_interval_ms: 1}
              - id: step_after
                activity: After
            """);
        AtomicInteger calls = new AtomicInteger();
        AtomicInteger after = new AtomicInteger();
        engine.registerActivity("AlwaysFail", in -> {
            calls.incrementAndGet();
            throw new RuntimeException("provider down");
        });
        engine.registerActivity("After", in -> {
            after.incrementAndGet();
            return Map.of();
        });
        engine.loadBlueprintsFromDirectory(dir.toString());

        ExecutionState state = run(engine, "exhausted", "j1");
        assertEquals(ExecutionStatus.FAILED, state.getStatus());
        assertTrue(state.getError().contains("provider down"), state.getError());
        assertEquals(2, calls.get());
        assertEquals(0, after.get());
        StepExecutionTrace t = trace(state, "step_down");
        assertEquals("FAILED", t.getStatus());
        assertEquals(2, t.getAttempts());
    }

    @Test
    void aStepWithoutRetryPolicyRunsOnce(@TempDir Path dir) throws Exception {
        LiveEngine engine = engine(dir, """
            workflow_name: once
            steps:
              - id: step_once
                activity: Fail
            """);
        AtomicInteger calls = new AtomicInteger();
        engine.registerActivity("Fail", in -> {
            calls.incrementAndGet();
            throw new RuntimeException("no");
        });
        engine.loadBlueprintsFromDirectory(dir.toString());

        ExecutionState state = run(engine, "once", "j1");
        assertEquals(ExecutionStatus.FAILED, state.getStatus());
        assertEquals(1, calls.get());
        assertEquals(1, trace(state, "step_once").getAttempts());
    }

    @Test
    void aFourHundredErrorIsNotRetriedAndKeepsItsStatus(@TempDir Path dir) throws Exception {
        LiveEngine engine = engine(dir, """
            workflow_name: rejected
            steps:
              - id: step_validate
                activity: Validate
                retry_policy: {max_attempts: 3, initial_interval_ms: 1}
            """);
        AtomicInteger calls = new AtomicInteger();
        engine.registerActivity("Validate", in -> {
            calls.incrementAndGet();
            throw new ValidationException("amount must be positive");
        });
        engine.loadBlueprintsFromDirectory(dir.toString());

        ExecutionState state = run(engine, "rejected", "j1");
        assertEquals(ExecutionStatus.FAILED, state.getStatus());
        assertEquals(1, calls.get());
        assertEquals(400, state.getErrorCode());
        assertEquals("ValidationException", state.getErrorType());
    }

    @Test
    void theWaitGrowsByTheCoefficientUpToTheMaximum(@TempDir Path dir) throws Exception {
        LiveEngine engine = engine(dir, """
            workflow_name: backoff
            steps:
              - id: step_flaky
                activity: Flaky
                retry_policy:
                  max_attempts: 4
                  initial_interval_ms: 50
                  backoff_coefficient: 4
                  maximum_interval_ms: 120
            """);
        List<Long> at = new ArrayList<>();
        engine.registerActivity("Flaky", in -> {
            at.add(System.nanoTime());
            throw new RuntimeException("down");
        });
        engine.loadBlueprintsFromDirectory(dir.toString());

        run(engine, "backoff", "j1");
        assertEquals(4, at.size());
        long[] gaps = new long[3];
        for (int i = 0; i < 3; i++) gaps[i] = (at.get(i + 1) - at.get(i)) / 1_000_000;
        // 50, then 200 capped at 120, then 800 capped at 120. A sleep never
        // ends early, so the lower bounds are exact; the one upper bound only
        // tells a capped third wait (120) from an uncapped one (800), with
        // room for a busy machine.
        assertTrue(gaps[0] >= 45, "first wait " + gaps[0]);
        assertTrue(gaps[1] >= 115, "second wait grows: " + gaps[1]);
        assertTrue(gaps[2] >= 115, "third wait " + gaps[2]);
        assertTrue(gaps[2] < 600, "third wait is capped: " + gaps[2]);
    }

    @Test
    void aSlowAttemptFailsWithActivityTimeout(@TempDir Path dir) throws Exception {
        LiveEngine engine = engine(dir, """
            workflow_name: slow
            steps:
              - id: step_slow
                activity: Slow
                timeout_seconds: 1
              - id: step_next
                activity: Next
            """);
        AtomicInteger next = new AtomicInteger();
        engine.registerActivity("Slow", in -> {
            try {
                Thread.sleep(2500);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
            return Map.of("slow", true);
        });
        engine.registerActivity("Next", in -> {
            next.incrementAndGet();
            return Map.of();
        });
        engine.loadBlueprintsFromDirectory(dir.toString());

        long start = System.nanoTime();
        ExecutionState state = run(engine, "slow", "j1");
        long tookMs = (System.nanoTime() - start) / 1_000_000;
        assertTrue(tookMs < 2000, "the step stops waiting at its timeout, took " + tookMs + " ms");
        assertEquals(ExecutionStatus.FAILED, state.getStatus());
        assertEquals(504, state.getErrorCode());
        assertEquals("ActivityTimeout", state.getErrorType());
        assertTrue(state.getError().contains("did not finish within 1s"), state.getError());
        assertEquals(0, next.get());
    }

    @Test
    void theTimeoutBoundsEachAttempt(@TempDir Path dir) throws Exception {
        LiveEngine engine = engine(dir, """
            workflow_name: slow_then_fast
            steps:
              - id: step_call
                activity: Call
                timeout_seconds: 1
                retry_policy: {max_attempts: 2, initial_interval_ms: 1}
            """);
        AtomicInteger calls = new AtomicInteger();
        engine.registerActivity("Call", in -> {
            if (calls.incrementAndGet() == 1) {
                try {
                    Thread.sleep(1500);
                } catch (InterruptedException e) {
                    Thread.currentThread().interrupt();
                }
            }
            return Map.of("answered", calls.get());
        });
        engine.loadBlueprintsFromDirectory(dir.toString());

        ExecutionState state = run(engine, "slow_then_fast", "j1");
        assertEquals(ExecutionStatus.COMPLETED, state.getStatus());
        assertEquals(2, state.getData().get("answered"));
        assertEquals(2, trace(state, "step_call").getAttempts());
    }

    @Test
    void anExceptionsEntryCanMapActivityTimeout(@TempDir Path dir) throws Exception {
        LiveEngine engine = engine(dir, """
            workflow_name: mapped
            steps:
              - id: step_slow
                activity: Slow
                timeout_seconds: 1
                exceptions:
                  - exception: ActivityTimeout
                    code: 503
                    message: The bank is slow; try again later.
            """);
        engine.registerActivity("Slow", in -> {
            try {
                Thread.sleep(2500);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
            return Map.of();
        });
        engine.loadBlueprintsFromDirectory(dir.toString());

        ExecutionState state = run(engine, "mapped", "j1");
        assertEquals(ExecutionStatus.FAILED, state.getStatus());
        assertEquals(503, state.getErrorCode());
        assertEquals("The bank is slow; try again later.", state.getError());
    }

    @Test
    void aStepWithoutTimeoutHasNoLimit() {
        assertEquals(0, new WorkflowStep().getTimeoutSeconds());
    }

    @Test
    void loopItemsAreRetriedToo(@TempDir Path dir) throws Exception {
        LiveEngine engine = engine(dir, """
            workflow_name: loop_retry
            steps:
              - id: step_each
                activity: Ship
                loop: {items_field: orders}
                retry_policy: {max_attempts: 2, initial_interval_ms: 1}
            """);
        Map<Object, AtomicInteger> calls = new HashMap<>();
        engine.registerActivity("Ship", in -> {
            int n = calls.computeIfAbsent(in.get("item"), k -> new AtomicInteger()).incrementAndGet();
            if (n == 1) throw new RuntimeException("busy");
            return Map.of("shipped", in.get("item"));
        });
        engine.loadBlueprintsFromDirectory(dir.toString());

        Map<String, Object> input = new HashMap<>();
        input.put("orders", List.of("A", "B"));
        ExecutionState state = engine.executeSync("loop_retry", input);
        assertEquals(ExecutionStatus.COMPLETED, state.getStatus());
        assertEquals(2, calls.get("A").get());
        assertEquals(2, calls.get("B").get());
    }
    static class CardDeclined extends RuntimeException {
        CardDeclined(String m) { super(m); }
    }

    /**
     * D35, the tutorial's 8: an error that an exceptions entry naming its
     * type maps to a 4xx code isn't retried, as an error carrying its own
     * 4xx status isn't. An entry without a 4xx code leaves retries alone.
     */
    @Test
    void anErrorAnEntryMapsTo4xxIsNotRetried(@TempDir Path dir) throws Exception {
        for (String code : List.of("code: 402", "code: 503", "")) {
            Path sub = Files.createTempDirectory(dir, "bp");
            LiveEngine engine = engine(sub, """
                workflow_name: pay
                steps:
                  - id: step_charge
                    activity: Charge
                    retry_policy: {max_attempts: 3, initial_interval_ms: 1}
                    exceptions:
                      - exception: CardDeclined
                        CODE
                """.replace("CODE", code));
            AtomicInteger calls = new AtomicInteger();
            engine.registerActivity("Charge", in -> {
                calls.incrementAndGet();
                throw new CardDeclined("card ending 4242 declined");
            });
            engine.loadBlueprintsFromDirectory(sub.toString());

            ExecutionState state = run(engine, "pay", "j-" + calls.hashCode());
            int want = code.equals("code: 402") ? 1 : 3;
            assertEquals(want, calls.get(), code);
            assertEquals(want, trace(state, "step_charge").getAttempts(), code);
            if (want == 1) assertEquals(402, state.getErrorCode());
        }
    }
}
