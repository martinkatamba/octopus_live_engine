package tests

import (
	"context"
	"sync/atomic"
	"testing"

	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/services"
)

// D35, the tutorial's 8: an error that an exceptions entry naming its type
// maps to a 4xx code isn't retried, as an error carrying its own 4xx status
// isn't. A declined card was charged max_attempts times before it answered
// 402. A catch-all, or an entry without a 4xx code, leaves retries alone.
func TestD35AnErrorAnEntryMapsTo4xxIsNotRetried(t *testing.T) {
	cases := []struct {
		name  string
		entry models.MiddlewareExceptionConfig
		calls int32
	}{
		{"named 402", models.MiddlewareExceptionConfig{Exception: "CardDeclined", Code: 402}, 1},
		{"named 503", models.MiddlewareExceptionConfig{Exception: "CardDeclined", Code: 503}, 3},
		{"named, no code", models.MiddlewareExceptionConfig{Exception: "CardDeclined"}, 3},
	}
	for _, tc := range cases {
		engine := pkg.NewOctopusLiveEngine("")
		var calls atomic.Int32
		engine.RegisterActivity("Charge", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
			calls.Add(1)
			return nil, &services.OctopusMiddlewareError{Name: "CardDeclined", Code: 500, Message: "card ending 4242 declined"}
		})
		_ = engine.RegisterBlueprint(&models.WorkflowBlueprint{WorkflowName: "pay", Version: "1.0.0",
			Steps: []models.WorkflowStep{{ID: "charge", Activity: "Charge",
				RetryPolicy: map[string]interface{}{"max_attempts": 3, "initial_interval_ms": 1},
				Exceptions:  []models.MiddlewareExceptionConfig{tc.entry}}}})
		st, _ := engine.ExecuteSync(context.Background(), "pay", map[string]interface{}{})
		if calls.Load() != tc.calls {
			t.Fatalf("%s: %d calls, want %d", tc.name, calls.Load(), tc.calls)
		}
		if st != nil && len(st.Traces) > 0 && st.Traces[0].Attempts != int(tc.calls) {
			t.Fatalf("%s: trace attempts %d, want %d", tc.name, st.Traces[0].Attempts, tc.calls)
		}
	}
}
