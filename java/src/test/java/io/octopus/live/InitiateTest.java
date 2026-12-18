package io.octopus.live;

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.models.ExecutionStatus;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.Map;

import static org.junit.jupiter.api.Assertions.*;

/**
 * A job started in the background (initiateAsync, POST /initiate) runs under
 * the job ID it returns, and nothing saves the job over the run's own saves:
 * a quick job ends COMPLETED, not back at RUNNING.
 */
class InitiateTest {
    @TempDir
    Path tmp;

    private LiveEngine engine() throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("quick.yaml"), """
            workflow_name: quick
            version: "1.0.0"
            steps:
              - id: step_a
                activity: StepA
            """);
        LiveEngine engine = new LiveEngine();
        engine.registerActivity("StepA", in -> new HashMap<>(Map.of("a", 1)));
        engine.loadBlueprintsFromDirectory(dir.toString());
        return engine;
    }

    private static ExecutionState awaitStatus(LiveEngine engine, String jobId, ExecutionStatus want) throws InterruptedException {
        long deadline = System.currentTimeMillis() + 10_000;
        ExecutionState st = null;
        while (System.currentTimeMillis() < deadline) {
            st = engine.getStateStore().getState(jobId);
            if (st != null && st.getStatus() == want) return st;
            Thread.sleep(10);
        }
        fail("job " + jobId + " is " + (st == null ? "missing" : st.getStatus()) + ", want " + want);
        return null;
    }

    @Test
    void theRunUsesTheReturnedJobIdWhenNoneIsGiven() throws Exception {
        LiveEngine engine = engine();
        ExecutionState started = engine.initiateAsync("quick", new HashMap<>());
        ExecutionState done = awaitStatus(engine, started.getJobId(), ExecutionStatus.COMPLETED);
        assertEquals(1, done.getData().get("a"));
        assertEquals(1, engine.getStateStore().listStates("quick", 10).size(), "one job, not two");
    }

    @Test
    void overHttpAQuickJobStaysCompletedAndKeepsItsOrigin() throws Exception {
        LiveEngine engine = engine();
        engine.startServer(0);
        int port = engine.getServerPort();
        try {
            HttpClient http = HttpClient.newHttpClient();
            for (int i = 0; i < 20; i++) {
                HttpResponse<String> resp = http.send(HttpRequest.newBuilder(
                        URI.create("http://127.0.0.1:" + port + "/api/v1.0.0/quick/initiate"))
                        .header("Content-Type", "application/json")
                        .POST(HttpRequest.BodyPublishers.ofString("{}")).build(),
                    HttpResponse.BodyHandlers.ofString());
                assertEquals(202, resp.statusCode(), resp.body());
                JsonNode body = new ObjectMapper().readTree(resp.body());
                String jobId = body.get("job_id").asText();
                assertEquals("INITIATED", body.get("status").asText());

                awaitStatus(engine, jobId, ExecutionStatus.COMPLETED);
                Thread.sleep(50);
                ExecutionState st = engine.getStateStore().getState(jobId);
                assertEquals(ExecutionStatus.COMPLETED, st.getStatus(), "job " + i + " went back to " + st.getStatus());
                assertEquals("/api/v1.0.0/quick/initiate", st.getRoute());
                assertEquals("POST", st.getMethod());
                assertEquals(Integer.valueOf(202), st.getStatusCode(), "the job records the 202 it was answered with");
                assertNotNull(st.getClientHost());
            }
        } finally {
            engine.stopServer();
        }
    }
}
