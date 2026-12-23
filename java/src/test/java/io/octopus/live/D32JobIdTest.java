package io.octopus.live;

import com.fasterxml.jackson.databind.ObjectMapper;
import io.octopus.live.adapters.outbound.InMemoryStateStore;
import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.models.ExecutionStatus;
import io.octopus.live.domain.services.JobIdRefusalException;
import io.octopus.live.domain.services.middleware.LiveMiddleware;
import io.octopus.live.domain.services.middleware.LiveRequestContext;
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
 * Decision D32: job IDs come from X-Job-ID or the body's job_id only, and a
 * repeat replays only for the same caller sending the same request; anything
 * else is refused, and a stored job is never overwritten.
 */
class D32JobIdTest {
    private static final ObjectMapper JSON = new ObjectMapper();
    private static final String ORDERS = """
        workflow_name: orders
        version: "1.0.0"
        steps:
          - id: place
            activity: Place
        api:
          - route: /api/orders
            method: POST
            steps:
              - id: place
                activity: Place
                is_output: true
          - route: /api/orders/{order}
            method: PUT
            steps:
              - id: place
                activity: Place
                is_output: true
          - route: /api/refunds
            method: POST
            steps:
              - id: place
                activity: Place
                is_output: true
        """;

    @TempDir
    Path tmp;

    private final List<Object> runs = new ArrayList<>();

    private LiveEngine engine(String blueprint, InMemoryStateStore store) throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("orders.yaml"), blueprint);
        LiveEngine engine = new LiveEngine();
        if (store != null) engine.setStateStore(store);
        engine.registerActivity("Place", in -> {
            runs.add(in.get("item"));
            if ("boom".equals(in.get("item"))) throw new IllegalStateException("out of stock");
            return new HashMap<>(Map.of("placed", String.valueOf(in.get("item"))));
        });
        engine.loadBlueprintsFromDirectory(dir.toString());
        return engine;
    }

    private static HttpResponse<String> send(int port, String method, String path, String body, String... headers)
            throws Exception {
        HttpRequest.Builder b = HttpRequest.newBuilder(URI.create("http://127.0.0.1:" + port + path))
                .header("Content-Type", "application/json")
                .method(method, HttpRequest.BodyPublishers.ofString(body));
        for (int i = 0; i < headers.length; i += 2) b.header(headers[i], headers[i + 1]);
        return HttpClient.newHttpClient().send(b.build(), HttpResponse.BodyHandlers.ofString());
    }

    private static String jobId(HttpResponse<String> res) {
        return res.headers().firstValue("X-Job-ID").orElse("");
    }

    @Test
    void tracingHeadersTheCorrelationIdAndTheQueryNeverNameAJob() throws Exception {
        LiveEngine engine = engine(ORDERS + "middlewares:\n  - name: CorrelationIdMiddleware\n", null);
        engine.startServer(0);
        int port = engine.getServerPort();
        try {
            for (String header : new String[] {"X-Request-ID", "X-Correlation-ID"}) {
                HttpResponse<String> res = send(port, "POST", "/api/orders", "{\"item\":\"tea\"}", header, "trace-1");
                assertEquals(200, res.statusCode(), res.body());
                assertNotEquals("trace-1", jobId(res), header);
                assertTrue(jobId(res).startsWith("job_"), jobId(res));
            }
            HttpResponse<String> query = send(port, "POST", "/api/orders?job_id=query-1", "{\"item\":\"tea\"}");
            assertEquals(200, query.statusCode(), query.body());
            assertTrue(jobId(query).startsWith("job_"), jobId(query));

            HttpResponse<String> executed = send(port, "POST", "/api/v1.0.0/orders/execute", "{\"item\":\"tea\"}",
                    "X-Request-ID", "trace-2");
            assertTrue(jobId(executed).startsWith("job_"), jobId(executed));
            HttpResponse<String> initiated = send(port, "POST", "/api/v1.0.0/orders/initiate", "{\"item\":\"tea\"}",
                    "X-Correlation-ID", "trace-3");
            assertEquals(202, initiated.statusCode(), initiated.body());
            assertTrue(jobId(initiated).startsWith("job_"), jobId(initiated));

            HttpResponse<String> body = send(port, "PUT", "/api/orders/o-1", "{\"item\":\"tea\",\"job_id\":\"body-1\"}");
            assertEquals("body-1", jobId(body));
        } finally {
            engine.stopServer();
        }
    }

    @Test
    void aRepeatedJobIdReplaysOnlyTheSameRequest() throws Exception {
        LiveEngine engine = engine(ORDERS, null);
        engine.startServer(0);
        int port = engine.getServerPort();
        String[] id = {"X-Job-ID", "order-7"};
        try {
            HttpResponse<String> first = send(port, "POST", "/api/orders", "{\"item\":\"tea\"}", id);
            assertEquals(200, first.statusCode(), first.body());
            ExecutionState stored = engine.getStateStore().getState("order-7");

            HttpResponse<String> again = send(port, "POST", "/api/orders", "{\"item\":\"tea\"}",
                    "X-Job-ID", "order-7", "X-Forwarded-For", "10.9.9.9");
            assertEquals(200, again.statusCode(), again.body());
            assertEquals(first.body(), again.body());
            assertEquals(1, runs.size());

            HttpResponse<String> changed = send(port, "POST", "/api/orders", "{\"item\":\"coffee\"}", id);
            assertEquals(422, changed.statusCode(), changed.body());
            Map<?, ?> refusal = JSON.readValue(changed.body(), Map.class);
            assertEquals("JobIdReused", refusal.get("error"));
            assertTrue(refusal.containsKey("status") && refusal.get("status") == null, changed.body());
            assertFalse(changed.body().contains("tea"), changed.body());
            assertTrue(changed.headers().firstValue("X-Execution-Status").isEmpty());

            HttpResponse<String> other = send(port, "POST", "/api/refunds", "{\"item\":\"tea\"}", id);
            assertEquals(409, other.statusCode(), other.body());
            assertTrue(other.body().contains("JobIdInUse"), other.body());

            HttpResponse<String> executed = send(port, "POST", "/api/v1.0.0/orders/execute", "{\"item\":\"tea\"}", id);
            assertEquals(409, executed.statusCode(), executed.body());

            HttpResponse<String> initiated = send(port, "POST", "/api/v1.0.0/orders/initiate", "{\"item\":\"tea\"}", id);
            assertEquals(409, initiated.statusCode(), initiated.body());
            assertTrue(initiated.body().contains("JobIdInUse") && !initiated.body().contains("tea"), initiated.body());
            assertEquals("order-7", jobId(initiated));

            assertEquals(1, runs.size());
            ExecutionState after = engine.getStateStore().getState("order-7");
            assertEquals(stored.getClientHost(), after.getClientHost());
            assertEquals(stored.getDurationMs(), after.getDurationMs());
            assertEquals(ExecutionStatus.COMPLETED, after.getStatus());
            assertEquals("/api/orders", after.getRoute());

            // /execute's own repeat replays.
            HttpResponse<String> ex1 = send(port, "POST", "/api/v1.0.0/orders/execute", "{\"item\":\"tea\"}", "X-Job-ID", "ex-1");
            HttpResponse<String> ex2 = send(port, "POST", "/api/v1.0.0/orders/execute", "{\"item\":\"tea\"}", "X-Job-ID", "ex-1");
            assertEquals(200, ex1.statusCode(), ex1.body());
            assertEquals(200, ex2.statusCode(), ex2.body());
            assertEquals(2, runs.size());
        } finally {
            engine.stopServer();
        }
    }

    @Test
    void anotherCallersJobIdIsInUse() throws Exception {
        LiveEngine engine = engine(ORDERS, null);
        engine.addMiddleware(new LiveMiddleware("TestCaller") {
            @Override
            public void process(LiveRequestContext ctx) {
                String who = ctx.getHeaders().get("x-test-client");
                if (who != null) {
                    ctx.setAuth("test");
                    ctx.setClientId(who);
                }
            }
        });
        engine.startServer(0);
        int port = engine.getServerPort();
        try {
            HttpResponse<String> first = send(port, "POST", "/api/orders", "{\"item\":\"tea\"}",
                    "X-Job-ID", "shared-1", "X-Test-Client", "app-a");
            assertEquals(200, first.statusCode(), first.body());
            HttpResponse<String> same = send(port, "POST", "/api/orders", "{\"item\":\"tea\"}",
                    "X-Job-ID", "shared-1", "X-Test-Client", "app-a");
            assertEquals(200, same.statusCode(), same.body());
            HttpResponse<String> other = send(port, "POST", "/api/orders", "{\"item\":\"tea\"}",
                    "X-Job-ID", "shared-1", "X-Test-Client", "app-b");
            assertEquals(409, other.statusCode(), other.body());
            assertTrue(other.body().contains("JobIdInUse") && !other.body().contains("tea"), other.body());
            HttpResponse<String> anonymous = send(port, "POST", "/api/orders", "{\"item\":\"tea\"}", "X-Job-ID", "shared-1");
            assertEquals(409, anonymous.statusCode(), anonymous.body());
            assertEquals(1, runs.size());
        } finally {
            engine.stopServer();
        }
    }

    @Test
    void aFailedJobReplaysItsFailure() throws Exception {
        LiveEngine engine = engine(ORDERS, null);
        engine.startServer(0);
        int port = engine.getServerPort();
        try {
            HttpResponse<String> first = send(port, "POST", "/api/orders", "{\"item\":\"boom\"}", "X-Job-ID", "boom-1");
            assertTrue(first.statusCode() >= 400, first.body());
            ExecutionState stored = engine.getStateStore().getState("boom-1");

            HttpResponse<String> again = send(port, "POST", "/api/orders", "{\"item\":\"boom\"}",
                    "X-Job-ID", "boom-1", "X-Forwarded-For", "10.9.9.9");
            assertEquals(first.statusCode(), again.statusCode(), again.body());
            assertEquals(first.body(), again.body());
            assertEquals(1, runs.size());

            ExecutionState after = engine.getStateStore().getState("boom-1");
            assertEquals(stored.getErrorType(), after.getErrorType());
            assertEquals(stored.getClientHost(), after.getClientHost());
            assertEquals(stored.getDurationMs(), after.getDurationMs());
        } finally {
            engine.stopServer();
        }
    }

    @Test
    void aRefusedRequestLeavesTheNamedJobAlone() throws Exception {
        LiveEngine engine = engine(ORDERS + "middlewares:\n  - name: ApiKeyAuthMiddleware\n    valid_keys: [k-1]\n", null);
        engine.startServer(0);
        int port = engine.getServerPort();
        try {
            HttpResponse<String> first = send(port, "POST", "/api/orders", "{\"item\":\"tea\"}",
                    "X-Job-ID", "order-9", "X-API-Key", "k-1");
            assertEquals(200, first.statusCode(), first.body());
            HttpResponse<String> refused = send(port, "POST", "/api/orders", "{\"item\":\"tea\"}", "X-Job-ID", "order-9");
            assertTrue(refused.statusCode() >= 400, refused.body());
            assertEquals(ExecutionStatus.COMPLETED, engine.getStateStore().getState("order-9").getStatus());
        } finally {
            engine.stopServer();
        }
    }

    @Test
    void aRepeatAfterARestartIsFoundInTheStore() throws Exception {
        InMemoryStateStore store = new InMemoryStateStore();
        LiveEngine first = engine(ORDERS, store);
        first.executeSync("orders", new HashMap<>(Map.of("job_id", "o-1", "item", "tea")));
        ExecutionState stored = store.getState("o-1");

        LiveEngine restarted = engine(ORDERS, store);
        ExecutionState replay = restarted.executeSync("orders", new HashMap<>(Map.of("job_id", "o-1", "item", "tea")));
        assertEquals(ExecutionStatus.COMPLETED, replay.getStatus());
        assertTrue(replay.isReplayed());
        assertEquals(1, runs.size());

        JobIdRefusalException reused = assertThrows(JobIdRefusalException.class,
                () -> restarted.executeSync("orders", new HashMap<>(Map.of("job_id", "o-1", "item", "coffee"))));
        assertEquals("JobIdReused", reused.getType());
        assertEquals(422, reused.getCode());
        assertThrows(JobIdRefusalException.class,
                () -> restarted.initiateAsync("orders", new HashMap<>(Map.of("job_id", "o-1", "item", "coffee"))));
        assertEquals(1, runs.size());

        ExecutionState after = store.getState("o-1");
        assertEquals(stored.getFinishedAt(), after.getFinishedAt());
        assertEquals("tea", after.getData().get("item"));

        // A job stored before D32 has no origin: in use.
        ExecutionState legacy = new ExecutionState();
        legacy.setJobId("old-1");
        legacy.setWorkflowName("orders");
        legacy.setStatus(ExecutionStatus.COMPLETED);
        legacy.setRoute("");
        legacy.setMethod("");
        store.saveState(legacy);
        JobIdRefusalException inUse = assertThrows(JobIdRefusalException.class,
                () -> restarted.executeSync("orders", new HashMap<>(Map.of("job_id", "old-1", "item", "tea"))));
        assertEquals("JobIdInUse", inUse.getType());
    }

    private static String token(Map<String, Object> claims) throws Exception {
        java.util.Base64.Encoder enc = java.util.Base64.getUrlEncoder().withoutPadding();
        String in = enc.encodeToString(JSON.writeValueAsBytes(Map.of("alg", "HS256", "typ", "JWT")))
            + "." + enc.encodeToString(JSON.writeValueAsBytes(claims));
        javax.crypto.Mac mac = javax.crypto.Mac.getInstance("HmacSHA256");
        mac.init(new javax.crypto.spec.SecretKeySpec(
            "conf-secret".getBytes(java.nio.charset.StandardCharsets.UTF_8), "HmacSHA256"));
        return in + "." + enc.encodeToString(mac.doFinal(in.getBytes(java.nio.charset.StandardCharsets.UTF_8)));
    }

    /**
     * A token's claims, copied into the data under their bare names, aren't
     * part of the request: a new token (new iat and exp) for the same caller
     * replays, and what the client sends still counts.
     */
    @Test
    void aRetryWithARefreshedTokenIsTheSameRequest() throws Exception {
        LiveEngine engine = engine(ORDERS + """
            middlewares:
              - name: BearerAuthAndClaimsMiddleware
                config:
                  jwt_secret: conf-secret
            """, null);
        engine.startServer(0);
        int port = engine.getServerPort();
        long now = System.currentTimeMillis() / 1000;
        try {
            String older = "Bearer " + token(Map.of("sub", "ana", "roles", List.of("customer"),
                "iat", now - 60, "exp", now + 3540));
            String newer = "Bearer " + token(Map.of("sub", "ana", "roles", List.of("customer"),
                "iat", now, "exp", now + 3600));
            HttpResponse<String> first = send(port, "POST", "/api/orders", "{\"item\":\"tea\"}",
                "X-Job-ID", "order-36", "Authorization", older);
            assertEquals(200, first.statusCode(), first.body());
            HttpResponse<String> retry = send(port, "POST", "/api/orders", "{\"item\":\"tea\"}",
                "X-Job-ID", "order-36", "Authorization", newer);
            assertEquals(200, retry.statusCode(), retry.body());
            assertEquals(first.body(), retry.body());
            HttpResponse<String> changed = send(port, "POST", "/api/orders", "{\"item\":\"coffee\"}",
                "X-Job-ID", "order-36", "Authorization", newer);
            assertEquals(422, changed.statusCode(), changed.body());
            assertEquals(1, runs.size());
        } finally {
            engine.stopServer();
        }
    }

    @Test
    void theFingerprintLeavesOutOnlyWhatMiddlewareSet() {
        Map<String, Object> payload = new HashMap<>(Map.of(
            "email", "ada@example.com", "sub", "ada", "roles", "admin", "tier", "gold",
            "_injected_sub", "ada", "_injected_roles", "partner",
            "_auth_claims", Map.of("sub", "ada", "tier", "gold")));
        java.util.function.Function<Map<String, Object>, Object> hash =
            p -> io.octopus.live.domain.services.PipelineManager.requestOrigin(p).get("sha256");
        // roles differs from what middleware recorded: the client sent it.
        assertEquals(hash.apply(payload), hash.apply(Map.of("email", "ada@example.com", "roles", "admin")));
        assertNotEquals(hash.apply(payload), hash.apply(Map.of("email", "ada@example.com", "roles", "partner")));
    }
}
