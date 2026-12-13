package io.octopus.live;

import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.models.ExecutionStatus;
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
 * Decisions D8 and D14 (cases 026 and 031): an {@code exceptions} entry
 * matches an error by its type, one of its base types, or part of its
 * message; an error that mentions none of them isn't matched.
 */
class ExceptionMatchingTest {
    static class PaymentError extends RuntimeException {
        PaymentError(String m) { super(m); }
    }
    static class CardDeclined extends PaymentError {
        CardDeclined(String m) { super(m); }
    }
    static class NetworkError extends RuntimeException {
        NetworkError(String m) { super(m); }
    }
    static class GatewayTimeout extends NetworkError {
        GatewayTimeout(String m) { super(m); }
    }

    @TempDir
    Path tmp;

    private LiveEngine engine(String exceptionName, RuntimeException toThrow, AtomicInteger notified, boolean loop) throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        String step = loop
            ? "  - id: step_charge\n    activity: Charge\n    loop:\n      items_field: items\n"
            : "  - id: step_charge\n    activity: Charge\n";
        Files.writeString(dir.resolve("pay.yaml"), "workflow_name: pay\nversion: \"1.0.0\"\nsteps:\n" + step + """
                exceptions:
                  - exception: %s
                    code: 402
                    message: Payment declined
                    activity: NotifyDecline
            """.formatted(exceptionName));
        LiveEngine engine = new LiveEngine();
        engine.registerActivity("Charge", in -> { throw toThrow; });
        engine.registerActivity("NotifyDecline", in -> {
            notified.incrementAndGet();
            return new HashMap<>(Map.of("notified", true));
        });
        engine.loadBlueprintsFromDirectory(dir.toString());
        return engine;
    }

    private static ExecutionState fail(LiveEngine engine, String jobId, Map<String, Object> extra) {
        Map<String, Object> in = new HashMap<>(extra);
        in.put("job_id", jobId);
        assertThrows(RuntimeException.class, () -> engine.executeSync("pay", in));
        ExecutionState st = engine.getStateStore().getState(jobId);
        assertEquals(ExecutionStatus.FAILED, st.getStatus());
        return st;
    }

    @Test
    void anEntryMatchesAnErrorWhoseBaseTypeItNames() throws Exception {
        AtomicInteger notified = new AtomicInteger();
        LiveEngine engine = engine("PaymentError", new CardDeclined("issuer said no"), notified, false);
        ExecutionState st = fail(engine, "job_exc_1", Map.of());
        assertEquals(402, st.getErrorCode());
        assertEquals("Payment declined", st.getError());
        assertEquals(1, notified.get());
    }

    @Test
    void anErrorWithOtherBasesIsNotMatched() throws Exception {
        AtomicInteger notified = new AtomicInteger();
        LiveEngine engine = engine("PaymentError", new GatewayTimeout("issuer said no"), notified, false);
        ExecutionState st = fail(engine, "job_exc_2", Map.of());
        assertNotEquals(Integer.valueOf(402), st.getErrorCode());
        assertEquals(0, notified.get());
    }

    @Test
    void baseTypesAreMatchedByNameNotByPartOfIt() throws Exception {
        // Every error's bases include RuntimeException and Exception; an
        // entry whose name merely contains "Exception" must not match them.
        AtomicInteger notified = new AtomicInteger();
        LiveEngine engine = engine("PaymentException", new IllegalStateException("boom"), notified, false);
        fail(engine, "job_exc_3", Map.of());
        assertEquals(0, notified.get());
    }

    @Test
    void aFailedLoopItemsErrorIsMatchedByItsBaseType() throws Exception {
        AtomicInteger notified = new AtomicInteger();
        LiveEngine engine = engine("PaymentError", new CardDeclined("issuer said no"), notified, true);
        ExecutionState st = fail(engine, "job_exc_4", Map.of("items", List.of(1)));
        assertEquals(402, st.getErrorCode());
        assertEquals(1, notified.get());
    }

    @Test
    void theMessageAndTheTypeStillMatchAsBefore() throws Exception {
        AtomicInteger byMessage = new AtomicInteger();
        ExecutionState st = fail(engine("declined", new IllegalStateException("Card DECLINED by issuer"), byMessage, false),
            "job_exc_5", Map.of());
        assertEquals(402, st.getErrorCode());
        assertEquals(1, byMessage.get());

        AtomicInteger byType = new AtomicInteger();
        st = fail(engine("CardDeclined", new CardDeclined("no"), byType, false), "job_exc_6", Map.of());
        assertEquals(402, st.getErrorCode());
        assertEquals(1, byType.get());
    }
}
