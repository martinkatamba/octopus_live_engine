package tests

import (
	"context"
	"encoding/json"
	"testing"
	"time"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

// A job started by POST /initiate records its route, method and client, as a
// declared route's job does, from start to finish.
func TestInitiateRecordsRouteMethodAndClient(t *testing.T) {
	engine := pkg.NewOctopusLiveEngine("")
	release := make(chan struct{})
	engine.RegisterActivity("Hello", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		<-release
		return map[string]interface{}{"hello": "world"}, nil
	})
	_ = engine.RegisterBlueprint(&models.WorkflowBlueprint{WorkflowName: "origin", Version: "1.0.0", Steps: []models.WorkflowStep{
		{ID: "hello", Activity: "Hello"},
	}})
	router := gin.New()
	engine.MountRoutes(router)

	const path = "/api/v1.0.0/origin/initiate"
	w := do(router, "POST", path, "{}", "127.0.0.1:50000", nil)
	// Accepted: the job runs on after the answer, and records 202 (D29).
	if w.Code != 202 {
		t.Fatalf("initiate: %d %s", w.Code, w.Body.String())
	}
	var body map[string]interface{}
	_ = json.Unmarshal(w.Body.Bytes(), &body)
	jobID, _ := body["job_id"].(string)

	check := func(when string) *models.ExecutionState {
		st, err := engine.GetExecutionState(context.Background(), jobID)
		if err != nil {
			t.Fatalf("%s: %v", when, err)
		}
		if st.Route != path || st.Method != "POST" || st.ClientHost != "127.0.0.1" {
			t.Fatalf("%s: route %q, method %q, client %q", when, st.Route, st.Method, st.ClientHost)
		}
		if st.StatusCode == nil || *st.StatusCode != 202 {
			t.Fatalf("%s: status_code %v, want 202", when, st.StatusCode)
		}
		return st
	}
	check("while running")
	close(release)
	waitUntil(t, "the run to finish", 3*time.Second, func() bool {
		st, err := engine.GetExecutionState(context.Background(), jobID)
		return err == nil && st.Status == models.StatusCompleted
	})
	check("when completed")

	// Started from code, a job has no route or method.
	st, err := engine.InitiateAsync(context.Background(), "origin", map[string]interface{}{})
	if err != nil {
		t.Fatal(err)
	}
	if st.Route != "" || st.Method != "" {
		t.Fatalf("from code: route %q, method %q", st.Route, st.Method)
	}
}
