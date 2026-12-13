package io.octopus.live;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.stream.Collectors;

import static org.junit.jupiter.api.Assertions.*;

/**
 * Decision D18 (case 035): with no job, route or method named, the visualizer
 * draws the first declared route that has steps; with no routes, the
 * top-level steps.
 */
class VisualizerDefaultRouteTest {
    @TempDir
    Path tmp;

    private LiveEngine engine(String blueprint) throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("viz.yaml"), blueprint);
        LiveEngine engine = new LiveEngine();
        for (String a : new String[] {"Top", "First", "Second"}) {
            engine.registerActivity(a, in -> new HashMap<>());
        }
        engine.loadBlueprintsFromDirectory(dir.toString());
        return engine;
    }

    @SuppressWarnings("unchecked")
    private static Set<String> nodes(LiveEngine engine, String jobId, String route, String method) {
        Map<String, Object> graph = engine.getVisualizerUseCase().compileX6Diagram("viz", jobId, route, method);
        return ((List<Map<String, Object>>) graph.get("nodes")).stream()
            .map(n -> String.valueOf(n.get("id"))).collect(Collectors.toSet());
    }

    private static final String TOP = """
        workflow_name: viz
        version: "1.0.0"
        steps:
          - id: step_top
            activity: Top
        """;
    private static final String ROUTES = """
        api:
          - route: /viz/empty
            method: GET
          - route: /viz/first
            method: POST
            steps:
              - id: step_first
                activity: First
          - route: /viz/second
            method: POST
            steps:
              - id: step_second
                activity: Second
        """;

    @Test
    void withNothingNamedTheFirstRouteWithStepsIsDrawn() throws Exception {
        Set<String> ids = nodes(engine(TOP + ROUTES), null, null, null);
        assertTrue(ids.contains("node__step_first"), ids.toString());
        assertFalse(ids.contains("node__step_top"), ids.toString());
        assertFalse(ids.contains("node__step_second"), ids.toString());
        // The HTTP server passes empty strings for missing query parameters.
        assertEquals(ids, nodes(engine(TOP + ROUTES), "", "", ""));
    }

    @Test
    void aNamedRouteIsDrawn() throws Exception {
        Set<String> ids = nodes(engine(TOP + ROUTES), null, "/viz/second", "POST");
        assertTrue(ids.contains("node__step_second"), ids.toString());
        assertFalse(ids.contains("node__step_first"), ids.toString());
    }

    @Test
    void aJobThatRanTheTopLevelStepsIsDrawnWithThem() throws Exception {
        LiveEngine engine = engine(TOP + ROUTES);
        engine.executeSync("viz", new HashMap<>(Map.of("job_id", "job_viz_1")));
        Set<String> ids = nodes(engine, "job_viz_1", null, null);
        assertTrue(ids.contains("node__step_top"), ids.toString());
        assertFalse(ids.contains("node__step_first"), ids.toString());
    }

    @Test
    void withNoRoutesTheTopLevelStepsAreDrawn() throws Exception {
        Set<String> ids = nodes(engine(TOP), null, null, null);
        assertTrue(ids.contains("node__step_top"), ids.toString());
    }
}
