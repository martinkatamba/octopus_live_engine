package io.octopus.live;

import com.fasterxml.jackson.databind.ObjectMapper;
import io.octopus.live.domain.services.middleware.ApiKeyAuthMiddleware;
import io.octopus.live.domain.services.middleware.Caller;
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
import java.util.function.Function;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

/**
 * D31: roles for API keys, keys a lookup activity finds, and no roles a
 * client sets itself, through the routes; the load checks.
 */
public class D31RolesTest {
    private static final ObjectMapper JSON = new ObjectMapper();
    private final HttpClient http = HttpClient.newHttpClient();
    private final List<Map<String, Object>> audits = new CopyOnWriteArrayList<>();
    private final List<Map<String, Object>> lookups = new CopyOnWriteArrayList<>();
    private LiveEngine engine;
    private int port;

    @TempDir
    Path tmp;

    @AfterEach
    void stop() {
        if (engine != null) engine.stopServer();
    }

    static final String STATIC_KEYS = "      api_keys:\n"
        + "        back-office: {key: k-2c71d0, roles: [admin]}\n"
        + "        web: k-7f3a9c\n";

    static final String LOOKUP = "    activity: VerifyApiKey\n";

    /** Partners call with API keys; the /admin routes need the admin role. */
    static String blueprint(String keys, String activity, String roleExtra) {
        return "workflow_name: partners\nversion: \"1.0.0\"\n"
            + "middlewares:\n"
            + "  - name: ResponseAuditMiddleware\n    activity: Audit\n    async: false\n"
            + "    config: {fields: [route, client_id, roles]}\n"
            + "  - name: BearerAuthAndClaimsMiddleware\n    includes: [/api/v1/open/token]\n"
            + "    config: {jwt_secret: change-me}\n"
            + "  - name: ApiKeyAuthMiddleware\n    includes: [/api/v1/partner/*]\n" + activity
            + "    config:\n      header_name: X-API-Key\n" + keys
            + "  - name: RoleAuthorizationMiddleware\n"
            + "    includes: [/api/v1/partner/admin, /api/v1/open/admin, /api/v1/open/token]\n"
            + "    config:\n      required_roles: [admin]\n" + roleExtra
            + "api:\n"
            + route("/api/v1/partner/orders") + route("/api/v1/partner/admin")
            + route("/api/v1/open/admin") + route("/api/v1/open/token");
    }

    static String route(String path) {
        return "  - route: " + path + "\n    method: POST\n    steps:\n      - id: who\n        activity: Who\n        is_output: true\n";
    }

    private void start(String yaml, Function<Map<String, Object>, Map<String, Object>> verify) throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("bp.yaml"), yaml);
        engine = new LiveEngine();
        engine.registerActivity("Audit", in -> {
            audits.add(new HashMap<>(in));
            return new HashMap<>();
        });
        engine.registerActivity("Who", in -> {
            Map<String, Object> out = new HashMap<>();
            for (String k : List.of("_injected_auth", "_injected_client_id", "_injected_roles")) {
                if (in.containsKey(k)) out.put(k, in.get(k));
            }
            return out;
        });
        if (verify != null) {
            engine.registerActivity("VerifyApiKey", in -> {
                lookups.add(new HashMap<>(in));
                return verify.apply(in);
            });
        }
        engine.loadBlueprintsFromDirectory(dir.toString());
        engine.startServer(0);
        port = engine.getServerPort();
    }

    private HttpResponse<String> post(String path, String... headers) throws Exception {
        HttpRequest.Builder b = HttpRequest.newBuilder(URI.create("http://127.0.0.1:" + port + path))
            .header("Content-Type", "application/json")
            .POST(HttpRequest.BodyPublishers.ofString("{\"roles\": \"from-body\"}"));
        for (int i = 0; i < headers.length; i += 2) b.header(headers[i], headers[i + 1]);
        return http.send(b.build(), HttpResponse.BodyHandlers.ofString());
    }

    @SuppressWarnings("unchecked")
    private static Map<String, Object> body(HttpResponse<String> res) throws Exception {
        return JSON.readValue(res.body(), Map.class);
    }

    @Test
    public void aNamedKeysRolesPassTheRoleCheck() throws Exception {
        start(blueprint(STATIC_KEYS, "", ""), null);
        HttpResponse<String> res = post("/api/v1/partner/admin", "X-API-Key", "k-2c71d0");
        assertEquals(200, res.statusCode(), res.body());
        assertEquals("back-office", body(res).get("_injected_client_id"));
        assertEquals(List.of("admin"), body(res).get("_injected_roles"));
        assertEquals(List.of("admin"), audits.get(audits.size() - 1).get("roles"));
        // A key without roles is refused, whatever header it sends.
        assertEquals(403, post("/api/v1/partner/admin", "X-API-Key", "k-7f3a9c", "X-User-Roles", "admin").statusCode());
        res = post("/api/v1/partner/orders", "X-API-Key", "k-7f3a9c");
        assertEquals(200, res.statusCode(), res.body());
        assertEquals(List.of(), body(res).get("_injected_roles"));
    }

    @Test
    public void theRolesHeaderCountsOnlyWhenNamedAndNobodyAuthenticated() throws Exception {
        start(blueprint(STATIC_KEYS, "", ""), null);
        assertEquals(403, post("/api/v1/open/admin", "X-User-Roles", "admin").statusCode());
        engine.stopServer();
        start(blueprint(STATIC_KEYS, "", "      roles_header: X-User-Roles\n"), null);
        assertEquals(200, post("/api/v1/open/admin", "X-User-Roles", "admin").statusCode());
        // Never for a caller someone authenticated.
        assertEquals(403, post("/api/v1/partner/admin", "X-API-Key", "k-7f3a9c", "X-User-Roles", "admin").statusCode());
    }

    @Test
    public void aTokensRolesReachActivities() throws Exception {
        start(blueprint(STATIC_KEYS, "", ""), null);
        HttpResponse<String> res = post("/api/v1/open/token",
            "Authorization", D30CallerTest.token(Map.of("sub", "u-1", "roles", List.of("admin"))));
        assertEquals(200, res.statusCode(), res.body());
        assertEquals(List.of("admin"), body(res).get("_injected_roles"));
        assertEquals(403, post("/api/v1/open/token",
            "Authorization", D30CallerTest.token(Map.of("sub", "u-1")), "X-User-Roles", "admin").statusCode());
    }

    static Map<String, Object> partnerAcme(Map<String, Object> in) {
        Map<String, Object> out = new HashMap<>();
        if (ApiKeyAuthMiddleware.apiKeySha256("k-91be42").equals(in.get("key_sha256"))) {
            out.put("client_id", "partner-acme");
            out.put("roles", List.of("admin"));
        } else {
            out.put("client_id", null);
        }
        return out;
    }

    @Test
    public void aLookupActivityFindsKeysNoStaticKeyMatches() throws Exception {
        start(blueprint(STATIC_KEYS, LOOKUP, ""), D31RolesTest::partnerAcme);
        HttpResponse<String> res = post("/api/v1/partner/admin", "X-API-Key", "k-91be42");
        assertEquals(200, res.statusCode(), res.body());
        assertEquals("partner-acme", body(res).get("_injected_client_id"));
        assertEquals("api_key", body(res).get("_injected_auth"));
        assertEquals(List.of("admin"), body(res).get("_injected_roles"));
        Map<String, Object> got = lookups.get(0);
        assertEquals(4, got.size(), got.toString());
        assertEquals("X-API-Key", got.get("header"));
        assertEquals("/api/v1/partner/admin", got.get("route"));
        assertEquals("POST", got.get("method"));
        assertFalse(got.toString().contains("k-91be42"));
        // Static keys first, without asking; an unknown key is a wrong key,
        // and without a cache each asks again.
        assertEquals(200, post("/api/v1/partner/orders", "X-API-Key", "k-7f3a9c").statusCode());
        assertEquals(1, lookups.size());
        res = post("/api/v1/partner/orders", "X-API-Key", "k-nope");
        assertEquals(401, res.statusCode(), res.body());
        assertEquals("InvalidApiKeyException", body(res).get("error"));
        post("/api/v1/partner/orders", "X-API-Key", "k-91be42");
        assertEquals(3, lookups.size());
    }

    @Test
    public void foundCallersAreCachedAndUnknownKeysNeverAre() throws Exception {
        start(blueprint("      cache_seconds: 60\n", LOOKUP, ""), D31RolesTest::partnerAcme);
        for (int i = 0; i < 3; i++) assertEquals(200, post("/api/v1/partner/orders", "X-API-Key", "k-91be42").statusCode());
        assertEquals(1, lookups.size());
        for (int i = 0; i < 2; i++) assertEquals(401, post("/api/v1/partner/orders", "X-API-Key", "k-nope").statusCode());
        assertEquals(3, lookups.size());
    }

    @Test
    public void aFailingOrMissingLookupActivityAnswers503() throws Exception {
        List<Function<Map<String, Object>, Map<String, Object>>> cases = new java.util.ArrayList<>();
        cases.add(in -> { throw new IllegalStateException("database down"); });
        cases.add(in -> Map.of("roles", List.of("admin")));
        cases.add(null);
        for (Function<Map<String, Object>, Map<String, Object>> verify : cases) {
            start(blueprint("", LOOKUP, ""), verify);
            HttpResponse<String> res = post("/api/v1/partner/orders", "X-API-Key", "k-1");
            assertEquals(503, res.statusCode(), res.body());
            assertEquals("ApiKeyLookupFailed", body(res).get("error"));
            assertFalse(res.body().contains("database"), res.body());
            engine.stopServer();
            engine = null;
        }
    }

    static class KeyExpired extends RuntimeException {
        KeyExpired(String m) { super(m); }
    }

    @Test
    public void theLookupActivitysOwnErrorCanBeMapped() throws Exception {
        String mapped = LOOKUP + "    exceptions:\n      - exception: KeyExpired\n        code: 401\n"
            + "        message: This key has expired; ask for a new one\n";
        start(blueprint("", mapped, ""), in -> { throw new KeyExpired("key expired"); });
        HttpResponse<String> res = post("/api/v1/partner/orders", "X-API-Key", "k-1");
        assertEquals(401, res.statusCode(), res.body());
        assertEquals("KeyExpired", body(res).get("error"));
        assertEquals("This key has expired; ask for a new one", body(res).get("detail"));
    }

    @Test
    public void badD31SettingsAreRefusedAtLoad() {
        String[][] cases = {
            {"      api_keys:\n        a: {key: s3cr3t, roles: admin}\n", "must be a list of names"},
            {"      api_keys:\n        a: {key: s3cr3t, roles: [\"\"]}\n", "has an empty role"},
            {"      api_keys:\n        a: {key: s3cr3t, roles: [\"a:b\"]}\n", "has a role holding"},
            {"      api_keys:\n        a: {key: s3cr3t, role: admin}\n", "give only key and roles"},
            {"      cache_seconds: -1\n", "cache_seconds"},
            {"      cache_seconds: 1.5\n", "cache_seconds"},
        };
        for (String[] c : cases) {
            Exception e = assertThrows(Exception.class, () -> start(blueprint(c[0], LOOKUP, ""), D31RolesTest::partnerAcme), c[0]);
            String text = String.valueOf(e.getMessage()) + (e.getCause() != null ? " " + e.getCause().getMessage() : "");
            assertTrue(text.contains(c[1]), c[0] + " -> " + text);
            assertFalse(text.contains("s3cr3t"), text);
            if (engine != null) {
                engine.stopServer();
                engine = null;
            }
        }
    }

    @Test
    public void keysWithRolesInTheEnvironmentAreRead() {
        Caller.ApiKeys keys = Caller.parseApiKeys(Map.of(), " a = k1:x| y , b=s3cr3t== ");
        assertEquals(Map.of("a", "k1", "b", "s3cr3t=="), keys.named());
        assertEquals(Map.of("a", List.of("x", "y")), keys.roles());
        assertNull(keys.roles().get("b"));
        assertEquals(Map.of("a", "k1"), Caller.parseApiKeysEnv("a=k1:x"));
    }
}
