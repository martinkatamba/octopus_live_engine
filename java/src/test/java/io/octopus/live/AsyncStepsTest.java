package io.octopus.live;

import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.models.ExecutionStatus;
import io.octopus.live.domain.models.StepExecutionTrace;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

import static org.junit.jupiter.api.Assertions.*;

/**
 * Decision D7 (cases 022 and 023): an async step is dispatched without
 * waiting, and the stored job later records its outcome, ASYNC_COMPLETED with
 * its output or ASYNC_FAILED with its error. A failed async step doesn't fail
 * the job.
 */
class AsyncStepsTest {
    @TempDir
    Path tmp;

    private LiveEngine engine(CountDownLatch release, boolean fail) throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("receipt.yaml"), """
            workflow_name: receipt
            version: "1.0.0"
            masking:
              fields: [card_number]
            steps:
              - id: step_main
                activity: Main
              - id: step_receipt
                activity: SendReceipt
                async: true
            """);
        LiveEngine engine = new LiveEngine();
        engine.registerActivity("Main", in -> new HashMap<>(Map.of("main", true)));
        engine.registerActivity("SendReceipt", in -> {
            try {
                release.await(10, TimeUnit.SECONDS);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
            if (fail) throw new IllegalStateException("smtp down");
            return new HashMap<>(Map.of("sent", true, "card_number", "4111111111111111"));
        });
        engine.loadBlueprintsFromDirectory(dir.toString());
        return engine;
    }

    private static StepExecutionTrace trace(ExecutionState st, String stepId) {
        return st.getTraces().stream().filter(t -> stepId.equals(t.getStepId())).findFirst().orElseThrow();
    }

    /** Waits until the stored job's step leaves ASYNC_DISPATCHED. */
    private static ExecutionState awaitOutcome(LiveEngine engine, String jobId, String stepId) throws InterruptedException {
        long deadline = System.currentTimeMillis() + 10_000;
        while (System.currentTimeMillis() < deadline) {
            ExecutionState st = engine.getStateStore().getState(jobId);
            if (st != null && !"ASYNC_DISPATCHED".equals(trace(st, stepId).getStatus())) return st;
            Thread.sleep(20);
        }
        fail("step " + stepId + " of " + jobId + " stayed ASYNC_DISPATCHED");
        return null;
    }

    @Test
    void completedAsyncStepIsRecordedOnTheStoredJob() throws Exception {
        CountDownLatch release = new CountDownLatch(1);
        LiveEngine engine = engine(release, false);

        ExecutionState returned = engine.executeSync("receipt", new HashMap<>(Map.of("job_id", "job_async_1")));
        assertEquals(ExecutionStatus.COMPLETED, returned.getStatus());
        assertEquals("ASYNC_DISPATCHED", trace(returned, "step_receipt").getStatus(), "the run doesn't wait");
        release.countDown();

        ExecutionState stored = awaitOutcome(engine, "job_async_1", "step_receipt");
        StepExecutionTrace t = trace(stored, "step_receipt");
        assertEquals("ASYNC_COMPLETED", t.getStatus());
        assertEquals(true, t.getOutputPayload().get("sent"));
        assertEquals("********", t.getOutputPayload().get("card_number"), "the outcome is masked like the job");
        assertEquals("COMPLETED", trace(stored, "step_main").getStatus());
        assertEquals(ExecutionStatus.COMPLETED, stored.getStatus());
    }

    @Test
    void failedAsyncStepIsRecordedWithoutFailingTheJob() throws Exception {
        CountDownLatch release = new CountDownLatch(1);
        LiveEngine engine = engine(release, true);

        ExecutionState returned = engine.executeSync("receipt", new HashMap<>(Map.of("job_id", "job_async_2")));
        assertEquals(ExecutionStatus.COMPLETED, returned.getStatus());
        release.countDown();

        ExecutionState stored = awaitOutcome(engine, "job_async_2", "step_receipt");
        StepExecutionTrace t = trace(stored, "step_receipt");
        assertEquals("ASYNC_FAILED", t.getStatus());
        assertTrue(t.getErrorMessage().contains("smtp down"), t.getErrorMessage());
        assertEquals(ExecutionStatus.COMPLETED, stored.getStatus());
    }

    @Test
    void savingTheReturnedStateLaterKeepsTheOutcome() throws Exception {
        // The HTTP server saves the returned state again after the run; an
        // outcome that arrived in between must survive it.
        CountDownLatch release = new CountDownLatch(1);
        LiveEngine engine = engine(release, false);

        ExecutionState returned = engine.executeSync("receipt", new HashMap<>(Map.of("job_id", "job_async_3")));
        release.countDown();
        awaitOutcome(engine, "job_async_3", "step_receipt");

        returned.setRoute("/api/v1.0.0/receipt/execute");
        engine.saveExecutionState(returned);

        ExecutionState stored = engine.getStateStore().getState("job_async_3");
        assertEquals("/api/v1.0.0/receipt/execute", stored.getRoute());
        assertEquals("ASYNC_COMPLETED", trace(stored, "step_receipt").getStatus());
        assertEquals("ASYNC_DISPATCHED", trace(returned, "step_receipt").getStatus(), "the caller's copy is untouched");
    }
}
