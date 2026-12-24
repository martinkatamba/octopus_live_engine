package tests

import (
	"context"
	"encoding/json"
	"strings"
	"sync"
	"testing"

	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/adapters/outbound"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

// eventLog keeps every live event a job publishes.
type eventLog struct {
	*outbound.InMemoryStateStore
	mu     sync.Mutex
	events []string
}

func (s *eventLog) PublishEvent(ctx context.Context, jobID string, ev models.LiveEvent) error {
	b, _ := json.Marshal(ev.Data)
	s.mu.Lock()
	s.events = append(s.events, string(b))
	s.mu.Unlock()
	return s.InMemoryStateStore.PublishEvent(ctx, jobID, ev)
}

// The tutorial's 16 and 17: a field a step masks is masked in every step's
// live events and traces, not only its own, and the step's own mask_value
// stays on its trace (the stored job re-masked it with the blueprint's).
func TestAStepsMaskedFieldIsMaskedEverywhereWithItsOwnMaskValueOnItsTrace(t *testing.T) {
	engine := pkg.NewOctopusLiveEngine("")
	store := &eventLog{InMemoryStateStore: outbound.NewInMemoryStateStore()}
	engine.SetStateStore(store)
	engine.RegisterActivity("Tokenize", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		return map[string]interface{}{"token": "tok_1"}, nil
	})
	engine.RegisterActivity("Save", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		return map[string]interface{}{"saved": true}, nil
	})
	bp := `workflow_name: cards
version: "1.0.0"
masking:
  fields: [cvv]
  mask_value: "[hidden]"
steps:
  - id: tokenize
    activity: Tokenize
    masking:
      fields: [card_number]
      mask_value: "[tok]"
  - id: save
    activity: Save
`
	if err := loadYAML(t, engine, bp); err != nil {
		t.Fatal(err)
	}
	st, err := engine.ExecuteSync(context.Background(), "cards", map[string]interface{}{"card_number": "4242424242424242", "cvv": "123"})
	if err != nil {
		t.Fatal(err)
	}
	store.mu.Lock()
	events := append([]string(nil), store.events...)
	store.mu.Unlock()
	if len(events) == 0 {
		t.Fatal("no live events")
	}
	for _, e := range events {
		if strings.Contains(e, "4242424242424242") || strings.Contains(e, `"123"`) {
			t.Fatalf("a live event shows a masked field: %s", e)
		}
	}
	stored, err := engine.GetExecutionState(context.Background(), st.JobID)
	if err != nil {
		t.Fatal(err)
	}
	card := func(id string) interface{} {
		for _, tr := range stored.Traces {
			if tr.StepID == id {
				return tr.InputPayload["card_number"]
			}
		}
		return nil
	}
	if card("tokenize") != "[tok]" || card("save") != "[hidden]" {
		t.Fatalf("tokenize %v, save %v", card("tokenize"), card("save"))
	}
}
