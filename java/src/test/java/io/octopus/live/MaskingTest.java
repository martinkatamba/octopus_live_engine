package io.octopus.live;

import com.fasterxml.jackson.databind.ObjectMapper;
import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.models.ExecutionStatus;
import io.octopus.live.domain.models.LiveEvent;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

import static org.junit.jupiter.api.Assertions.*;

/**
 * Decision D5 (cases 019 and 020): a masked field's real value appears nowhere
 * the engine records or shows a job: not in the state execute returns, the
 * stored job's data, output or traces, nor its events. Activities get the real
 * value, and so does a declared route's response.
 */
class MaskingTest {
    private static final String CARD = "4111111111111111";
    private static final String TOKEN = "tok_live_9f8e7d6c";
    private static final ObjectMapper MAPPER = new ObjectMapper();

    @TempDir
    Path tmp;

    private LiveEngine engine(List<Object> seenByActivities) throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("pay.yaml"), """
            workflow_name: pay
            version: "1.0.0"
            masking:
              fields: [card_number]
            steps:
              - id: step_charge
                activity: Charge
              - id: step_route
                branching_step: route
                conditions:
                  match: all
                  conditions:
                    - variable: charged
                      operator: equals
                      value: true
                then:
                  - id: step_secret
                    activity: Secret
                    mask_fields: [pin]
            api:
              - route: /api/v1/login
                method: POST
                steps:
                  - id: step_login
                    activity: Login
                    is_output: true
                    mask_fields: [access_token]
            """);
        Files.writeString(dir.resolve("fail.yaml"), """
            workflow_name: pay_fail
            version: "1.0.0"
            masking:
              fields: [card_number]
            steps:
              - id: step_charge
                activity: Decline
            """);
        LiveEngine engine = new LiveEngine();
        engine.registerActivity("Charge", in -> {
            seenByActivities.add(in.get("card_number"));
            return new HashMap<>(Map.of("charged", true));
        });
        engine.registerActivity("Secret", in -> new HashMap<>(Map.of("pin", "4321")));
        engine.registerActivity("Login", in -> new HashMap<>(Map.of("access_token", TOKEN, "user", "ada")));
        engine.registerActivity("Decline", in -> {
            seenByActivities.add(in.get("card_number"));
            throw new IllegalStateException("declined");
        });
        engine.loadBlueprintsFromDirectory(dir.toString());
        return engine;
    }

    private static Map<String, Object> input(String jobId) {
        Map<String, Object> in = new HashMap<>();
        in.put("job_id", jobId);
        in.put("card_number", CARD);
        return in;
    }

    @Test
    void storedJobReturnedStateAndEventsAreMasked() throws Exception {
        List<Object> seen = new ArrayList<>();
        LiveEngine engine = engine(seen);
        List<LiveEvent> events = new ArrayList<>();
        engine.getStateStore().subscribeEvents("job_mask_1", events::add);

        ExecutionState returned = engine.executeSync("pay", input("job_mask_1"));

        assertEquals(ExecutionStatus.COMPLETED, returned.getStatus());
        assertEquals(List.of(CARD), seen, "the activity gets the real value");

        ExecutionState stored = engine.getStateStore().getState("job_mask_1");
        assertEquals("********", stored.getData().get("card_number"));
        // A field masked by one step only (step_secret, inside a branch) is
        // hidden in the job's data too.
        assertEquals("********", stored.getData().get("pin"));
        assertEquals("********", returned.getData().get("card_number"));

        String all = MAPPER.writeValueAsString(stored) + MAPPER.writeValueAsString(returned)
            + MAPPER.writeValueAsString(events);
        assertFalse(all.contains(CARD), all);
        // The pin as a JSON string: a bare "4321" also matches timings such
        // as "duration_ms":0.014321.
        assertFalse(all.contains("\"4321\""), all);
        assertTrue(events.stream().anyMatch(e -> "workflow_completed".equals(e.getEvent())));
    }

    @Test
    void failedJobIsStoredMasked() throws Exception {
        List<Object> seen = new ArrayList<>();
        LiveEngine engine = engine(seen);

        assertThrows(RuntimeException.class, () -> engine.executeSync("pay_fail", input("job_mask_2")));

        assertEquals(List.of(CARD), seen);
        ExecutionState stored = engine.getStateStore().getState("job_mask_2");
        assertEquals(ExecutionStatus.FAILED, stored.getStatus());
        assertEquals("********", stored.getData().get("card_number"));
        assertFalse(MAPPER.writeValueAsString(stored).contains(CARD));
    }

    @Test
    void declaredRouteGetsTheRealOutputSeparately() throws Exception {
        LiveEngine engine = engine(new ArrayList<>());

        ExecutionState state = engine.executeEndpointSync("pay", null, "/api/v1/login", "POST",
            new HashMap<>(Map.of("job_id", "job_mask_3", "user", "ada")));

        assertEquals("********", state.getOutputData().get("access_token"));
        assertEquals(TOKEN, state.getRouteOutput().get("access_token"));
        assertFalse(MAPPER.writeValueAsString(state).contains(TOKEN), "route output is never serialized");
        ExecutionState stored = engine.getStateStore().getState("job_mask_3");
        assertNull(stored.getRouteOutput());
        assertFalse(MAPPER.writeValueAsString(stored).contains(TOKEN));
    }

    @Test
    void overHttpTheRouteAnswersWithTheTokenAndNothingElseShowsIt() throws Exception {
        LiveEngine engine = engine(new ArrayList<>());
        engine.startServer(0);
        int port = engine.getServerPort();
        try {
            HttpClient http = HttpClient.newHttpClient();
            String base = "http://127.0.0.1:" + port;
            HttpResponse<String> login = http.send(HttpRequest.newBuilder(URI.create(base + "/api/v1/login"))
                    .header("Content-Type", "application/json").header("X-Job-ID", "job_mask_4")
                    .POST(HttpRequest.BodyPublishers.ofString("{\"user\": \"ada\"}")).build(),
                HttpResponse.BodyHandlers.ofString());
            assertEquals(200, login.statusCode(), login.body());
            assertTrue(login.body().contains(TOKEN), login.body());

            HttpResponse<String> exec = http.send(HttpRequest.newBuilder(URI.create(base + "/api/v1.0.0/pay/execute"))
                    .header("Content-Type", "application/json")
                    .POST(HttpRequest.BodyPublishers.ofString("{\"card_number\": \"" + CARD + "\"}")).build(),
                HttpResponse.BodyHandlers.ofString());
            assertEquals(200, exec.statusCode(), exec.body());
            assertFalse(exec.body().contains(CARD), exec.body());

            HttpResponse<String> jobs = http.send(HttpRequest.newBuilder(URI.create(base + "/api/jobs")).GET().build(),
                HttpResponse.BodyHandlers.ofString());
            assertEquals(200, jobs.statusCode(), jobs.body());
            assertTrue(jobs.body().contains("job_mask_4"), jobs.body());
            assertFalse(jobs.body().contains(TOKEN), jobs.body());
            assertFalse(jobs.body().contains(CARD), jobs.body());
        } finally {
            engine.stopServer();
        }
    }
    /**
     * The tutorial's 16 and 17: a field a step masks is masked in every
     * step's live events and traces, not only its own, and the step's own
     * mask_value stays on its trace (the stored job re-masked it with the
     * blueprint's).
     */
    @Test
    void aStepsMaskedFieldIsMaskedEverywhereWithItsOwnMaskValueOnItsTrace() throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("cards.yaml"), """
            workflow_name: cards
            masking:
              fields: [cvv]
              mask_value: "[hidden]"
            steps:
              - id: tokenize
                activity: Tokenize
                masking:
                  fields: [card_number]
                  mask_value: "[tok]"
              - id: save
                activity: Save
            """);
        LiveEngine engine = new LiveEngine();
        engine.registerActivity("Tokenize", in -> new HashMap<>(Map.of("token", "tok_1")));
        engine.registerActivity("Save", in -> new HashMap<>(Map.of("saved", true)));
        engine.loadBlueprintsFromDirectory(dir.toString());
        List<LiveEvent> events = new ArrayList<>();
        engine.getStateStore().subscribeEvents("job_cards", events::add);

        Map<String, Object> in = new HashMap<>();
        in.put("job_id", "job_cards");
        in.put("card_number", CARD);
        in.put("cvv", "123");
        engine.executeSync("cards", in);

        String all = MAPPER.writeValueAsString(events);
        assertFalse(events.isEmpty());
        assertFalse(all.contains(CARD), all);
        assertFalse(all.contains("\"123\""), all);
        ExecutionState stored = engine.getStateStore().getState("job_cards");
        Map<String, Object> tokenize = stored.getTraces().stream().filter(t -> "tokenize".equals(t.getStepId())).findFirst().orElseThrow().getInputPayload();
        Map<String, Object> save = stored.getTraces().stream().filter(t -> "save".equals(t.getStepId())).findFirst().orElseThrow().getInputPayload();
        assertEquals("[tok]", tokenize.get("card_number"));
        assertEquals("[hidden]", save.get("card_number"));
    }
}
