package io.octopus.live;

import io.octopus.live.adapters.outbound.OptionalDependency;
import io.octopus.live.adapters.outbound.StoreFactory;
import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.models.ExecutionStatus;
import io.octopus.live.domain.models.MiddlewareConfig;
import io.octopus.live.domain.models.WorkflowBlueprint;
import io.octopus.live.domain.services.middleware.LiveRequestContext;
import io.octopus.live.domain.services.middleware.MiddlewarePipeline;
import io.octopus.live.domain.services.middleware.RoleAuthorizationMiddleware;
import io.octopus.live.domain.services.middleware.UserNotAuthorizedException;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.CopyOnWriteArrayList;

import static org.junit.jupiter.api.Assertions.*;

/**
 * What 2.0.0 changed: the keys the engine refuses, D1 for a step with
 * branches, and RoleAuthorizationMiddleware behaving as the core's.
 */
class BlueprintRulesTest {

    // --- Refused keys -------------------------------------------------------

    @Test
    void allowedInitiatorRolesIsRefused() {
        WorkflowBlueprint bp = new WorkflowBlueprint();
        bp.setWorkflowName("guarded");
        bp.setAllowedInitiatorRoles(List.of("admin"));

        IllegalArgumentException e = assertThrows(IllegalArgumentException.class,
            () -> new LiveEngine().registerBlueprint(bp));
        assertTrue(e.getMessage().contains("allowed_initiator_roles is not supported"), e.getMessage());
        assertTrue(e.getMessage().contains("guarded"), e.getMessage());
    }

    @Test
    void aRefusedBlueprintFailsTheFolderLoad(@TempDir Path dir) throws Exception {
        Files.writeString(dir.resolve("guarded.yaml"), """
            workflow_name: guarded
            allowed_initiator_roles: [admin]
            steps:
              - id: s1
                activity: A
            """);
        // A file that isn't a blueprint is still only skipped.
        Files.writeString(dir.resolve("notes.yaml"), "- just\n- a list\n");

        IllegalArgumentException e = assertThrows(IllegalArgumentException.class,
            () -> new LiveEngine().loadBlueprintsFromDirectory(dir.toString()));
        assertTrue(e.getMessage().contains("allowed_initiator_roles"), e.getMessage());
    }

    @Test
    void aSignalWaitIsRefused(@TempDir Path dir) throws Exception {
        // Java doesn't wait for signals yet (D24): before, the job went on and
        // PayExpense ran without approval.
        for (String key : List.of("await_signal", "human_step")) {
            Path sub = Files.createDirectories(dir.resolve(key));
            Files.writeString(sub.resolve("approval.yaml"), """
                workflow_name: approval
                steps:
                  - id: step_request
                    activity: RequestExpense
                  - id: step_wait
                    %s: manager_approval
                  - id: step_pay
                    activity: PayExpense
                """.formatted(key));
            IllegalArgumentException e = assertThrows(IllegalArgumentException.class,
                () -> new LiveEngine().loadBlueprintsFromDirectory(sub.toString()));
            assertTrue(e.getMessage().contains("\"approval\", step \"step_wait\": " + key + " is not supported yet"),
                e.getMessage());
            assertTrue(e.getMessage().contains("D24"), e.getMessage());
        }
    }

    @Test
    void aSignalWaitInARouteBranchIsRefused(@TempDir Path dir) throws Exception {
        Files.writeString(dir.resolve("approval.yaml"), """
            workflow_name: approval
            api:
              - route: /api/v1/expenses
                method: POST
                steps:
                  - id: step_gate
                    condition:
                      field: amount
                      operator: greater_than
                      value: 500
                      then_steps:
                        - id: step_wait
                          await_signal:
                            name: manager_approval
                  - id: step_pay
                    activity: PayExpense
                    is_output: true
            """);
        IllegalArgumentException e = assertThrows(IllegalArgumentException.class,
            () -> new LiveEngine().loadBlueprintsFromDirectory(dir.toString()));
        assertTrue(e.getMessage().contains("step \"step_wait\": await_signal is not supported yet"), e.getMessage());
    }

    @Test
    void storeSqliteIsRefused() {
        WorkflowBlueprint bp = new WorkflowBlueprint();
        bp.setWorkflowName("lite");
        bp.setPersistence(new HashMap<>(Map.of("store", "sqlite", "sqlite_path", "jobs.db")));

        IllegalArgumentException e = assertThrows(IllegalArgumentException.class,
            () -> new LiveEngine().registerBlueprint(bp));
        assertTrue(e.getMessage().contains("no SQLite store"), e.getMessage());

        // OCTOPUS_STATE_STORE=sqlite reaches the factory the same way.
        assertThrows(IllegalArgumentException.class, () -> StoreFactory.create("sqlite3", null));
    }

    @Test
    void theOptionalLibrariesAreFoundWhenPresent() {
        // The tests have them all; hello_world in CI runs without them.
        for (OptionalDependency d : OptionalDependency.values()) {
            assertTrue(d.isPresent(), d.name());
            assertDoesNotThrow(d::require);
        }
        assertTrue(OptionalDependency.POSTGRES.missingMessage().contains("org.postgresql:postgresql"));
    }

    // --- D1 and D21 ------------------------------------------------------------

    private static final String BRANCHING = """
        workflow_name: branching
        steps:
          - id: s_check
            activity: Check
            condition:
              field: go
              operator: equals
              value: true
              then_steps:
                - id: s_then
                  activity: Then
              else_steps:
                - id: s_else
                  activity: Else
          - id: s_after
            activity: After
        """;

    private static List<String> run(Path dir, boolean go) throws Exception {
        Files.writeString(dir.resolve("branching.yaml"), BRANCHING);
        LiveEngine engine = new LiveEngine();
        List<String> ran = new CopyOnWriteArrayList<>();
        for (String name : List.of("Check", "Then", "Else", "After")) {
            engine.registerActivity(name, input -> {
                ran.add(name);
                return Map.of("ran_" + name, true);
            });
        }
        engine.loadBlueprintsFromDirectory(dir.toString());
        ExecutionState state = engine.executeSync("branching", new HashMap<>(Map.of("go", go)));
        assertEquals(ExecutionStatus.COMPLETED, state.getStatus(), String.valueOf(state.getError()));
        return new ArrayList<>(ran);
    }

    @Test
    void aFalseConditionSkipsTheStepsActivityAndRunsTheElseBranch(@TempDir Path dir) throws Exception {
        assertEquals(List.of("Else", "After"), run(dir, false));
    }

    @Test
    void aTrueConditionRunsTheStepsActivityThenTheThenBranch(@TempDir Path dir) throws Exception {
        assertEquals(List.of("Check", "Then", "After"), run(dir, true));
    }

    // --- Middlewares last across requests -----------------------------------------

    @Test
    void aBlueprintsMiddlewaresKeepTheirStateAcrossRequests(@TempDir Path dir) throws Exception {
        Files.writeString(dir.resolve("limited.yaml"), """
            workflow_name: limited
            middlewares:
              - name: RateLimitMiddleware
                limit: 2
                window_seconds: 60
            api:
              - route: /api/v1/limited
                method: POST
                steps:
                  - id: s
                    activity: Echo
                    is_output: true
            """);
        Files.writeString(dir.resolve("cached.yaml"), """
            workflow_name: cached
            middlewares:
              - name: RedisCacheMiddleware
                methods: [GET]
                ttl_seconds: 60
            api:
              - route: /api/v1/cached
                method: GET
                steps:
                  - id: s
                    activity: Echo
                    is_output: true
            """);
        LiveEngine engine = new LiveEngine();
        engine.registerActivity("Echo", in -> Map.of("echo", "hi"));
        engine.loadBlueprintsFromDirectory(dir.toString());
        engine.startServer(0);
        int port = engine.getServerPort();
        try {
            var http = java.net.http.HttpClient.newHttpClient();
            java.util.function.Function<java.net.http.HttpRequest, java.net.http.HttpResponse<String>> send = req -> {
                try {
                    return http.send(req, java.net.http.HttpResponse.BodyHandlers.ofString());
                } catch (Exception e) {
                    throw new RuntimeException(e);
                }
            };
            var post = java.net.http.HttpRequest.newBuilder(java.net.URI.create("http://127.0.0.1:" + port + "/api/v1/limited"))
                .header("Content-Type", "application/json")
                .POST(java.net.http.HttpRequest.BodyPublishers.ofString("{}")).build();
            assertEquals(200, send.apply(post).statusCode());
            assertEquals(200, send.apply(post).statusCode());
            assertEquals(429, send.apply(post).statusCode(), "the third request in the window is over the limit of 2");

            // The cache (in memory here: there's no Redis) hits on the second GET.
            var get = java.net.http.HttpRequest.newBuilder(java.net.URI.create("http://127.0.0.1:" + port + "/api/v1/cached")).GET().build();
            var first = send.apply(get);
            var second = send.apply(get);
            assertEquals("MISS", first.headers().firstValue("X-Cache").orElse(""), first.body());
            assertEquals("HIT", second.headers().firstValue("X-Cache").orElse(""), second.body());
        } finally {
            engine.stopServer();
        }
    }

    // --- RoleAuthorizationMiddleware --------------------------------------------

    private static LiveRequestContext request(Map<String, Object> claims, String rolesHeader) {
        LiveRequestContext ctx = new LiveRequestContext();
        ctx.setPath("/api/v1/reports");
        ctx.setMethod("GET");
        Map<String, String> headers = new HashMap<>();
        if (rolesHeader != null) headers.put("x-user-roles", rolesHeader);
        ctx.setHeaders(headers);
        ctx.setAuthClaims(claims);
        return ctx;
    }

    private static RoleAuthorizationMiddleware requiring(String... roles) {
        RoleAuthorizationMiddleware mw = new RoleAuthorizationMiddleware();
        mw.setRequiredRoles(Set.of(roles));
        return mw;
    }

    @Test
    void verifiedClaimsAreTheOnlyRolesWhenPresent() {
        RoleAuthorizationMiddleware mw = requiring("auditor");
        // A token without roles: the header can't add one.
        assertThrows(UserNotAuthorizedException.class,
            () -> mw.process(request(Map.of("sub", "u1"), "auditor")));
        assertDoesNotThrow(() -> mw.process(request(Map.of("sub", "u1", "roles", List.of("auditor")), null)));
    }

    @Test
    void withoutClaimsTheHeaderIsReadOnlyOnceNamed() {
        // D31: a client's own X-User-Roles counts only when the header is named.
        RoleAuthorizationMiddleware mw = requiring("auditor");
        assertThrows(UserNotAuthorizedException.class, () -> mw.process(request(null, "viewer, auditor")));
        mw.setRolesHeader("X-User-Roles");
        assertDoesNotThrow(() -> mw.process(request(null, "viewer, auditor")));
        assertThrows(UserNotAuthorizedException.class, () -> mw.process(request(null, null)));
    }

    @Test
    void adminIsNotARoleThatPassesEverything() {
        RoleAuthorizationMiddleware mw = requiring("auditor");
        for (String role : List.of("admin", "system", "domain_admin", "Auditor", "auditors")) {
            assertThrows(UserNotAuthorizedException.class, () -> mw.process(request(null, role)), role);
        }
    }

    @Test
    void aBlueprintCanDeclareIt() {
        MiddlewareConfig cfg = new MiddlewareConfig();
        cfg.setName("RoleAuthorization");
        cfg.setConfig(new HashMap<>(Map.of("required_roles", List.of("auditor"), "roles_header", "X-Roles")));
        MiddlewarePipeline pipeline = new MiddlewarePipeline(null);
        pipeline.buildFromBlueprintConfigs(List.of(cfg));

        LiveRequestContext allowed = request(null, null);
        allowed.getHeaders().put("x-roles", "auditor");
        assertDoesNotThrow(() -> pipeline.processPre(allowed));
        assertThrows(UserNotAuthorizedException.class, () -> pipeline.processPre(request(null, "auditor")));
    }
}
