package tests

import (
	"strings"
	"testing"

	"github.com/martinkatamba/octopus_live_engine/go/pkg"
)

// The tutorial's 6 and 7: an operator no engine knows (D3), in a condition
// or a conditions group, and a jump_to that names no step of its flow, are
// refused at load. Both used to load, then be false or ignored.

const loadRefusalShop = `workflow_name: shop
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
`

func shop(op, jump string) string {
	return strings.NewReplacer("OPERATOR", op, "JUMP", jump).Replace(loadRefusalShop)
}

func TestTheShopLoadsAsWritten(t *testing.T) {
	for _, op := range []string{"greater_than_or_equal", "GTE", `">="`} {
		if err := loadYAML(t, pkg.NewOctopusLiveEngine(""), shop(op, "step_receipt")); err != nil {
			t.Fatalf("%s: %v", op, err)
		}
	}
}

func TestAnUnknownOperatorIsRefusedAtLoad(t *testing.T) {
	err := loadYAML(t, pkg.NewOctopusLiveEngine(""), shop("greater_then", "step_receipt"))
	if err == nil || !strings.Contains(err.Error(), `unknown operator "greater_then"`) || !strings.Contains(err.Error(), "step_free_shipping") {
		t.Fatalf("got %v", err)
	}
	single := "workflow_name: tiers\nversion: \"1.0.0\"\nsteps:\n  - id: vip\n    condition:\n      field: tier\n      operator: equal_to\n      value: gold\n      then_steps:\n        - id: upgrade\n          activity: Upgrade\n"
	if err := loadYAML(t, pkg.NewOctopusLiveEngine(""), single); err == nil || !strings.Contains(err.Error(), "unknown operator") {
		t.Fatalf("got %v", err)
	}
}

func TestAJumpToNowhereIsRefusedAtLoad(t *testing.T) {
	err := loadYAML(t, pkg.NewOctopusLiveEngine(""), shop("gte", "step_reciept"))
	if err == nil || !strings.Contains(err.Error(), "jump_to names 'step_reciept', which is no step of this flow") {
		t.Fatalf("got %v", err)
	}
	// Each route is its own flow; a jump can't leave it.
	two := "workflow_name: two\nversion: \"1.0.0\"\napi:\n  - route: /a\n    method: POST\n    steps:\n      - id: a1\n        activity: A\n        jump_to: b1\n  - route: /b\n    method: POST\n    steps:\n      - id: b1\n        activity: B\n"
	if err := loadYAML(t, pkg.NewOctopusLiveEngine(""), two); err == nil || !strings.Contains(err.Error(), "no step of this flow") {
		t.Fatalf("got %v", err)
	}
}
