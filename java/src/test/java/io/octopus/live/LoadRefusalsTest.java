package io.octopus.live;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.List;

import static org.junit.jupiter.api.Assertions.*;

/**
 * The tutorial's 6 and 7: an operator no engine knows (D3), in a condition
 * or a conditions group, and a jump_to that names no step of its flow, are
 * refused at load. Both used to load, then be false or ignored.
 */
class LoadRefusalsTest {

    private static final String SHOP = """
        workflow_name: shop
        version: "1.0.0"
        api:
          - route: /api/v1/checkout
            method: POST
            steps:
              - id: step_price
                activity: Price
              - id: step_free_shipping
                conditions:
                  match: any
                  conditions:
                    - field: subtotal_cents
                      operator: OPERATOR
                      value: 5000
                then:
                  - id: step_ship_free
                    activity: ShipFree
                    jump_to: JUMP
              - id: step_receipt
                activity: Receipt
        """;

    @TempDir
    Path tmp;

    private LiveEngine load(String yaml) throws Exception {
        Path dir = Files.createTempDirectory(tmp, "bp");
        Files.writeString(dir.resolve("bp.yaml"), yaml);
        LiveEngine e = new LiveEngine();
        for (String name : List.of("Price", "ShipFree", "Receipt", "Upgrade", "A", "B")) {
            e.registerActivity(name, in -> new HashMap<>());
        }
        e.loadBlueprintsFromDirectory(dir.toString());
        return e;
    }

    private static String shop(String op, String jump) {
        return SHOP.replace("OPERATOR", op).replace("JUMP", jump);
    }

    private String refused(String yaml) {
        return assertThrows(IllegalArgumentException.class, () -> load(yaml)).getMessage();
    }

    @Test
    void theShopLoadsAsWritten() throws Exception {
        for (String op : List.of("greater_than_or_equal", "GTE", "\">=\"")) {
            load(shop(op, "step_receipt"));
        }
    }

    @Test
    void anUnknownOperatorInAConditionsGroupIsRefused() {
        String msg = refused(shop("greater_then", "step_receipt"));
        assertTrue(msg.contains("step \"step_free_shipping\": unknown operator \"greater_then\""), msg);
    }

    @Test
    void anUnknownOperatorInAConditionIsRefused() {
        String msg = refused("workflow_name: tiers\nversion: \"1.0.0\"\nsteps:\n  - id: vip\n    condition:\n"
                + "      field: tier\n      operator: equal_to\n      value: gold\n      then_steps:\n"
                + "        - id: upgrade\n          activity: Upgrade\n");
        assertTrue(msg.contains("unknown operator \"equal_to\""), msg);
    }

    @Test
    void aJumpToNowhereIsRefused() {
        String msg = refused(shop("gte", "step_reciept"));
        assertTrue(msg.contains("jump_to names 'step_reciept', which is no step of this flow"), msg);
    }

    @Test
    void aJumpIntoAnotherRouteIsRefused() {
        String msg = refused("workflow_name: two\nversion: \"1.0.0\"\napi:\n"
                + "  - route: /a\n    method: POST\n    steps:\n      - id: a1\n        activity: A\n        jump_to: b1\n"
                + "  - route: /b\n    method: POST\n    steps:\n      - id: b1\n        activity: B\n");
        assertTrue(msg.contains("no step of this flow"), msg);
    }
}
