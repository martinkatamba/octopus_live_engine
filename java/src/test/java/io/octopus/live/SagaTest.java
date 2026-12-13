package io.octopus.live;

import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.models.ExecutionStatus;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.atomic.AtomicInteger;

import static org.junit.jupiter.api.Assertions.*;

/**
 * Decisions D4 and D9 (cases 014 and 028): a compensation's output is merged
 * into the job data, and once a pivot step has run, earlier steps are no
 * longer compensated.
 */
class SagaTest {
    @TempDir
    Path tmp;

    private LiveEngine engine(String steps, String failing, AtomicInteger released) throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("order.yaml"),
            "workflow_name: order\nversion: \"1.0.0\"\ncompensation_mode: sync\nsteps:\n" + steps);
        LiveEngine engine = new LiveEngine();
        for (String name : new String[] {"Reserve", "Capture", "Ship"}) {
            engine.registerActivity(name, in -> {
                if (name.equals(failing)) throw new IllegalStateException(name + " failed");
                return new HashMap<>(Map.of(name.toLowerCase() + "d", true));
            });
        }
        engine.registerActivity("Release", in -> {
            released.incrementAndGet();
            return new HashMap<>(Map.of("reservation_cancelled", true));
        });
        engine.loadBlueprintsFromDirectory(dir.toString());
        return engine;
    }

    private static final String RESERVE = "  - id: step_reserve\n    activity: Reserve\n    compensation: Release\n";
    private static final String CAPTURE_PIVOT = "  - id: step_capture\n    activity: Capture\n    pivot: true\n";
    private static final String SHIP = "  - id: step_ship\n    activity: Ship\n";

    private static ExecutionState failed(LiveEngine engine, String jobId) {
        assertThrows(RuntimeException.class, () -> engine.executeSync("order", new HashMap<>(Map.of("job_id", jobId))));
        return engine.getStateStore().getState(jobId);
    }

    @Test
    void compensationOutputIsMergedIntoTheJob() throws Exception {
        AtomicInteger released = new AtomicInteger();
        ExecutionState st = failed(engine(RESERVE + SHIP, "Ship", released), "job_saga_1");
        assertEquals(ExecutionStatus.ROLLED_BACK, st.getStatus());
        assertEquals(1, released.get());
        assertEquals(true, st.getData().get("reservation_cancelled"));
    }

    @Test
    void aDeclarativeCompensateMergesTheOutputToo() throws Exception {
        AtomicInteger released = new AtomicInteger();
        String rollback = "  - id: step_rollback\n    compensate: true\n    reason: flagged\n";
        ExecutionState st = failed(engine(RESERVE + rollback, null, released), "job_saga_2");
        assertEquals(ExecutionStatus.ROLLED_BACK, st.getStatus());
        assertEquals(true, st.getData().get("reservation_cancelled"));
    }

    @Test
    void afterAPivotEarlierStepsAreNotCompensated() throws Exception {
        AtomicInteger released = new AtomicInteger();
        ExecutionState st = failed(engine(RESERVE + CAPTURE_PIVOT + SHIP, "Ship", released), "job_saga_3");
        assertEquals(ExecutionStatus.FAILED, st.getStatus());
        assertEquals(0, released.get());
        assertTrue(st.getTraces().stream().anyMatch(t -> "step_capture.pivot".equals(t.getStepId())
            && Boolean.TRUE.equals(t.getOutputPayload().get("compensations_cleared"))));
    }

    @Test
    void aFailureAtThePivotStillCompensates() throws Exception {
        // The pivot hasn't run, so the steps before it are still undone.
        AtomicInteger released = new AtomicInteger();
        ExecutionState st = failed(engine(RESERVE + CAPTURE_PIVOT + SHIP, "Capture", released), "job_saga_4");
        assertEquals(ExecutionStatus.ROLLED_BACK, st.getStatus());
        assertEquals(1, released.get());
    }
}
