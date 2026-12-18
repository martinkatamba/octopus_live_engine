package io.octopus.live;

import com.fasterxml.jackson.databind.ObjectMapper;
import io.octopus.live.domain.services.middleware.Caller;
import io.octopus.live.domain.services.middleware.LiveMiddleware;
import io.octopus.live.domain.services.middleware.LiveRequestContext;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Base64;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeSet;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.function.Consumer;
import javax.crypto.Mac;
import javax.crypto.spec.SecretKeySpec;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

/** D30: who called, and how. The caller in the audit and in activities, and {@code auth: any}. */
public class D30CallerTest {
    private static final String SECRET = "change-me";
    private static final ObjectMapper JSON = new ObjectMapper();
    private final HttpClient http = HttpClient.newHttpClient();
    private final List<Map<String, Object>> audits = new CopyOnWriteArrayList<>();
    private final List<Map<String, Object>> inputs = new CopyOnWriteArrayList<>();
    private LiveEngine engine;
    private int port;

    @TempDir
    Path tmp;

    @AfterEach
    void stop() {
        if (engine != null) engine.stopServer();
    }

    static String token(Map<String, Object> claims) throws Exception {
        Base64.Encoder b64 = Base64.getUrlEncoder().withoutPadding();
        String head = b64.encodeToString(JSON.writeValueAsBytes(Map.of("alg", "HS256", "typ", "JWT")));
        String body = b64.encodeToString(JSON.writeValueAsBytes(claims));
        Mac mac = Mac.getInstance("HmacSHA256");
        mac.init(new SecretKeySpec(SECRET.getBytes(StandardCharsets.UTF_8), "HmacSHA256"));
        String sig = b64.encodeToString(mac.doFinal((head + "." + body).getBytes(StandardCharsets.UTF_8)));
        return "Bearer " + head + "." + body + "." + sig;
    }

    /** decisions.md, D30 "Either credential", with an audit. */
    static String blueprint(String auth, String auditConfig) {
        return "workflow_name: checkout\nversion: \"1.0.0\"\n" + auth + "\n"
            + "middlewares:\n"
            + "  - name: ResponseAuditMiddleware\n    activity: Audit\n    async: false\n" + auditConfig + "\n"
            + "  - name: BearerAuthAndClaimsMiddleware\n"
            + "    includes: [/api/v1/checkout/*, /api/v1/account/*]\n"
            + "    excludes: [/api/v1/checkout/quote]\n"
            + "    config: {jwt_secret: " + SECRET + "}\n"
            + "  - name: ApiKeyAuthMiddleware\n"
            + "    includes: [/api/v1/checkout/*, /api/v1/partner/*]\n"
            + "    config: {api_keys: {partner-acme: k-91be42}}\n"
            + "steps:\n  - id: who\n    activity: Who\n"
            + "api:\n"
            + "  - route: /api/v1/checkout/orders\n    method: POST\n    steps:\n      - id: who\n        activity: Who\n        is_output: true\n"
            + "  - route: /api/v1/checkout/quote\n    method: POST\n    steps:\n      - id: who\n        activity: Who\n        is_output: true\n"
            + "  - route: /api/v1/catalog\n    method: GET\n    steps:\n      - id: who\n        activity: Who\n        is_output: true\n";
    }

    private void start(String yaml) throws Exception {
        start(yaml, e -> {});
    }

    private void start(String yaml, Consumer<LiveEngine> setup) throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("bp.yaml"), yaml);
        engine = new LiveEngine();
        engine.registerActivity("Audit", in -> {
            audits.add(new HashMap<>(in));
            return new HashMap<>();
        });
        engine.registerActivity("Who", in -> {
            inputs.add(new HashMap<>(in));
            Map<String, Object> out = new HashMap<>();
            for (String k : List.of("_injected_auth", "_injected_client_id", "client_id", "auth")) {
                if (in.containsKey(k)) out.put(k, in.get(k));
            }
            return out;
        });
        setup.accept(engine);
        engine.loadBlueprintsFromDirectory(dir.toString());
        engine.startServer(0);
        port = engine.getServerPort();
    }

    private HttpResponse<String> call(String method, String path, String... headers) throws Exception {
        HttpRequest.Builder b = HttpRequest.newBuilder(URI.create("http://127.0.0.1:" + port + path))
            .header("Content-Type", "application/json");
        if (method.equals("GET")) b.GET();
        else b.method(method, HttpRequest.BodyPublishers.ofString("{\"client_id\": \"from-body\"}"));
        for (int i = 0; i < headers.length; i += 2) b.header(headers[i], headers[i + 1]);
        return http.send(b.build(), HttpResponse.BodyHandlers.ofString());
    }

    @SuppressWarnings("unchecked")
    private static Map<String, Object> body(HttpResponse<String> res) throws Exception {
        return JSON.readValue(res.body(), Map.class);
    }

    private Map<String, Object> lastAudit() {
        assertFalse(audits.isEmpty(), "no audit ran");
        return audits.get(audits.size() - 1);
    }

    @Test
    public void theAuditRecordsAnApiKeyCallersNameAndTheJob() throws Exception {
        start(blueprint("", ""));
        HttpResponse<String> res = call("POST", "/api/v1/checkout/orders",
            "X-API-Key", "k-91be42", "Authorization", token(Map.of("sub", "u-1", "customer_tier", "GOLD")));
        assertEquals(200, res.statusCode(), res.body());
        Map<String, Object> audit = lastAudit();
        assertEquals(List.of("auth", "client_id", "duration_ms", "job_id", "method", "route", "status_code", "user_id"),
            new ArrayList<>(new TreeSet<>(audit.keySet())));
        // Under all, both ran; the API key middleware came last.
        assertEquals("api_key", audit.get("auth"));
        assertEquals("partner-acme", audit.get("client_id"));
        assertEquals("u-1", audit.get("user_id"));
        assertEquals(res.headers().firstValue("X-Job-ID").orElse(null), audit.get("job_id"));
    }

    @Test
    public void theAuditRecordsAJwtCallersUserIdAndClientId() throws Exception {
        start(blueprint("auth: any", ""));
        HttpResponse<String> res = call("POST", "/api/v1/checkout/orders",
            "Authorization", token(Map.of("sub", "u-1", "user_id", "u-42", "azp", "web-app")));
        assertEquals(200, res.statusCode(), res.body());
        assertEquals("jwt", lastAudit().get("auth"));
        assertEquals("u-42", lastAudit().get("user_id"));
        assertEquals("web-app", lastAudit().get("client_id"));
    }

    @Test
    public void auditFieldsDeclareThePayload() throws Exception {
        start(blueprint("auth: any",
            "    config:\n      fields: [route, client_id, \"claim:customer_tier\", \"header:X-Request-ID\", \"query:channel\"]"));
        call("POST", "/api/v1/checkout/orders?channel=web&channel=app",
            "Authorization", token(Map.of("sub", "u-1", "customer_tier", "GOLD")), "X-Request-ID", "r-9");
        Map<String, Object> want = new LinkedHashMap<>();
        want.put("route", "/api/v1/checkout/orders");
        want.put("client_id", null);
        want.put("customer_tier", "GOLD");
        want.put("X-Request-ID", "r-9");
        want.put("channel", "web");
        assertEquals(want, lastAudit());
    }

    @Test
    public void authAnyTakesEitherCredential() throws Exception {
        start(blueprint("auth: any", ""));
        String jwt = token(Map.of("sub", "u-1"));

        HttpResponse<String> none = call("POST", "/api/v1/checkout/orders");
        assertEquals(401, none.statusCode());
        assertEquals("Authentication required: send an Authorization bearer token or an X-API-Key header", body(none).get("detail"));

        HttpResponse<String> byKey = call("POST", "/api/v1/checkout/orders", "X-API-Key", "k-91be42");
        assertEquals(200, byKey.statusCode(), byKey.body());
        // Activities get the caller as _injected_* only.
        Map<String, Object> in = inputs.get(inputs.size() - 1);
        assertEquals("api_key", in.get("_injected_auth"));
        assertEquals("partner-acme", in.get("_injected_client_id"));
        assertEquals("from-body", in.get("client_id"));
        assertNull(in.get("auth"));

        assertEquals(200, call("POST", "/api/v1/checkout/orders", "Authorization", jwt).statusCode());
        assertEquals("jwt", inputs.get(inputs.size() - 1).get("_injected_auth"));

        HttpResponse<String> both = call("POST", "/api/v1/checkout/orders", "Authorization", jwt, "X-API-Key", "k-91be42");
        assertEquals(400, both.statusCode());
        assertEquals("Send one credential, not several: this request has an Authorization bearer token and an X-API-Key header",
            body(both).get("detail"));

        HttpResponse<String> quote = call("POST", "/api/v1/checkout/quote", "Authorization", jwt);
        assertEquals(401, quote.statusCode());
        assertEquals("Authentication required: send an X-API-Key header", body(quote).get("detail"));
        assertEquals(200, call("POST", "/api/v1/checkout/quote", "X-API-Key", "k-91be42").statusCode());
        assertEquals(200, call("GET", "/api/v1/catalog").statusCode());
        assertEquals(200, call("GET", "/health").statusCode());
        assertEquals(401, call("POST", "/api/v1/checkout/orders", "X-API-Key", "nope").statusCode());
    }

    @Test
    public void listedKeysAreFingerprinted() throws Exception {
        start(blueprint("", "").replace("config: {api_keys: {partner-acme: k-91be42}}", "config: {valid_keys: [k-91be42]}"));
        HttpResponse<String> res = call("POST", "/api/v1/checkout/orders",
            "X-API-Key", "k-91be42", "Authorization", token(Map.of("sub", "u-1")));
        assertEquals(200, res.statusCode(), res.body());
        String fp = Caller.apiKeyFingerprint("k-91be42");
        assertTrue(fp.matches("key:[0-9a-f]{8}"), fp);
        assertEquals(fp, lastAudit().get("client_id"));
    }

    @Test
    public void executeGivesActivitiesTheCallerToo() throws Exception {
        start(blueprint("auth: any", "").replace("    includes: [/api/v1/checkout/*, /api/v1/partner/*]\n", ""));
        HttpResponse<String> res = call("POST", "/api/v1.0.0/checkout/execute", "X-API-Key", "k-91be42");
        assertEquals(200, res.statusCode(), res.body());
        Map<String, Object> in = inputs.get(inputs.size() - 1);
        assertEquals("api_key", in.get("_injected_auth"));
        assertEquals("partner-acme", in.get("_injected_client_id"));
        assertEquals("from-body", in.get("client_id"));
        // The answer is the job's data, which never shows injected values.
        assertFalse(res.body().contains("_injected_auth"), res.body());
    }

    @Test
    public void aMiddlewareAddedAsAuthTakesPart() throws Exception {
        String yaml = "workflow_name: session\nversion: \"1.0.0\"\nauth: any\nsteps:\n  - id: who\n    activity: Who\n"
            + "api:\n  - route: /api/v1/me\n    method: GET\n    steps:\n      - id: who\n        activity: Who\n        is_output: true\n";
        start(yaml, e -> e.addAuthMiddleware(new LiveMiddleware("SessionAuth") {
            @Override
            public void process(LiveRequestContext ctx) {
                if ("session=s-1".equals(ctx.getHeaders().get("cookie"))) {
                    ctx.setAuth("session");
                    ctx.setUserId("u-7");
                }
            }
        }, "a session cookie"));
        HttpResponse<String> refused = call("GET", "/api/v1/me");
        assertEquals(401, refused.statusCode());
        assertEquals("Authentication required: send a session cookie", body(refused).get("detail"));
        HttpResponse<String> ok = call("GET", "/api/v1/me", "Cookie", "session=s-1");
        assertEquals(200, ok.statusCode(), ok.body());
        assertEquals("session", inputs.get(inputs.size() - 1).get("_injected_auth"));
    }

    @Test
    public void badD30SettingsAreRefusedAtLoad() throws Exception {
        String base = "workflow_name: bad\nversion: \"1.0.0\"\n%s\nmiddlewares:\n%s\nsteps:\n  - id: a\n    activity: Who\n";
        String[][] cases = {
            {"auth: either", "  - name: ApiKeyAuthMiddleware", "auth must be all or any"},
            {"", "  - name: ApiKeyAuthMiddleware\n    config: {api_keys: {\"\": k1}}", "name can't be empty"},
            {"", "  - name: ApiKeyAuthMiddleware\n    config: {api_keys: {a: \"\"}}", "is empty"},
            {"", "  - name: ApiKeyAuthMiddleware\n    config: {api_keys: {a: 12}}", "must be a string"},
            {"", "  - name: ApiKeyAuthMiddleware\n    config: {api_keys: {a: k1, b: k1}}", "same key"},
            {"", "  - name: ResponseAuditMiddleware\n    activity: Audit\n    config: {fields: [customer_tier]}", "unknown audit field"},
            {"", "  - name: ResponseAuditMiddleware\n    activity: Audit\n    config: {fields: [\"cookie:x\"]}", "unknown audit field prefix"},
            {"", "  - name: ResponseAuditMiddleware\n    activity: Audit\n    config: {fields: [route, \"query:route\"]}", "two audit fields"},
            {"", "  - name: ResponseAuditMiddleware\n    activity: Audit\n    config: {fields: [\"header:authorization\"]}", "credential"},
            {"", "  - name: ApiKeyAuthMiddleware\n    config: {header_name: X-Partner-Key, api_keys: [k1]}\n"
                + "  - name: ResponseAuditMiddleware\n    activity: Audit\n    config: {fields: [\"header:x-partner-key\"]}", "credential"},
        };
        int n = 0;
        for (String[] c : cases) {
            Path dir = Files.createDirectory(tmp.resolve("bad" + n++));
            Files.writeString(dir.resolve("bad.yaml"), String.format(base, c[0], c[1]));
            Exception e = assertThrows(Exception.class, () -> new LiveEngine().loadBlueprintsFromDirectory(dir.toString()));
            String msg = String.valueOf(e.getMessage()) + (e.getCause() != null ? " " + e.getCause().getMessage() : "");
            assertTrue(msg.contains(c[2]), c[2] + " not in: " + msg);
        }
        Path good = Files.createDirectory(tmp.resolve("good"));
        Files.writeString(good.resolve("good.yaml"), String.format(base, "auth: any",
            "  - name: ApiKeyAuthMiddleware\n    config: {api_keys: {partner-acme: k1}, allow_anonymous: true}\n"
                + "  - name: ResponseAuditMiddleware\n    activity: Audit\n"
                + "    config: {fields: [job_id, client_ip, \"claim:tier\", \"header:X-Request-ID\", \"query:channel\"]}"));
        new LiveEngine().loadBlueprintsFromDirectory(good.toString());
    }
}
