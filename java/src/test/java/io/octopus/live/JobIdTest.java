package io.octopus.live;

import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.services.JobIds;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.net.ServerSocket;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.HashSet;
import java.util.Map;
import java.util.Set;
import java.util.regex.Pattern;

import static org.junit.jupiter.api.Assertions.*;

/**
 * Decision D16 (case 033): a job started without a job_id gets {@code job_}
 * and a random (version 4) UUID, from the engine and over HTTP; a job_id the
 * client sends is used.
 */
class JobIdTest {
    private static final Pattern JOB_ID = Pattern.compile(
        "job_[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}");

    @TempDir
    Path tmp;

    private LiveEngine engine(boolean correlationMiddleware) throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("ids.yaml"), """
            workflow_name: ids
            version: "1.0.0"
            """ + (correlationMiddleware ? "middlewares:\n  - name: CorrelationIdMiddleware\n" : "") + """
            steps:
              - id: step_a
                activity: StepA
            """);
        LiveEngine engine = new LiveEngine();
        engine.registerActivity("StepA", in -> new HashMap<>(Map.of("a", 1)));
        engine.loadBlueprintsFromDirectory(dir.toString());
        return engine;
    }

    @Test
    void newJobIdsAreJobAndAVersion4Uuid() {
        Set<String> seen = new HashSet<>();
        for (int i = 0; i < 100; i++) {
            String id = JobIds.newJobId();
            assertTrue(JOB_ID.matcher(id).matches(), id);
            assertTrue(seen.add(id), "duplicate " + id);
        }
    }

    @Test
    void engineGeneratesTheFormatAndKeepsAGivenId() throws Exception {
        LiveEngine engine = engine(false);

        ExecutionState state = engine.executeSync("ids", new HashMap<>());
        assertTrue(JOB_ID.matcher(state.getJobId()).matches(), state.getJobId());
        assertEquals(state.getJobId(), state.getData().get("job_id"));

        ExecutionState async = engine.initiateAsync("ids", new HashMap<>());
        assertTrue(JOB_ID.matcher(async.getJobId()).matches(), async.getJobId());

        ExecutionState given = engine.executeSync("ids", new HashMap<>(Map.of("job_id", "order-42")));
        assertEquals("order-42", given.getJobId());
    }

    @Test
    void overHttpWithAndWithoutTheCorrelationMiddleware() throws Exception {
        for (boolean correlation : new boolean[] {false, true}) {
            LiveEngine engine = engine(correlation);
            int port;
            try (ServerSocket s = new ServerSocket(0)) {
                port = s.getLocalPort();
            }
            engine.startServer(port);
            try {
                HttpClient http = HttpClient.newHttpClient();
                URI execute = URI.create("http://localhost:" + port + "/api/v1.0.0/ids/execute");

                HttpResponse<String> none = http.send(HttpRequest.newBuilder(execute)
                        .header("Content-Type", "application/json")
                        .POST(HttpRequest.BodyPublishers.ofString("{}")).build(),
                    HttpResponse.BodyHandlers.ofString());
                assertEquals(200, none.statusCode(), none.body());
                String id = none.headers().firstValue("X-Job-ID").orElse("");
                assertTrue(JOB_ID.matcher(id).matches(), "correlation=" + correlation + ": " + id);
                assertNotNull(engine.getStateStore().getState(id));

                HttpResponse<String> body = http.send(HttpRequest.newBuilder(execute)
                        .header("Content-Type", "application/json")
                        .POST(HttpRequest.BodyPublishers.ofString("{\"job_id\": \"order-42\"}")).build(),
                    HttpResponse.BodyHandlers.ofString());
                assertEquals(200, body.statusCode(), body.body());
                assertEquals("order-42", body.headers().firstValue("X-Job-ID").orElse(""),
                    "correlation=" + correlation);
                assertNotNull(engine.getStateStore().getState("order-42"));

                HttpResponse<String> header = http.send(HttpRequest.newBuilder(execute)
                        .header("Content-Type", "application/json").header("X-Job-ID", "order-43")
                        .POST(HttpRequest.BodyPublishers.ofString("{}")).build(),
                    HttpResponse.BodyHandlers.ofString());
                assertEquals("order-43", header.headers().firstValue("X-Job-ID").orElse(""),
                    "correlation=" + correlation);
            } finally {
                engine.stopServer();
            }
        }
    }
}
