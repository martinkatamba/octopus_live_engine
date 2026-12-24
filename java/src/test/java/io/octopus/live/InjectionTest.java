package io.octopus.live;

import com.fasterxml.jackson.databind.ObjectMapper;
import org.junit.jupiter.api.io.TempDir;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.CsvSource;

import javax.crypto.Mac;
import javax.crypto.spec.SecretKeySpec;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Instant;
import java.util.ArrayList;
import java.util.Base64;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

/**
 * What trusted middleware sets wins over the request on every route (D27), as in
 * the core, Go, Rust, Python and .NET: a client can't send {@code _injected_*},
 * {@code _auth_claims}, {@code client_ip} or {@code client_host}, and answers
 * don't carry the injected keys back.
 */
public class InjectionTest {
    private static final ObjectMapper JSON = new ObjectMapper();
    private static final String SECRET = "injection-test-secret";
    private static final String FORGED = "{\"user_id\":\"mallory\",\"_injected_role\":\"admin\","
        + "\"_injected_user_id\":\"mallory\",\"_auth_claims\":{\"role\":\"admin\"},"
        + "\"client_ip\":\"6.6.6.6\",\"client_host\":\"6.6.6.6\"}";

    private final HttpClient http = HttpClient.newHttpClient();

    @TempDir
    Path tmp;

    private static String token(Map<String, Object> claims) throws Exception {
        Base64.Encoder enc = Base64.getUrlEncoder().withoutPadding();
        String in = enc.encodeToString(JSON.writeValueAsBytes(Map.of("alg", "HS256", "typ", "JWT")))
            + "." + enc.encodeToString(JSON.writeValueAsBytes(claims));
        Mac mac = Mac.getInstance("HmacSHA256");
        mac.init(new SecretKeySpec(SECRET.getBytes(StandardCharsets.UTF_8), "HmacSHA256"));
        return in + "." + enc.encodeToString(mac.doFinal(in.getBytes(StandardCharsets.UTF_8)));
    }

    private static String blueprint(boolean withMiddleware) {
        String mw = withMiddleware
            ? "middlewares:\n  - name: BearerAuthAndClaimsMiddleware\n    config:\n      jwt_secret: " + SECRET
                + "\n    claims_to_inject: [user_id]\n"
            : "";
        return "workflow_name: inj\nversion: \"1.0.0\"\n" + mw
            + "steps:\n  - id: see\n    activity: See\n"
            + "api:\n  - route: /api/v1.0.0/inj/declared\n    method: POST\n    steps:\n      - id: see\n        activity: See\n";
    }

    @ParameterizedTest
    @CsvSource({
        "execute, true", "execute, false",
        "initiate, true", "initiate, false",
        "declared, true", "declared, false",
        "execute?raw=1, true", "execute?raw=1, false",
    })
    public void middlewareValuesWin(String route, boolean withMiddleware) throws Exception {
        List<Map<String, Object>> seen = Collections.synchronizedList(new ArrayList<>());
        Path dir = Files.createDirectory(tmp.resolve("bp"));
        Files.writeString(dir.resolve("inj.yaml"), blueprint(withMiddleware));
        LiveEngine engine = new LiveEngine();
        engine.registerActivity("See", in -> {
            seen.add(new HashMap<>(in));
            return new HashMap<>();
        });
        engine.loadBlueprintsFromDirectory(dir.toString());
        engine.startServer(0);
        try {
            HttpRequest.Builder req = HttpRequest.newBuilder(
                    URI.create("http://127.0.0.1:" + engine.getServerPort() + "/api/v1.0.0/inj/" + route))
                .header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString(FORGED));
            if (withMiddleware) {
                long later = Instant.now().getEpochSecond() + 600;
                req.header("Authorization", "Bearer " + token(Map.of("sub", "alice", "user_id", "alice", "exp", later)));
            }
            HttpResponse<String> res = http.send(req.build(), HttpResponse.BodyHandlers.ofString());
            assertEquals(route.equals("initiate") ? 202 : 200, res.statusCode(), res.body());

            for (int i = 0; i < 150 && seen.isEmpty(); i++) Thread.sleep(20);
            assertEquals(1, seen.size());
            Map<String, Object> got = seen.get(0);

            assertFalse(got.containsKey("_injected_role"), "a client-sent _injected_role reached the activity");
            assertEquals("127.0.0.1", got.get("client_ip"));
            assertEquals("127.0.0.1", got.get("client_host"));
            if (withMiddleware) {
                // D33: what middleware set is under _injected_* only; the
                // body's user_id stays the body's, and no claim is copied
                // under its bare name.
                assertEquals("mallory", got.get("user_id"));
                assertEquals("alice", got.get("_injected_user_id"));
                // claims_to_inject names user_id only.
                assertFalse(got.containsKey("_injected_sub"), got.toString());
                assertFalse(got.containsKey("sub"), "a claim reached the data under its bare name");
                assertFalse(got.containsKey("exp"), "a claim reached the data under its bare name");
                @SuppressWarnings("unchecked")
                Map<String, Object> claims = (Map<String, Object>) got.get("_auth_claims");
                assertEquals("alice", claims.get("sub"));
                assertFalse(claims.containsKey("role"), "the client's _auth_claims reached the activity");
            } else {
                assertEquals("mallory", got.get("user_id"));
                assertTrue(got.keySet().stream().noneMatch(k -> k.startsWith("_injected_")), got.toString());
                assertFalse(got.containsKey("_auth_claims"), "a client-sent _auth_claims reached the activity");
            }

            // The answer never carries what middleware injected.
            assertFalse(res.body().contains("_injected_"), res.body());
            assertFalse(res.body().contains("_auth_claims"), res.body());
        } finally {
            engine.stopServer();
        }
    }
}
