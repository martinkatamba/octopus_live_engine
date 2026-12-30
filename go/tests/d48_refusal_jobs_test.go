package tests

import (
	"context"
	"strings"
	"testing"

	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

// D48: a request a middleware refuses is a job of its own, job-mw-..., with
// the guard's error and code, listed with the other jobs. The answer carries
// its ID, and the audit listed first records it.
func TestD48ARefusalIsAJobOfItsOwn(t *testing.T) {
	var engine *pkg.OctopusLiveEngine
	app := newD30App(t, d30Blueprint("", ""), func(e *pkg.OctopusLiveEngine) { engine = e })

	w := app.call("POST", "/api/v1/checkout/orders", nil)
	if w.Code != 401 {
		t.Fatalf("got %d: %s", w.Code, w.Body.String())
	}
	jobID := w.Header().Get("X-Job-ID")
	if !strings.HasPrefix(jobID, "job-mw-") {
		t.Fatalf("X-Job-ID %q", jobID)
	}
	if audit := app.lastAudit(t); audit["job_id"] != jobID || audit["status_code"] != 401 {
		t.Fatalf("the audit recorded %v, want job_id %s and 401", audit, jobID)
	}

	job, err := engine.StateStore.GetState(context.Background(), jobID)
	if err != nil || job == nil {
		t.Fatalf("no job %s: %v", jobID, err)
	}
	if job.Status != models.StatusFailed || job.WorkflowName != "checkout" ||
		job.Route != "/api/v1/checkout/orders" || job.Method != "POST" {
		t.Fatalf("job %+v", job)
	}
	if job.ErrorCode == nil || *job.ErrorCode != 401 || job.ErrorType == nil || *job.ErrorType != "UserNotAuthenticated" {
		t.Fatalf("job error %v %v", job.ErrorCode, job.ErrorType)
	}
	if len(job.Traces) != 1 || job.Traces[0].StepID != "ingress_guards" ||
		job.Traces[0].ActivityName != "BearerAuthAndClaimsMiddleware" {
		t.Fatalf("job traces %+v", job.Traces)
	}
	jobs, _ := engine.StateStore.ListStates(context.Background(), "checkout", 100)
	if len(jobs) != 1 {
		t.Fatalf("listed %d jobs, want the refusal", len(jobs))
	}

	// Each refusal is a job of its own; a request let through is the
	// route's job, as before.
	if again := app.call("POST", "/api/v1/checkout/orders", nil); again.Header().Get("X-Job-ID") == jobID {
		t.Fatal("two refusals shared a job")
	}
	ok := app.call("POST", "/api/v1/checkout/orders", map[string]string{
		"X-API-Key":     "k-91be42",
		"Authorization": d30Token(t, map[string]interface{}{"sub": "u-1"}),
	})
	if ok.Code != 200 || strings.HasPrefix(ok.Header().Get("X-Job-ID"), "job-mw-") {
		t.Fatalf("let through: %d %s", ok.Code, ok.Header().Get("X-Job-ID"))
	}
}
