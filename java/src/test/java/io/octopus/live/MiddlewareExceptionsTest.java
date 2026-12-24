package io.octopus.live;

import com.fasterxml.jackson.databind.ObjectMapper;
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
import java.util.concurrent.CopyOnWriteArrayList;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;

/**
 * A middleware's {@code exceptions} entry answers a request the middleware
 * refuses with its code, message and headers, as in the core, Go and
 * Python: a code or message the entry doesn't give keeps the error's own.
 */
public class MiddlewareExceptionsTest {
    private static final ObjectMapper JSON = new ObjectMapper();
    private final HttpClient http = HttpClient.newHttpClient();
    private final List<Map<String, Object>> refusals = new CopyOnWriteArrayList<>();
    private LiveEngine engine;
    private int port;

    @TempDir
    Path tmp;

    @AfterEach
    void stop() {
        if (engine != null) engine.stopServer();
    }

    private static final String BLUEPRINT = "workflow_name: shop\nversion: \"1.0.0\"\n"
        + "middlewares:\n"
        + "  - name: ApiKeyAuthMiddleware\n"
        + "    includes: [/api/v1/shop/*]\n"
        + "    activity: VerifyApiKey\n"
        + "    exceptions:\n"
        + "      - exception: InvalidApiKeyException\n"
        + "        code: 418\n"
        + "        message: show your key\n"
        + "        headers: {X-Refused-By: api-key}\n"
        + "        activity: LogRefusal\n"
        + "      - exception: KeyLookupDown\n"
        + "        message: the key store is down\n"
        + "    config:\n"
        + "      api_keys: {web: k-web}\n"
        + "  - name: RoleAuthorizationMiddleware\n"
        + "    includes: [/api/v1/shop/admin]\n"
        + "    exceptions:\n"
        + "      - exception: UserNotAuthorized\n"
        + "        activity: LogRefusal\n"
        + "    config:\n"
        + "      required_roles: [admin]\n"
        + "api:\n"
        + route("/api/v1/shop/orders") + route("/api/v1/shop/admin");

    static String route(String path) {
        return "  - route: " + path + "\n    method: POST\n    steps:\n      - id: ok\n        activity: Ok\n        is_output: true\n";
    }

    static class KeyLookupDown extends RuntimeException {
        KeyLookupDown() { super("connection refused"); }
    }

    private void start() throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("bp.yaml"), BLUEPRINT);
        engine = new LiveEngine();
        engine.registerActivity("Ok", in -> Map.of("ok", true));
        engine.registerActivity("LogRefusal", in -> {
            refusals.add(new HashMap<>(in));
            return new HashMap<>();
        });
        engine.registerActivity("VerifyApiKey", in -> {
            if (ApiKeyLookupDownKey.equals(in.get("key_sha256"))) throw new KeyLookupDown();
            Map<String, Object> out = new HashMap<>();
            out.put("client_id", null);
            return out;
        });
        engine.loadBlueprintsFromDirectory(dir.toString());
        engine.startServer(0);
        port = engine.getServerPort();
    }

    private static final String ApiKeyLookupDownKey =
        io.octopus.live.domain.services.middleware.ApiKeyAuthMiddleware.apiKeySha256("k-down");

    private HttpResponse<String> post(String path, String... headers) throws Exception {
        HttpRequest.Builder b = HttpRequest.newBuilder(URI.create("http://127.0.0.1:" + port + path))
            .header("Content-Type", "application/json")
            .POST(HttpRequest.BodyPublishers.ofString("{}"));
        for (int i = 0; i < headers.length; i += 2) b.header(headers[i], headers[i + 1]);
        return http.send(b.build(), HttpResponse.BodyHandlers.ofString());
    }

    @SuppressWarnings("unchecked")
    private static Map<String, Object> body(HttpResponse<String> res) throws Exception {
        return JSON.readValue(res.body(), Map.class);
    }

    @Test
    public void anEntryGivesTheCodeMessageAndHeaders() throws Exception {
        start();
        HttpResponse<String> res = post("/api/v1/shop/orders", "X-API-Key", "k-nope");
        assertEquals(418, res.statusCode(), res.body());
        assertEquals("InvalidApiKeyException", body(res).get("error"));
        assertEquals("show your key", body(res).get("detail"));
        assertEquals(418, body(res).get("status_code"));
        assertEquals("api-key", res.headers().firstValue("X-Refused-By").orElse(null));
        // The entry's activity sees the answer the client gets.
        assertEquals(1, refusals.size());
        assertEquals(418, refusals.get(0).get("status_code"));
        assertEquals("show your key", refusals.get(0).get("message"));
    }

    @Test
    public void theEntrysActivityNeverGetsTheCredentials() throws Exception {
        // D33: the core's input, never the request's headers, query string
        // or body, which carry credentials.
        start();
        HttpRequest req = HttpRequest.newBuilder(URI.create("http://127.0.0.1:" + port + "/api/v1/shop/orders?token=q-secret"))
            .header("Content-Type", "application/json")
            .header("X-API-Key", "k-nope")
            .header("Authorization", "Bearer a-secret")
            .header("Cookie", "session=c-secret")
            .POST(HttpRequest.BodyPublishers.ofString("{\"password\": \"b-secret\"}"))
            .build();
        HttpResponse<String> res = http.send(req, HttpResponse.BodyHandlers.ofString());
        assertEquals(418, res.statusCode(), res.body());
        assertEquals(1, refusals.size());
        Map<String, Object> in = refusals.get(0);
        for (String key : List.of("headers", "query_params", "data")) {
            assertFalse(in.containsKey(key), "the refusal's activity got " + key);
        }
        String text = JSON.writeValueAsString(in);
        for (String secret : List.of("k-nope", "a-secret", "c-secret", "q-secret", "b-secret")) {
            assertFalse(text.contains(secret), "the refusal's activity got " + secret + ": " + text);
        }
        assertEquals("/api/v1/shop/orders", in.get("path"));
        assertEquals("POST", in.get("method"));
        assertEquals("InvalidApiKeyException", in.get("exception"));
    }

    @Test
    public void anEntryWithoutACodeOrMessageKeepsTheErrorsOwn() throws Exception {
        start();
        HttpResponse<String> res = post("/api/v1/shop/admin", "X-API-Key", "k-web");
        assertEquals(403, res.statusCode(), res.body());
        assertEquals("UserNotAuthorized", body(res).get("error"));
        assertEquals(1, refusals.size(), "the entry's activity still runs");
        assertEquals(403, refusals.get(0).get("status_code"));
    }

    @Test
    public void aMappedLookupErrorWithoutACodeAnswers503() throws Exception {
        start();
        HttpResponse<String> res = post("/api/v1/shop/orders", "X-API-Key", "k-down");
        assertEquals(503, res.statusCode(), res.body());
        assertEquals("KeyLookupDown", body(res).get("error"));
        assertEquals("the key store is down", body(res).get("detail"));
    }
}
