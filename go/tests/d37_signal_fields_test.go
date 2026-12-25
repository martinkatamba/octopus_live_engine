package tests

import (
	"context"
	"strings"
	"testing"

	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

const fieldsBlueprint = `
workflow_name: refunds
version: "1.0.0"
steps:
  - id: request
    activity: RequestRefund
  - id: decide
    await_signal:
      name: decision
      roles: [staff]
      fields:
        approved: boolean
        note: string?
        level: {type: string, required: false, enum: [low, high]}
    timeout_seconds: 600
  - id: refund
    activity: PayRefund
`

// D37, the tutorial's 33: a signal whose data doesn't fit the wait's fields
// answers 422 and leaves the job waiting; a misspelled field is refused, not
// read as missing. The roles are checked first, so a caller without one
// never learns the fields.
func TestASignalThatDoesntFitTheWaitsFieldsLeavesTheJobWaiting(t *testing.T) {
	engine, router := d24Engine(t, "k", fieldsBlueprint, "RequestRefund", "PayRefund")
	start := do(router, "POST", "/api/v1.0.0/refunds/execute", `{}`, "203.0.113.9:1", map[string]string{"X-API-Key": "k"})
	if start.Code != 202 {
		t.Fatalf("start: %d %s", start.Code, start.Body.String())
	}
	jobID := body(t, start)["job_id"].(string)
	signal := "/api/v1.0.0/refunds/signal/" + jobID + "?signal=decision"
	staff := map[string]string{"X-Test-Sub": "sam", "X-Test-Roles": "staff"}

	if w := do(router, "POST", signal, `{"aproved":true}`, "", map[string]string{"X-Test-Sub": "bob", "X-Test-Roles": "sales"}); w.Code != 403 {
		t.Fatalf("no role: %d %s", w.Code, w.Body.String())
	}
	for _, c := range []struct{ body, says string }{
		{`{"aproved":true}`, "approved is missing"},
		{`{"aproved":true}`, "aproved is not a field of this signal (fields: approved, level, note)"},
		{`{"approved":"yes"}`, "approved must be a boolean"},
		{`{"approved":true,"level":"urgent"}`, `level must be one of`},
	} {
		w := do(router, "POST", signal, c.body, "", staff)
		if w.Code != 422 || !strings.Contains(w.Body.String(), c.says) {
			t.Fatalf("%s: %d %s", c.body, w.Code, w.Body.String())
		}
		b := body(t, w)
		if b["error"] != "SignalDataInvalid" || b["status"] != "AWAITING_SIGNAL" || b["job_id"] != jobID {
			t.Fatalf("%s: %v", c.body, b)
		}
	}
	if st, _ := engine.GetExecutionState(context.Background(), jobID); st.Status != models.StatusAwaitingSignal {
		t.Fatalf("status after refusals: %s", st.Status)
	}
	if w := do(router, "POST", signal, `{"approved":true,"level":"high"}`, "", staff); w.Code != 200 || body(t, w)["status"] != "COMPLETED" {
		t.Fatalf("good signal: %d %s", w.Code, w.Body.String())
	}
}

func TestSignalFieldsAreCheckedAtLoad(t *testing.T) {
	for _, c := range []struct{ wait, says string }{
		{"{name: a, fields: {x: bool}}", `unknown type "bool"`},
		{"{name: a, fields: {x: {type: string, max: 3}}}", `unknown key "max"`},
		{"{name: a, fields: {x: {type: boolean, enum: [\"yes\"]}}}", `enum value "yes" isn't a boolean`},
		{"{name: a, fields: {}}", "at least one field"},
		{"{name: a, source: webhook, verify: {api_key: {header: X-K, secret_env: K}}, fields: {x: string}}", "fields is only for a person's wait"},
	} {
		e := pkg.NewOctopusLiveEngine("")
		err := loadYAML(t, e, "workflow_name: w\nversion: \"1.0.0\"\nsteps:\n  - id: s\n    await_signal: "+c.wait+"\n")
		if err == nil || !strings.Contains(err.Error(), c.says) {
			t.Fatalf("%s: %v", c.wait, err)
		}
	}
}
