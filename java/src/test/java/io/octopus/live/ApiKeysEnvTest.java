package io.octopus.live;

import io.octopus.live.domain.services.middleware.Caller;
import org.junit.jupiter.api.Test;

import java.util.List;
import java.util.Map;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

/**
 * API keys from {@code OCTOPUS_API_KEYS}, when the blueprint gives none
 * (after D30). Java can't set its own environment, so these pass the
 * variable's value in; {@code parseApiKeys(config)} reads the real one.
 */
public class ApiKeysEnvTest {

    @Test
    public void apiKeysComeFromTheEnvironmentWhenTheConfigGivesNone() {
        String env = " checkout-web = k-7f3a9c, partner=a1b2==,, ";
        Caller.ApiKeys keys = Caller.parseApiKeys(Map.of(), env);
        assertTrue(keys.listed().isEmpty());
        assertEquals(Map.of("checkout-web", "k-7f3a9c", "partner", "a1b2=="), keys.named());
        assertEquals(List.of("checkout-web", "partner"), List.copyOf(keys.named().keySet()));

        // Keys in the blueprint win, even an empty list.
        assertEquals(List.of("k1"), Caller.parseApiKeys(Map.of("api_keys", List.of("k1")), env).listed());
        assertEquals(Map.of("a", "k1"), Caller.parseApiKeys(Map.of("valid_keys", Map.of("a", "k1")), env).named());
        Caller.ApiKeys empty = Caller.parseApiKeys(Map.of("api_keys", List.of()), env);
        assertTrue(empty.listed().isEmpty() && empty.named().isEmpty());

        // Unset or blank: no keys, as before.
        assertTrue(Caller.parseApiKeys(Map.of(), null).named().isEmpty());
        assertTrue(Caller.parseApiKeys(Map.of(), "  ").named().isEmpty());
    }

    @Test
    public void badApiKeysInTheEnvironmentAreRefusedWithoutShowingAKey() {
        String[][] cases = {
            {"a=k1,s3cr3t-key", "entry 2 has no name"},
            {"=s3cr3t-key", "entry 1 has no name"},
            {"a=k1, b= ", "\"b\" is empty"},
            {"a=s3cr3t:", "\"a\" has an empty role"},
            {"a=s3cr3t:x:y", "\"a\" has a role holding"},
            {"a=s3cr3t|key", "\"a\" holds ':' or '|'"},
            {"a=k1,a=s3cr3t-key", "\"a\" is given twice"},
            {"a=s3cr3t-key,b=s3cr3t-key", "\"a\" and \"b\" are the same key"},
        };
        for (String[] c : cases) {
            IllegalArgumentException e = assertThrows(IllegalArgumentException.class,
                () -> Caller.parseApiKeys(Map.of(), c[0]));
            assertTrue(e.getMessage().startsWith("OCTOPUS_API_KEYS: "), e.getMessage());
            assertTrue(e.getMessage().contains(c[1]), c[0] + " -> " + e.getMessage());
            assertFalse(e.getMessage().contains("s3cr3t") || e.getMessage().contains("k1"), e.getMessage());
        }
    }
}
