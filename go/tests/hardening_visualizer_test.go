package tests

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"testing"

	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

// A false condition without else skips straight to the next step; the diagram
// must show that path (it used to draw only the TRUE edge, so the executed
// path looked broken), and conditions show as evaluated.
func TestDiagramShowsSkippedBranch(t *testing.T) {
	ctx := context.Background()
	e := pkg.NewOctopusLiveEngine("")
	noop := func(context.Context, map[string]interface{}) (map[string]interface{}, error) {
		return map[string]interface{}{"handled": true}, nil
	}
	e.RegisterActivity("Find", noop)
	e.RegisterActivity("Check", noop)
	e.RegisterActivity("Respond", noop)
	if err := e.RegisterBlueprint(&models.WorkflowBlueprint{WorkflowName: "cb", Version: "1.0.0", Steps: []models.WorkflowStep{
		{ID: "find", Activity: "Find"},
		{ID: "check_here", Condition: &models.StepCondition{Variable: "handled", Operator: "!=", Value: true},
			ThenSteps: []models.WorkflowStep{{ID: "check", Activity: "Check"}}},
		{ID: "respond", Activity: "Respond"},
	}}); err != nil {
		t.Fatal(err)
	}
	st, err := e.ExecuteSync(ctx, "cb", nil)
	if err != nil {
		t.Fatal(err)
	}
	jobID := st.JobID
	d, err := e.VisualizerService.CompileX6Diagram(ctx, "cb", &jobID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	var skip, toCheck map[string]interface{}
	for _, edge := range d["edges"].([]map[string]interface{}) {
		switch {
		case edge["source"] == "node__check_here" && edge["target"] == "node__respond":
			skip = edge
		case edge["source"] == "node__check_here" && strings.HasSuffix(edge["target"].(string), "__check"):
			toCheck = edge
		}
	}
	if skip == nil {
		t.Fatal("no edge from the false condition to the next step")
	}
	b, _ := json.Marshal(skip)
	if !strings.Contains(string(b), "FALSE (Skip)") || !strings.Contains(string(b), `"stroke":"#10b981"`) {
		t.Fatalf("skip edge not labelled/highlighted as taken: %s", b)
	}
	b, _ = json.Marshal(toCheck)
	if strings.Contains(string(b), `"stroke":"#10b981"`) {
		t.Fatalf("untaken TRUE edge highlighted: %s", b)
	}
	for _, n := range d["nodes"].([]map[string]interface{}) {
		if n["id"] == "node__check_here" {
			b, _ := json.Marshal(n)
			if !strings.Contains(string(b), `"executed":true`) {
				t.Fatalf("condition not shown as evaluated: %s", b)
			}
		}
	}
}

// await_signal waits for a system event (e.g. a payment callback) and must not
// be drawn as a human approval; human_step is the step a person decides.
func TestDiagramTellsSignalWaitsFromHumanSteps(t *testing.T) {
	ctx := context.Background()
	e := pkg.NewOctopusLiveEngine("")
	if err := e.RegisterBlueprint(&models.WorkflowBlueprint{WorkflowName: "waits", Version: "1.0.0", Steps: []models.WorkflowStep{
		{ID: "wait_for_payment", AwaitSignal: "payment_result", TimeoutSeconds: 200},
		{ID: "manager_ok", HumanStep: "approval"},
	}}); err != nil {
		t.Fatal(err)
	}
	d, err := e.VisualizerService.CompileX6Diagram(ctx, "waits", nil, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	types := map[string]interface{}{}
	for _, n := range d["nodes"].([]map[string]interface{}) {
		if data, ok := n["data"].(map[string]interface{}); ok {
			types[n["id"].(string)] = data["type"]
		}
	}
	if types["node__wait_for_payment"] != "signal" || types["node__manager_ok"] != "human" {
		t.Fatalf("node types: %v", types)
	}
}

// Two steps share an activity on different branches: only the one that ran
// is shown as executed (status used to be matched by activity name too).
func TestDiagramDoesNotMatchStepsByActivityName(t *testing.T) {
	ctx := context.Background()
	e := pkg.NewOctopusLiveEngine("")
	e.RegisterActivity("Check", func(context.Context, map[string]interface{}) (map[string]interface{}, error) {
		return map[string]interface{}{"nothing_due": false}, nil
	})
	e.RegisterActivity("Redirect", func(context.Context, map[string]interface{}) (map[string]interface{}, error) {
		return map[string]interface{}{"redirected": true}, nil
	})
	if err := e.RegisterBlueprint(&models.WorkflowBlueprint{WorkflowName: "pay", Version: "1.0.0", Steps: []models.WorkflowStep{
		{ID: "check", Activity: "Check"},
		{ID: "anything_to_pay", Condition: &models.StepCondition{Variable: "nothing_due", Operator: "==", Value: true},
			ThenSteps: []models.WorkflowStep{{ID: "show_included_order", Activity: "Redirect"}},
			ElseSteps: []models.WorkflowStep{{ID: "go_to_order", Activity: "Redirect"}}},
	}}); err != nil {
		t.Fatal(err)
	}
	st, err := e.ExecuteSync(ctx, "pay", nil)
	if err != nil {
		t.Fatal(err)
	}
	jobID := st.JobID
	d, err := e.VisualizerService.CompileX6Diagram(ctx, "pay", &jobID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	executed := map[string]bool{}
	for _, n := range d["nodes"].([]map[string]interface{}) {
		if data, ok := n["data"].(map[string]interface{}); ok {
			if id, _ := data["step_id"].(string); id != "" {
				executed[id], _ = data["executed"].(bool)
			}
		}
	}
	if !executed["go_to_order"] || executed["show_included_order"] {
		t.Fatalf("executed: %v", executed)
	}
}

// An open job brings what the visualizer's exports need: when it ran, its
// code and each trace's timing in the order recorded; no payloads or
// errors. (Go records no trace for a compensation, so it has no timing.)
// A blueprint has no job.
func TestDiagramBringsTheJobsTimingsForExports(t *testing.T) {
	ctx := context.Background()
	e := pkg.NewOctopusLiveEngine("")
	e.RegisterActivity("Reserve", func(context.Context, map[string]interface{}) (map[string]interface{}, error) {
		return map[string]interface{}{"card": "4111"}, nil
	})
	e.RegisterActivity("Release", func(context.Context, map[string]interface{}) (map[string]interface{}, error) {
		return map[string]interface{}{}, nil
	})
	e.RegisterActivity("Charge", func(context.Context, map[string]interface{}) (map[string]interface{}, error) {
		return nil, errors.New("declined")
	})
	if err := e.RegisterBlueprint(&models.WorkflowBlueprint{WorkflowName: "pay", Version: "1.0.0", Steps: []models.WorkflowStep{
		{ID: "reserve", Activity: "Reserve", Compensation: "Release"},
		{ID: "charge", Activity: "Charge"},
	}}); err != nil {
		t.Fatal(err)
	}
	st, _ := e.ExecuteSync(ctx, "pay", map[string]interface{}{})
	if st == nil || st.Status != models.StatusRolledBack {
		t.Fatalf("want a rolled back job, got %+v", st)
	}
	jobID := st.JobID
	d, err := e.VisualizerService.CompileX6Diagram(ctx, "pay", &jobID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	job, ok := d["job"].(map[string]interface{})
	if !ok {
		t.Fatalf("no job in the diagram: %v", d["job"])
	}
	if job["job_id"] != jobID || job["status"] != "ROLLED_BACK" || job["started_at"] == "" {
		t.Fatalf("job: %v", job)
	}
	var ids []string
	for _, tm := range job["timings"].([]map[string]interface{}) {
		ids = append(ids, tm["step_id"].(string))
		if len(tm) != 5 {
			t.Fatalf("a timing has more than timings: %v", tm)
		}
		if _, ok := tm["duration_ms"].(float64); !ok {
			t.Fatalf("no duration: %v", tm)
		}
	}
	// The compensation's trace comes after the steps', as on the core (D34).
	if strings.Join(ids, ",") != "reserve,charge,reserve.compensation" {
		t.Fatalf("timings in the wrong order: %v", ids)
	}
	b, _ := json.Marshal(job)
	if strings.Contains(string(b), "4111") || strings.Contains(string(b), "declined") {
		t.Fatalf("the job brings payloads or errors: %s", b)
	}

	bare, err := e.VisualizerService.CompileX6Diagram(ctx, "pay", nil, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	if _, ok := bare["job"]; ok {
		t.Fatal("a blueprint has a job")
	}
}
