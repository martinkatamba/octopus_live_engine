package io.octopus.live;

import com.fasterxml.jackson.databind.ObjectMapper;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.Map;

import static org.junit.jupiter.api.Assertions.*;

/**
 * The tutorial's 29: the visualizer's rate-limit label says the blueprint's
 * limit, as the refusal's detail does, not a fixed "60 req/min".
 */
class RateLimitLabelTest {

    @Test
    void theRateLimitLabelSaysTheBlueprintsLimit(@TempDir Path dir) throws Exception {
        Files.writeString(dir.resolve("hosts.yaml"), """
            workflow_name: hosts
            version: "1.0.0"
            middlewares:
              - name: RateLimitMiddleware
                limit: 5
                window_seconds: 30
                exceptions:
                  - exception: RateLimitExceeded
                    code: 429
                    activity: AuditRate
            api:
              - route: /api/v1/hosts/hello
                method: GET
                steps:
                  - id: greet
                    activity: Greet
            """);
        LiveEngine engine = new LiveEngine();
        engine.registerActivity("Greet", in -> new HashMap<>());
        engine.registerActivity("AuditRate", in -> new HashMap<>());
        engine.loadBlueprintsFromDirectory(dir.toString());
        Map<String, Object> diagram = engine.getVisualizerUseCase().compileX6Diagram("hosts", null);
        String s = new ObjectMapper().writeValueAsString(diagram);
        assertTrue(s.contains("Quota: 5 req/30s"), s);
        assertFalse(s.contains("60 req/min"), s);
    }
}
