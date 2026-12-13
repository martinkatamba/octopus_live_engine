package io.octopus.live;

import com.fasterxml.jackson.databind.ObjectMapper;
import io.octopus.live.domain.models.ExecutionState;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;

import static org.junit.jupiter.api.Assertions.*;

/**
 * What an async step gets: only the fields its {@code input} lists, plus
 * job_id; without {@code input}, all the data except masked fields.
 */
class AsyncPayloadTest {
    private static final String CARD = "4111111111111111";

    @TempDir
    Path tmp;

    @SuppressWarnings("unchecked")
    private Map<String, Object> asyncInput(String inputLine, Map<String, Object> data, String[] traceJson) throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("receipt.yaml"), """
            workflow_name: receipt
            version: "1.0.0"
            masking:
              fields: [card_number]
            steps:
              - id: step_receipt
                activity: SendReceipt
                async: true
            """ + inputLine);
        CompletableFuture<Map<String, Object>> got = new CompletableFuture<>();
        LiveEngine engine = new LiveEngine();
        engine.registerActivity("SendReceipt", in -> {
            got.complete(new HashMap<>(in));
            return new HashMap<>();
        });
        engine.loadBlueprintsFromDirectory(dir.toString());
        ExecutionState st = engine.executeSync("receipt", new HashMap<>(data));
        if (traceJson != null) traceJson[0] = new ObjectMapper().writeValueAsString(st.getTraces());
        return got.get(10, TimeUnit.SECONDS);
    }

    private static Map<String, Object> order() {
        Map<String, Object> data = new HashMap<>();
        data.put("job_id", "job_pay_1");
        data.put("order_id", "o-42");
        data.put("email", "ada@example.com");
        data.put("card_number", CARD);
        data.put("_injected_card_number", CARD);
        data.put("payer", new HashMap<>(Map.of("name", "Ada", "card_number", CARD)));
        return data;
    }

    @Test
    @SuppressWarnings("unchecked")
    void withoutInputMaskedFieldsAreLeftOut() throws Exception {
        String[] trace = new String[1];
        Map<String, Object> in = asyncInput("", order(), trace);
        assertEquals("o-42", in.get("order_id"));
        assertEquals("ada@example.com", in.get("email"));
        assertEquals("job_pay_1", in.get("job_id"));
        assertFalse(in.containsKey("card_number"));
        assertFalse(in.containsKey("_injected_card_number"));
        assertEquals("********", ((Map<String, Object>) in.get("payer")).get("card_number"), "masked deeper too");
        assertEquals("Ada", ((Map<String, Object>) in.get("payer")).get("name"));
        assertFalse(trace[0].contains(CARD), trace[0]);
    }

    @Test
    void withInputOnlyThoseFieldsAndTheJobIdAreSent() throws Exception {
        Map<String, Object> in = asyncInput("    input: [order_id]\n", order(), null);
        assertEquals(Map.of("order_id", "o-42", "job_id", "job_pay_1"), in);
    }

    @Test
    void aMaskedFieldListedInInputIsSent() throws Exception {
        // Listing it is the opt-in; the trace still hides it.
        String[] trace = new String[1];
        Map<String, Object> in = asyncInput("    input: [card_number]\n", order(), trace);
        assertEquals(CARD, in.get("card_number"));
        assertFalse(trace[0].contains(CARD), trace[0]);
    }
}
