package tests

import (
	"context"
	"fmt"
	"path/filepath"
	"testing"
	"time"

	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

// keptBlueprint keeps its jobs in the SQLite file at dbPath.
func keptBlueprint(dbPath string, timeout int) string {
	return fmt.Sprintf(`
workflow_name: refunds
version: "1.0.0"
persistence:
  store: sqlite
  path: %q
steps:
  - id: request
    activity: RequestRefund
  - id: decide
    await_signal: decision
    timeout_seconds: %d
  - id: refund
    activity: PayRefund
`, dbPath, timeout)
}

// D38, the tutorial's 32: a job paused at a wait is kept in the job store
// with its wait, so an engine started later on the same store takes its
// signal; the engine that paused it then has nothing to resume.
func TestAWaitOutlivesTheEngineThatPausedTheJob(t *testing.T) {
	dbPath := filepath.Join(t.TempDir(), "jobs.sqlite")
	bp := keptBlueprint(dbPath, 600)
	key := map[string]string{"X-API-Key": "k"}
	_, firstRouter := d24Engine(t, "k", bp, "RequestRefund", "PayRefund")
	start := do(firstRouter, "POST", "/api/v1.0.0/refunds/execute", `{}`, "203.0.113.9:1", key)
	if start.Code != 202 {
		t.Fatalf("start: %d %s", start.Code, start.Body.String())
	}
	jobID := start.Header().Get("X-Job-ID")

	// "After a restart": a new engine on the same file.
	second, secondRouter := d24Engine(t, "k", bp, "RequestRefund", "PayRefund")
	done := do(secondRouter, "POST", "/api/v1.0.0/refunds/signal/"+jobID+"?signal=decision", `{"approved": true}`, "203.0.113.9:1", key)
	if done.Code != 200 {
		t.Fatalf("signal on the second engine: %d %s", done.Code, done.Body.String())
	}
	st, err := second.StateStore.GetState(context.Background(), jobID)
	if err != nil || st.Status != models.StatusCompleted {
		t.Fatalf("state: %+v %v", st, err)
	}

	// Taken once: the first engine has nothing left to resume.
	late := do(firstRouter, "POST", "/api/v1.0.0/refunds/signal/"+jobID+"?signal=decision", `{}`, "203.0.113.9:1", key)
	if late.Code != 404 {
		t.Fatalf("late signal on the first engine: %d %s", late.Code, late.Body.String())
	}
}

// D38: a wait whose timeout passed while no engine ran times out soon after
// an engine on the store starts.
func TestAKeptWaitsTimeoutFiresAfterARestart(t *testing.T) {
	dbPath := filepath.Join(t.TempDir(), "jobs.sqlite")
	bp := keptBlueprint(dbPath, 1)
	key := map[string]string{"X-API-Key": "k"}
	first, firstRouter := d24Engine(t, "k", bp, "RequestRefund", "PayRefund")
	start := do(firstRouter, "POST", "/api/v1.0.0/refunds/execute", `{}`, "203.0.113.9:1", key)
	if start.Code != 202 {
		t.Fatalf("start: %d %s", start.Code, start.Body.String())
	}
	jobID := start.Header().Get("X-Job-ID")
	first.PipelineManager.StopTimers() // the process "ends"
	time.Sleep(1200 * time.Millisecond)

	second, _ := d24Engine(t, "k", bp, "RequestRefund", "PayRefund")
	var st *models.ExecutionState
	for i := 0; i < 100; i++ {
		st, _ = second.StateStore.GetState(context.Background(), jobID)
		if st != nil && st.Status != models.StatusAwaitingSignal {
			break
		}
		time.Sleep(100 * time.Millisecond)
	}
	if st == nil || st.Status != models.StatusCompleted {
		t.Fatalf("state after the restored timeout: %+v", st)
	}
	sig, _ := st.Data["signal"].(map[string]interface{})
	if sig["timed_out"] != true {
		t.Fatalf("signal: %+v", sig)
	}
}
