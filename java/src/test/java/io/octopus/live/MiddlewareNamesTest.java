package io.octopus.live;

import io.octopus.live.domain.services.middleware.MiddlewarePipeline;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.io.ByteArrayOutputStream;
import java.io.PrintStream;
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

import static org.junit.jupiter.api.Assertions.*;

/**
 * A blueprint's middlewares are found by the names the core accepts, and
 * their settings are read beside the name or under {@code config:}.
 *
 * <p>Up to 4.0.0 Java matched parts of names: {@code rate_limit},
 * {@code api_key} or {@code RequestId} found nothing (a declared check
 * silently didn't run), and any name containing "cache", "audit", "jwt" or
 * "apikey" became that built-in. Typed settings such as {@code limit} were
 * read only beside the name, and an audit without {@code type: post-request}
 * never ran.
 */
class MiddlewareNamesTest {
    private final HttpClient http = HttpClient.newHttpClient();

    @TempDir
    Path tmp;

    // The core's names and aliases for each built-in ("Built-in middlewares"
    // in docs/blueprint-reference.md).
    private static final Map<String, List<String>> CORE_NAMES = Map.of(
        "BearerAuthAndClaimsMiddleware", List.of("BearerAuthAndClaimsMiddleware", "BearerAuth", "BearerAuthAndClaims", "JwtAuthMiddleware", "JwtAuth"),
        "ApiKeyAuthMiddleware", List.of("ApiKeyAuthMiddleware", "ApiKeyAuth", "ApiKey"),
        "RoleAuthorizationMiddleware", List.of("RoleAuthorizationMiddleware", "RoleAuthorization", "RbacMiddleware", "Rbac"),
        "RateLimitMiddleware", List.of("RateLimitMiddleware", "RateLimit", "RateLimiter"),
        "IpWhitelistMiddleware", List.of("IpWhitelistMiddleware", "IpWhitelist", "IpFilter", "IpFilterMiddleware"),
        "PayloadValidationMiddleware", List.of("PayloadValidationMiddleware", "PayloadValidation", "ValidationMiddleware", "Validation",
            "InputValidationMiddleware", "InputValidation", "BadRequestMiddleware", "BadRequest"),
        "CorrelationIdMiddleware", List.of("CorrelationIdMiddleware", "CorrelationId", "RequestIdMiddleware", "RequestId"),
        "RedisCacheMiddleware", List.of("RedisCacheMiddleware", "RedisCache", "CacheMiddleware", "Cache"),
        "ResponseAuditMiddleware", List.of("ResponseAuditMiddleware", "ResponseAudit", "AuditLogMiddleware", "AuditMiddleware"));

    @Test
    void everyCoreNameFindsItsMiddleware() {
        CORE_NAMES.forEach((builtin, names) -> {
            for (String name : names) {
                assertEquals(builtin, MiddlewarePipeline.builtinFor(name), name);
            }
        });
    }

    @Test
    void namesIgnoreCaseUnderscoresAndDashes() {
        for (String name : List.of("rate_limit", "RATE-LIMIT", "rateLimit", " RateLimit ")) {
            assertEquals("RateLimitMiddleware", MiddlewarePipeline.builtinFor(name), name);
        }
        assertEquals("ApiKeyAuthMiddleware", MiddlewarePipeline.builtinFor("api_key"));
        assertEquals("IpWhitelistMiddleware", MiddlewarePipeline.builtinFor("ip-filter"));
    }

    @Test
    void aNameThatOnlyContainsABuiltinsNameIsNotThatBuiltin() {
        for (String name : List.of("MyCacheWarmer", "AuditTrailMiddleware", "JwtRefresher", "ApiKeyRotator",
                "CorrelationLogger", "AuditLgMiddleware")) {
            assertNull(MiddlewarePipeline.builtinFor(name), name);
        }
    }

    @Test
    void anUnknownNameIsReportedAndChecksNothing() throws Exception {
        PrintStream err = System.err;
        ByteArrayOutputStream captured = new ByteArrayOutputStream();
        System.setErr(new PrintStream(captured, true));
        try {
            Served s = serve("  - name: AuditLgMiddleware\n    activity: WriteAuditLog\n");
            try {
                assertEquals(200, s.post(null, null));
            } finally {
                s.engine.stopServer();
            }
        } finally {
            System.setErr(err);
        }
        assertTrue(captured.toString().contains("'AuditLgMiddleware' is not a built-in middleware"), captured.toString());
    }

    @Test
    void anApiKeyAliasWithItsSettingsBesideTheName() throws Exception {
        Served s = serve("  - name: api_key\n    valid_keys: [k-123]\n");
        try {
            assertEquals(401, s.post(null, null));
            assertEquals(200, s.post("X-API-Key", "k-123"));
        } finally {
            s.engine.stopServer();
        }
    }

    @Test
    void aRateLimitAliasWithItsSettingsUnderConfig() throws Exception {
        Served s = serve("  - name: rate_limit\n    config:\n      limit: 1\n      window_seconds: 60\n");
        try {
            assertEquals(200, s.post(null, null));
            assertEquals(429, s.post(null, null));
        } finally {
            s.engine.stopServer();
        }
    }

    @Test
    void anIpFilterAliasWithItsSettingsUnderConfig() throws Exception {
        Served s = serve("  - name: ip_filter\n    config:\n      allowed_ips: [10.0.0.0/8]\n");
        try {
            assertEquals(403, s.post(null, null));
        } finally {
            s.engine.stopServer();
        }
    }

    @Test
    void theAuditRunsTheEntrysActivityAfterEachResponse() throws Exception {
        for (String entry : List.of(
                "  - name: AuditLogMiddleware\n    activity: WriteAuditLog\n    async: false\n", // no type: it ran never
                "  - name: ResponseAudit\n    activity: WriteAuditLog\n    async: false\n",
                "  - type: post-request\n    activity: WriteAuditLog\n    async: false\n")) {
            Served s = serve(entry);
            try {
                assertEquals(200, s.post(null, null));
                assertEquals(List.of("/api/v1.0.0/names/execute"), s.audited, entry);
            } finally {
                s.engine.stopServer();
            }
        }
    }

    private record Served(LiveEngine engine, String url, List<String> audited, HttpClient http) {
        int post(String header, String value) throws Exception {
            HttpRequest.Builder b = HttpRequest.newBuilder(URI.create(url))
                .header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString("{}"));
            if (header != null) b.header(header, value);
            return http.send(b.build(), HttpResponse.BodyHandlers.discarding()).statusCode();
        }
    }

    private Served serve(String middlewares) throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("names.yaml"),
            "workflow_name: names\nversion: \"1.0.0\"\nmiddlewares:\n" + middlewares
                + "steps:\n  - id: greet\n    activity: Greet\n");
        List<String> audited = new CopyOnWriteArrayList<>();
        LiveEngine engine = new LiveEngine();
        engine.registerActivity("Greet", in -> new HashMap<>(Map.of("msg", "hi")));
        engine.registerActivity("WriteAuditLog", in -> {
            audited.add(String.valueOf(in.get("route")));
            return new HashMap<>();
        });
        engine.loadBlueprintsFromDirectory(dir.toString());
        engine.startServer(0);
        return new Served(engine, "http://127.0.0.1:" + engine.getServerPort() + "/api/v1.0.0/names/execute", audited, http);
    }
}
