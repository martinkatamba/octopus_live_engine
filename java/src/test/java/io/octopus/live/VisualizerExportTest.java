package io.octopus.live;

import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.models.WorkflowBlueprint;
import io.octopus.live.domain.models.WorkflowStep;
import org.junit.jupiter.api.Test;

import java.util.HashMap;
import java.util.List;
import java.util.Map;

import static org.junit.jupiter.api.Assertions.*;

/** What the visualizer's exports read from the diagram. */
public class VisualizerExportTest {

    @Test
    @SuppressWarnings("unchecked")
    public void anOpenJobBringsItsTimingsWithoutPayloads() {
        LiveEngine engine = new LiveEngine();
        engine.registerActivity("Reserve", input -> Map.of("card", "4111"));
        engine.registerActivity("Ship", input -> Map.of("shipped", true));

        WorkflowBlueprint bp = new WorkflowBlueprint();
        bp.setWorkflowName("export_wf");
        bp.setVersion("1.0.0");
        bp.setMode("sync");
        WorkflowStep reserve = new WorkflowStep();
        reserve.setId("reserve");
        reserve.setActivity("Reserve");
        WorkflowStep ship = new WorkflowStep();
        ship.setId("ship");
        ship.setActivity("Ship");
        bp.setSteps(List.of(reserve, ship));
        engine.registerBlueprint(bp);

        ExecutionState state = engine.executeSync("export_wf", new HashMap<>());
        Map<String, Object> diagram = engine.getVisualizerUseCase().compileX6Diagram("export_wf", state.getJobId());
        Map<String, Object> job = (Map<String, Object>) diagram.get("job");
        assertNotNull(job, "no job in the diagram");
        assertEquals(state.getJobId(), job.get("job_id"));
        assertEquals("COMPLETED", job.get("status"));
        assertNotNull(job.get("started_at"));

        List<Map<String, Object>> timings = (List<Map<String, Object>>) job.get("timings");
        assertEquals(List.of("reserve", "ship"), timings.stream().map(t -> t.get("step_id")).toList());
        for (Map<String, Object> t : timings) {
            assertEquals(5, t.size(), "a timing has more than timings: " + t);
            assertTrue(t.get("duration_ms") instanceof Number);
        }
        // The payload's key: a bare "4111" also matches timings and times.
        assertFalse(job.toString().contains("card="), "the job brings payloads: " + job);

        Map<String, Object> bare = engine.getVisualizerUseCase().compileX6Diagram("export_wf", null);
        assertFalse(bare.containsKey("job"), "a blueprint has a job");
    }
}
