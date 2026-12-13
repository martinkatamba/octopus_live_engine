package io.octopus.live;

import io.octopus.live.adapters.outbound.YamlBlueprintRepository;
import io.octopus.live.domain.models.MiddlewareConfig;
import io.octopus.live.domain.models.WorkflowBlueprint;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

import static org.junit.jupiter.api.Assertions.*;

/**
 * A middleware given by its name alone ({@code - CorrelationIdMiddleware}),
 * as blueprint-reference shows, uses the defaults; the blueprint used to be
 * skipped at load.
 */
class BareMiddlewareNameTest {
    @TempDir
    Path tmp;

    private Path blueprints() throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("mixed.yaml"), """
            workflow_name: mixed
            version: "1.0.0"
            middlewares:
              - CorrelationIdMiddleware
              - name: RateLimitMiddleware
                limit: 1
                window_seconds: 60
            steps:
              - id: step_a
                activity: StepA
            """);
        return dir;
    }

    private LiveEngine engine() throws Exception {
        Path dir = blueprints();
        LiveEngine engine = new LiveEngine();
        engine.registerActivity("StepA", in -> new HashMap<>(Map.of("a", 1)));
        engine.loadBlueprintsFromDirectory(dir.toString());
        return engine;
    }

    @Test
    void bothFormsLoad() throws Exception {
        YamlBlueprintRepository repo = new YamlBlueprintRepository();
        repo.loadFromDirectory(blueprints().toString());
        WorkflowBlueprint bp = repo.getBlueprint("mixed");
        assertNotNull(bp, "the blueprint was skipped at load");
        List<MiddlewareConfig> mws = bp.getMiddlewares();
        assertEquals(2, mws.size());
        assertEquals("CorrelationIdMiddleware", mws.get(0).getName());
        assertEquals("RateLimitMiddleware", mws.get(1).getName());
        assertEquals(1, mws.get(1).getLimit(), "the object form keeps its settings");
    }

    @Test
    void bothMiddlewaresRunOverHttp() throws Exception {
        LiveEngine engine = engine();
        engine.startServer(0);
        try {
            HttpClient http = HttpClient.newHttpClient();
            URI execute = URI.create("http://127.0.0.1:" + engine.getServerPort() + "/api/v1.0.0/mixed/execute");
            HttpRequest req = HttpRequest.newBuilder(execute).header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString("{}")).build();

            HttpResponse<String> first = http.send(req, HttpResponse.BodyHandlers.ofString());
            assertEquals(200, first.statusCode(), first.body());
            assertTrue(first.headers().firstValue("X-Correlation-ID").isPresent(),
                "the bare CorrelationIdMiddleware ran: " + first.headers().map());

            HttpResponse<String> second = http.send(req, HttpResponse.BodyHandlers.ofString());
            assertEquals(429, second.statusCode(), "the RateLimitMiddleware's limit of 1 applies: " + second.body());
        } finally {
            engine.stopServer();
        }
    }
}
