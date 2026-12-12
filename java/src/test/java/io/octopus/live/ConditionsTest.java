package io.octopus.live;

import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.models.StepExecutionTrace;
import io.octopus.live.domain.models.WorkflowStep;
import io.octopus.live.domain.services.ConditionEvaluator;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.atomic.AtomicInteger;

import static org.junit.jupiter.api.Assertions.*;

/**
 * The shared condition language (D2, D3) and condition traces (D20), as
 * conformance cases 004, 005, 015, 016, 029 and 037 define them.
 */
class ConditionsTest {

    private final ConditionEvaluator eval = new ConditionEvaluator();

    private boolean rule(String rule, Map<String, Object> ctx) {
        WorkflowStep step = new WorkflowStep();
        io.octopus.live.domain.models.StepCondition c = new io.octopus.live.domain.models.StepCondition();
        c.setRule(rule);
        step.setCondition(c);
        return eval.evaluateStep(step, ctx);
    }

    @Test
    void rulesHaveAndOrNotAndParentheses() {
        Map<String, Object> ctx = Map.of("amount", 120, "tier", "gold", "flags", Map.of("vip", true));
        assertTrue(rule("amount > 100 and tier == 'gold'", ctx));
        assertTrue(rule("amount < 10 or tier == \"gold\"", ctx));
        assertFalse(rule("not (amount >= 100)", ctx));
        assertTrue(rule("flags.vip && !(amount <= 5)", ctx));
        assertTrue(rule("missing == null", ctx));
        assertFalse(rule("amount != 120", ctx));
    }

    @Test
    void longOperatorNamesAndShortAliasesAgree() {
        assertTrue(eval.compareValues(5, "greater_than", 3));
        assertTrue(eval.compareValues(5, "gt", 3));
        assertTrue(eval.compareValues("5", "equals", 5.0));
        assertTrue(eval.compareValues("b", "in", List.of("a", "b")));
        assertTrue(eval.compareValues("b", "in", "a, b"));
        assertTrue(eval.compareValues("x", "not_in", List.of("a")));
        assertTrue(eval.compareValues(List.of("a", "b"), "contains", "b"));
        assertTrue(eval.compareValues(null, "is_null", null));
        assertTrue(eval.compareValues("", "is_null", null));
        assertTrue(eval.compareValues("yes", "is_true", null));
        assertTrue(eval.compareValues(false, "is_false", null));
        assertTrue(eval.compareValues("INV-042", "regex_match", "^INV-\\d+$"));
        assertFalse(eval.compareValues(1, "no_such_operator", 1));
    }

    @Test
    void pathsReadIndexesAndKeepThePayloadPrefixFallback() {
        Map<String, Object> ctx = Map.of(
            "items", List.of(Map.of("sku", "A1")),
            "payload", Map.of("region", "eu"));
        assertEquals("A1", eval.getNestedField(ctx, "items[0].sku"));
        assertNull(eval.getNestedField(ctx, "items[3].sku"));
        assertEquals("eu", eval.getNestedField(ctx, "region"));
        assertEquals("eu", eval.getNestedField(ctx, "payload.region"));
    }

    @Test
    void anUnparseableRuleIsRefusedAtLoad(@TempDir Path dir) throws Exception {
        Files.writeString(dir.resolve("bad.yaml"), """
            workflow_name: bad_rule
            steps:
              - id: step_gate
                activity: A
                then:
                  - id: step_inner
                    activity: B
                    condition:
                      rule: "amount >>> 5 orr"
            """);
        IllegalArgumentException e = assertThrows(IllegalArgumentException.class,
            () -> new LiveEngine().loadBlueprintsFromDirectory(dir.toString()));
        assertTrue(e.getMessage().contains("step_inner"), e.getMessage());
        assertTrue(e.getMessage().contains("amount >>> 5 orr"), e.getMessage());
    }

    @Test
    void stepLevelThenAndElseBranchAndTraceTheCondition(@TempDir Path dir) throws Exception {
        Files.writeString(dir.resolve("route.yaml"), """
            workflow_name: route
            masking:
              fields: [ssn]
            steps:
              - id: step_check
                conditions:
                  match: any
                  conditions:
                    - field: is_admin
                      operator: is_true
                    - field: applicant.score
                      operator: greater_than
                      value: 700
                then:
                  - id: step_allow
                    activity: Allow
                else:
                  - id: step_deny
                    activity: Deny
              - id: step_gated
                activity: Gated
                condition:
                  field: ssn
                  operator: is_null
            """);
        AtomicInteger deny = new AtomicInteger();
        LiveEngine engine = new LiveEngine();
        engine.registerActivity("Allow", in -> Map.of("access", "ALLOW"));
        engine.registerActivity("Deny", in -> {
            deny.incrementAndGet();
            return Map.of("access", "DENY");
        });
        engine.registerActivity("Gated", in -> Map.of("gated", true));
        engine.loadBlueprintsFromDirectory(dir.toString());

        Map<String, Object> input = new HashMap<>();
        input.put("is_admin", false);
        input.put("applicant", Map.of("score", 2));
        input.put("ssn", "123-45-6789");
        ExecutionState state = engine.executeSync("route", input);

        assertEquals("DENY", state.getData().get("access"));
        assertEquals(1, deny.get());
        assertFalse(state.getData().containsKey("gated"));

        StepExecutionTrace check = state.getTraces().get(0);
        assertEquals("step_check", check.getStepId());
        assertEquals("condition", check.getActivityName());
        assertEquals(Map.of("is_admin", false, "applicant.score", 2), check.getInputPayload());
        assertEquals(Map.of("result", false, "branch", "else"), check.getOutputPayload());

        StepExecutionTrace gated = state.getTraces().get(2);
        assertEquals("step_gated", gated.getStepId());
        assertEquals("condition", gated.getActivityName());
        assertEquals(Map.of("ssn", "********"), gated.getInputPayload());
        assertEquals(Map.of("result", false, "branch", "skip", "skipped", true), gated.getOutputPayload());
    }
}
