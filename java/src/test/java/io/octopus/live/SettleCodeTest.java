package io.octopus.live;

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.models.StepExecutionTrace;
import org.junit.jupiter.api.AfterEach;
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
 * D29: a settle step's status_code is what a declared route answers, a 204
 * goes out with no body, and the job lists report the code each job was
 * answered with and the step that settled it.
 */
class SettleCodeTest {

    private static final String ORDERS = """
        workflow_name: orders
        version: "1.0.0"
        api:
          - route: /api/v1/orders
            method: POST
            status_code: 201
            steps:
              - id: check_total
                condition:
                  field: total
                  operator: less_than_or_equal
                  value: 0
                  then_steps:
                    - id: mark
                      activity: Mark
                      is_output: true
                    - id: finish_zero_order
                      settle: true
                      status_code: 200
              - id: charge
                activity: Charge
                is_output: true
          - route: /api/v1/orders/cancel
            method: POST
            steps:
              - id: cancel
                activity: Mark
              - id: cancelled
                settle: true
                status_code: 204
          - route: /api/v1/orders/fail
            method: POST
            steps:
              - id: explode
                activity: Explode
                exceptions:
                  - exception: IllegalStateException
                    code: 409
                    message: Already shipped
        """;

    private static final ObjectMapper JSON = new ObjectMapper();
    private final HttpClient http = HttpClient.newHttpClient();

    @TempDir
    Path tmp;

    private LiveEngine engine;

    private LiveEngine load(String yaml) throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("bp.yaml"), yaml);
        LiveEngine e = new LiveEngine();
        e.registerActivity("Mark", in -> new HashMap<>(Map.of("marked", true)));
        e.registerActivity("Charge", in -> new HashMap<>(Map.of("charged", true)));
        e.registerActivity("Explode", in -> { throw new IllegalStateException("boom"); });
        e.loadBlueprintsFromDirectory(dir.toString());
        return e;
    }

    private LiveEngine serve() throws Exception {
        engine = load(ORDERS);
        engine.startServer(0);
        return engine;
    }

    @AfterEach
    void stop() {
        if (engine != null) engine.stopServer();
    }

    private HttpResponse<String> post(String path, String body, String jobId) throws Exception {
        HttpRequest.Builder req = HttpRequest.newBuilder(URI.create("http://127.0.0.1:" + engine.getServerPort() + path))
            .header("Content-Type", "application/json")
            .POST(HttpRequest.BodyPublishers.ofString(body));
        if (jobId != null) req.header("X-Job-ID", jobId);
        return http.send(req.build(), HttpResponse.BodyHandlers.ofString());
    }

    private JsonNode listed(String jobId) throws Exception {
        HttpResponse<String> res = http.send(HttpRequest.newBuilder(
                URI.create("http://127.0.0.1:" + engine.getServerPort() + "/api/jobs")).GET().build(),
            HttpResponse.BodyHandlers.ofString());
        assertEquals(200, res.statusCode(), res.body());
        for (JsonNode item : JSON.readTree(res.body())) {
            if (jobId.equals(item.get("job_id").asText())) return item;
        }
        fail("job " + jobId + " isn't listed: " + res.body());
        return null;
    }

    @Test
    void aSettleStepAnswersWithItsCode() throws Exception {
        serve();
        HttpResponse<String> settled = post("/api/v1/orders", "{\"total\": 0}", "job_zero");
        assertEquals(200, settled.statusCode(), settled.body());
        assertEquals(true, JSON.readTree(settled.body()).get("marked").asBoolean());

        HttpResponse<String> charged = post("/api/v1/orders", "{\"total\": 5}", "job_paid");
        assertEquals(201, charged.statusCode(), charged.body());

        ExecutionState zero = engine.getStateStore().getState("job_zero");
        assertEquals(Integer.valueOf(200), zero.getStatusCode());
        StepExecutionTrace trace = zero.settledBy();
        assertNotNull(trace);
        assertEquals("finish_zero_order", trace.getStepId());
        assertEquals(200, ((Number) trace.getOutputPayload().get("status_code")).intValue());
        assertEquals(Integer.valueOf(201), engine.getStateStore().getState("job_paid").getStatusCode());

        JsonNode zeroItem = listed("job_zero");
        assertEquals(200, zeroItem.get("status_code").asInt());
        assertEquals("finish_zero_order", zeroItem.get("settled_by").asText());
        JsonNode paidItem = listed("job_paid");
        assertEquals(201, paidItem.get("status_code").asInt());
        assertTrue(paidItem.get("settled_by").isNull(), paidItem.toString());

        // The per-workflow list says the same.
        HttpResponse<String> wf = http.send(HttpRequest.newBuilder(
                URI.create("http://127.0.0.1:" + engine.getServerPort() + "/api/v1.0.0/orders/jobs")).GET().build(),
            HttpResponse.BodyHandlers.ofString());
        assertTrue(wf.body().contains("\"settled_by\":\"finish_zero_order\""), wf.body());
    }

    @Test
    void theRawViewAndARepeatedJobIdAnswerTheSame() throws Exception {
        serve();
        assertEquals(200, post("/api/v1/orders?raw=1", "{\"total\": 0}", "job_raw").statusCode());
        // The same request again (D32: the query is part of the request).
        HttpResponse<String> again = post("/api/v1/orders?raw=1", "{\"total\": 0}", "job_raw");
        assertEquals(200, again.statusCode(), "a repeated job id answers as the first request did");
    }

    @Test
    void a204GoesOutWithNoBody() throws Exception {
        serve();
        HttpResponse<String> res = post("/api/v1/orders/cancel", "{}", "job_cancel");
        assertEquals(204, res.statusCode());
        assertEquals("", res.body());
        assertTrue(res.headers().firstValue("Content-Type").isEmpty(), res.headers().map().toString());
        assertEquals("job_cancel", res.headers().firstValue("X-Job-ID").orElse(null));
        assertEquals(204, listed("job_cancel").get("status_code").asInt());
    }

    @Test
    void aFailedJobRecordsItsFailureCode() throws Exception {
        serve();
        HttpResponse<String> res = post("/api/v1/orders/fail", "{}", "job_fail");
        assertEquals(409, res.statusCode(), res.body());
        assertEquals(Integer.valueOf(409), engine.getStateStore().getState("job_fail").getStatusCode());
        JsonNode item = listed("job_fail");
        assertEquals(409, item.get("status_code").asInt());
        assertTrue(item.get("settled_by").isNull());
    }

    @Test
    void aJobRunFromCodeRecordsNoCode() throws Exception {
        LiveEngine e = load(ORDERS);
        ExecutionState st = e.executeSync("orders", new HashMap<>(Map.of("job_id", "job_code", "total", 0)));
        assertNull(st.getStatusCode());
        assertNull(e.getStateStore().getState("job_code").getStatusCode());
    }

    // --- Load checks: the core's messages ------------------------------------

    private String refused(String steps) throws Exception {
        String yaml = "workflow_name: bad\nversion: \"1.0.0\"\napi:\n  - route: /api/v1/bad\n    method: POST\n    steps:\n" + steps;
        IllegalArgumentException e = assertThrows(IllegalArgumentException.class, () -> load(yaml));
        return e.getMessage();
    }

    @Test
    void aStatusCodeOnAStepThatDoesNotSettleIsRefused() throws Exception {
        String msg = refused("      - id: charge\n        activity: Charge\n        status_code: 201\n");
        assertTrue(msg.contains("blueprint \"bad\" step \"charge\": status_code is only for a settle, terminate or compensate step"), msg);
    }

    @Test
    void aSettleCodeOutside2xxIsRefused() throws Exception {
        for (int code : List.of(199, 300, 404)) {
            String msg = refused("      - id: stop\n        settle: true\n        status_code: " + code + "\n");
            assertTrue(msg.contains("blueprint \"bad\" step \"stop\": a settle step's status_code must be from 200 to 299"), msg);
        }
    }

    @Test
    void aSettleStepWithAConditionIsRefused() throws Exception {
        String msg = refused("""
                  - id: maybe
                    activity: Charge
                    condition:
                      field: total
                      operator: equals
                      value: 0
                      then_steps:
                        - id: stop
                          terminate: true
                          condition:
                            field: total
                            operator: equals
                            value: 0
            """);
        assertTrue(msg.contains("blueprint \"bad\" step \"stop\": a settle or terminate step can't have condition"
            + "; it settles before any condition is checked"), msg);
        assertTrue(msg.contains("then_steps: [{id: stop, settle: true}]"), msg);
    }

    @Test
    void aSettleStepInABranchLoads() throws Exception {
        load(ORDERS);
    }
}
