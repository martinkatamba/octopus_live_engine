package io.octopus.live;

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
import java.util.List;
import java.util.Map;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

// The tooling routes (visualizer, history, diagrams, docs) are local-only by default,
// as in the Go, Rust and .NET engines. A test client is local; through a trusted proxy
// with X-Forwarded-For it stands for a remote one.
public class ToolingAccessTest {
    private static final String REMOTE = "203.0.113.9";
    private static final List<String> TOOLING_ROUTES = List.of(
        "/visualizer", "/api/visualizer/domains", "/api/visualizer/jobs", "/api/jobs", "/docs", "/openapi.json",
        "/api/v1.0.0/shop/jobs", "/api/v1.0.0/shop/diagram/x6");

    private final HttpClient http = HttpClient.newHttpClient();

    @TempDir
    Path tmp;

    private final class Server implements AutoCloseable {
        final LiveEngine engine;
        final String base;

        Server(String apiKey, EngineOptions options) throws Exception {
            Path dir = Files.createTempDirectory(tmp, "bp");
            Files.writeString(dir.resolve("shop.yaml"), """
                workflow_name: shop
                version: "1.0.0"
                steps:
                  - id: ping
                    activity: Ping
                api:
                  - route: /api/v1/orders
                    method: POST
                    steps:
                      - id: order
                        activity: Ping
                        is_output: true
                """);
            engine = new LiveEngine(apiKey);
            if (options != null) {
                engine.setOptions(options);
            }
            engine.registerActivity("Ping", in -> new HashMap<>(Map.of("pong", true)));
            engine.loadBlueprintsFromDirectory(dir.toString());
            int port;
            try (ServerSocket s = new ServerSocket(0)) {
                port = s.getLocalPort();
            }
            engine.startServer(port);
            base = "http://localhost:" + port;
        }

        @Override
        public void close() {
            engine.stopServer();
        }
    }

    private static EngineOptions behindProxy() {
        EngineOptions o = new EngineOptions();
        o.getTrustedProxies().add("127.0.0.1");
        o.getTrustedProxies().add("::1");
        return o;
    }

    private HttpResponse<String> send(String method, String url, Map<String, String> headers) throws Exception {
        HttpRequest.Builder b = HttpRequest.newBuilder(URI.create(url));
        headers.forEach(b::header);
        if ("POST".equals(method)) {
            b.header("Content-Type", "application/json").POST(HttpRequest.BodyPublishers.ofString("{}"));
        }
        return http.send(b.build(), HttpResponse.BodyHandlers.ofString());
    }

    private int get(String url, Map<String, String> headers) throws Exception {
        return send("GET", url, headers).statusCode();
    }

    private int get(String url) throws Exception {
        return get(url, Map.of());
    }

    private int post(String url, Map<String, String> headers) throws Exception {
        return send("POST", url, headers).statusCode();
    }

    @Test
    public void toolingIsLocalOnlyByDefault() throws Exception {
        try (Server s = new Server(null, behindProxy())) {
            for (String route : TOOLING_ROUTES) {
                assertEquals(200, get(s.base + route), route);
                assertEquals(403, get(s.base + route, Map.of("X-Forwarded-For", REMOTE)), route);
            }
            assertEquals(404, get(s.base + "/api/v1.0.0/shop/status/nope"));
            assertEquals(403, get(s.base + "/api/v1.0.0/shop/status/nope", Map.of("X-Forwarded-For", REMOTE)));
            assertEquals(403, get(s.base + "/api/v1.0.0/shop/timeline/nope", Map.of("X-Forwarded-For", REMOTE)));
            assertEquals(403, get(s.base + "/api/visualizer/resolve-job?job_id=x", Map.of("X-Forwarded-For", REMOTE)));
            // The health check and the workflow itself are not tooling.
            assertEquals(200, get(s.base + "/health", Map.of("X-Forwarded-For", REMOTE)));
            assertEquals(200, post(s.base + "/api/v1.0.0/shop/execute", Map.of("X-Forwarded-For", REMOTE)));
            // The forwarded client is the one the job records.
            String jobs = send("GET", s.base + "/api/jobs", Map.of()).body();
            assertTrue(jobs.contains(REMOTE), jobs);
        }
    }

    @Test
    public void forwardedHeadersCountOnlyFromTrustedProxies() throws Exception {
        // No trusted proxy: the header is ignored, so a local client stays local and a
        // remote one cannot claim to be local.
        try (Server s = new Server(null, null)) {
            assertEquals(200, get(s.base + "/visualizer", Map.of("X-Forwarded-For", REMOTE)));
        }
        // A range works too; the nearest untrusted hop is the client.
        EngineOptions o = new EngineOptions();
        o.setTrustedProxies(List.of("127.0.0.0/8", "::1/128"));
        try (Server s = new Server(null, o)) {
            assertEquals(403, get(s.base + "/visualizer", Map.of("X-Forwarded-For", REMOTE)));
            assertEquals(403, get(s.base + "/visualizer", Map.of("X-Forwarded-For", "127.0.0.1, " + REMOTE)));
            assertEquals(403, get(s.base + "/visualizer", Map.of("X-Forwarded-For", REMOTE + ", 127.0.0.1")),
                "a trusted hop is skipped, and the client before it is remote");
            assertEquals(200, get(s.base + "/visualizer", Map.of("X-Forwarded-For", "127.0.0.1")));
        }
    }

    @Test
    public void anApiKeyGuardsToolingAndTheWorkflows() throws Exception {
        try (Server s = new Server("real-key", behindProxy())) {
            assertEquals(401, get(s.base + "/visualizer"));
            assertEquals(401, get(s.base + "/visualizer", Map.of("X-Forwarded-For", REMOTE, "X-API-Key", "wrong")));
            assertEquals(200, get(s.base + "/visualizer", Map.of("X-Forwarded-For", REMOTE, "X-API-Key", "real-key")));
            assertEquals(401, get(s.base + "/api/jobs?api_key=real-key"), "the key is read from the header only");

            assertEquals(401, post(s.base + "/api/v1.0.0/shop/execute", Map.of()));
            assertEquals(200, post(s.base + "/api/v1.0.0/shop/execute", Map.of("X-API-Key", "real-key")));
            assertEquals(401, post(s.base + "/api/v1.0.0/shop/initiate", Map.of()));
            assertEquals(200, post(s.base + "/api/v1.0.0/shop/initiate", Map.of("X-API-Key", "real-key")));
            assertEquals(401, post(s.base + "/api/v1/orders", Map.of("X-API-Key", "wrong")));
            assertEquals(200, post(s.base + "/api/v1/orders", Map.of("X-API-Key", "real-key")));
            assertEquals(200, get(s.base + "/health"));
        }
    }

    @Test
    public void toolingCanBeOpenedDisabledOrLeftToAnAuthorizer() throws Exception {
        EngineOptions open = behindProxy();
        open.setTooling(EngineOptions.ToolingAccess.OPEN);
        try (Server s = new Server(null, open)) {
            assertEquals(200, get(s.base + "/visualizer", Map.of("X-Forwarded-For", REMOTE)));
        }

        EngineOptions off = new EngineOptions();
        off.setTooling(EngineOptions.ToolingAccess.DISABLED);
        try (Server s = new Server(null, off)) {
            assertEquals(404, get(s.base + "/visualizer"));
            assertEquals(404, get(s.base + "/api/v1.0.0/shop/jobs"));
            assertEquals(200, post(s.base + "/api/v1.0.0/shop/execute", Map.of()));
        }

        EngineOptions keyed = new EngineOptions();
        keyed.setTooling(EngineOptions.ToolingAccess.API_KEY);
        try (Server s = new Server(null, keyed)) {
            // Required, but none configured: refused even locally.
            assertEquals(403, get(s.base + "/visualizer"));
        }

        EngineOptions staff = new EngineOptions();
        staff.setToolingAuthorizer(ex -> "yes".equals(ex.getRequestHeaders().getFirst("X-Staff")));
        try (Server s = new Server(null, staff)) {
            assertEquals(200, get(s.base + "/visualizer", Map.of("X-Staff", "yes")));
            assertEquals(403, get(s.base + "/visualizer"));
        }
    }

    @Test
    public void theVisualizerOnlyNamesRegisteredWorkflows() throws Exception {
        try (Server s = new Server(null, null)) {
            String html = send("GET", s.base + "/visualizer?domain=%3C%2Fscript%3E%3Cscript%3Ealert(1)", Map.of()).body();
            assertFalse(html.contains("alert(1)"));
            assertTrue(html.contains("\"shop\""));
        }
    }
}
