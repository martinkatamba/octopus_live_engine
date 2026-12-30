package io.octopus.live;

import com.fasterxml.jackson.databind.ObjectMapper;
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

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

/**
 * D47: on a declared route, ?raw=1 answers with the job's data and step traces only
 * for a caller the tooling rule lets in. Anyone else gets the route's normal answer,
 * as without ?raw. A test client is local; through a trusted proxy with
 * X-Forwarded-For it stands for a remote one.
 */
public class RawNeedsToolingTest {
    private static final ObjectMapper JSON = new ObjectMapper();
    private static final String REMOTE = "203.0.113.9";

    private final HttpClient http = HttpClient.newHttpClient();

    @TempDir
    Path tmp;

    private final class Server implements AutoCloseable {
        final LiveEngine engine;
        final String base;

        Server(String apiKey, EngineOptions options) throws Exception {
            Path dir = Files.createTempDirectory(tmp, "bp");
            Files.writeString(dir.resolve("orders.yaml"), """
                workflow_name: orders
                version: "1.0.0"
                api:
                  - route: /api/orders
                    method: POST
                    steps:
                      - id: reserve
                        activity: Reserve
                      - id: confirm
                        activity: Confirm
                        is_output: true
                """);
            engine = new LiveEngine(apiKey);
            options.getTrustedProxies().add("127.0.0.1");
            options.getTrustedProxies().add("::1");
            engine.setOptions(options);
            engine.registerActivity("Reserve", in -> new HashMap<>(Map.of("reservation_id", "res-1", "stock_left", 7)));
            engine.registerActivity("Confirm", in -> new HashMap<>(Map.of("order_id", "o-1")));
            engine.loadBlueprintsFromDirectory(dir.toString());
            engine.startServer(0);
            base = "http://127.0.0.1:" + engine.getServerPort();
        }

        @Override
        public void close() {
            engine.stopServer();
        }
    }

    private boolean isRaw(Server s, Map<String, String> headers) throws Exception {
        HttpRequest.Builder b = HttpRequest.newBuilder(URI.create(s.base + "/api/orders?raw=1"))
            .header("Content-Type", "application/json")
            .POST(HttpRequest.BodyPublishers.ofString("{}"));
        headers.forEach(b::header);
        HttpResponse<String> res = http.send(b.build(), HttpResponse.BodyHandlers.ofString());
        assertEquals(200, res.statusCode(), res.body());
        Map<?, ?> body = JSON.readValue(res.body(), Map.class);
        if (body.containsKey("traces")) {
            return true;
        }
        // The normal answer: the output step's, and nothing the route hides.
        assertEquals("o-1", body.get("order_id"), res.body());
        assertFalse(res.body().contains("stock_left"), res.body());
        assertFalse(res.body().contains("res-1"), res.body());
        return false;
    }

    @Test
    public void aCallerTheToolingRuleRefusesGetsTheNormalAnswer() throws Exception {
        try (Server s = new Server(null, new EngineOptions())) {
            assertFalse(isRaw(s, Map.of("X-Forwarded-For", REMOTE)));
        }
    }

    @Test
    public void aCallerTheToolingRuleLetsInGetsTheRawAnswer() throws Exception {
        try (Server s = new Server(null, new EngineOptions())) {
            assertTrue(isRaw(s, Map.of()), "from this machine");
        }
        try (Server s = new Server("k", new EngineOptions())) {
            assertTrue(isRaw(s, Map.of("X-Forwarded-For", REMOTE, "X-API-Key", "k")), "with the engine key");
        }
        EngineOptions open = new EngineOptions();
        open.setTooling(EngineOptions.ToolingAccess.OPEN);
        try (Server s = new Server(null, open)) {
            assertTrue(isRaw(s, Map.of("X-Forwarded-For", REMOTE)), "with open tooling");
        }
    }

    @Test
    public void withTheToolingDisabledNoOneGetsTheRawAnswer() throws Exception {
        EngineOptions off = new EngineOptions();
        off.setTooling(EngineOptions.ToolingAccess.DISABLED);
        try (Server s = new Server(null, off)) {
            assertFalse(isRaw(s, Map.of()));
        }
    }

    @Test
    public void aToolingAuthorizerDecidesTheRawAnswer() throws Exception {
        EngineOptions o = new EngineOptions();
        o.setToolingAuthorizer(exchange -> "yes".equals(exchange.getRequestHeaders().getFirst("X-Staff")));
        try (Server s = new Server(null, o)) {
            assertTrue(isRaw(s, Map.of("X-Forwarded-For", REMOTE, "X-Staff", "yes")));
            assertFalse(isRaw(s, Map.of()));
        }
    }
}
