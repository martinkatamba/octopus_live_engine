package tests

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

// D29: a settle step's status_code is what a declared route answers, a 204
// goes out with no body, and the job lists report the code each job was
// answered with and the step that settled it.

const ordersBlueprint = `workflow_name: orders
version: "1.0.0"
api:
  - route: /api/v1/orders
    method: POST
    status_code: 201
    steps:
      - id: check_total
        condition:
          field: total
          operator: less_than_or_equal
          value: 0
          then_steps:
            - id: mark
              activity: Mark
              is_output: true
            - id: finish_zero_order
              settle: true
              status_code: 200
      - id: charge
        activity: Charge
        is_output: true
  - route: /api/v1/orders/cancel
    method: POST
    steps:
      - id: cancel
        activity: Mark
      - id: cancelled
        settle: true
        status_code: 204
  - route: /api/v1/orders/fail
    method: POST
    steps:
      - id: explode
        activity: Explode
  - route: /api/v1/orders/wait
    method: POST
    status_code: 201
    steps:
      - id: approval
        await_signal: approve
      - id: after
        activity: Mark
`

func loadYAML(t *testing.T, engine *pkg.OctopusLiveEngine, text string) error {
	t.Helper()
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "bp.yaml"), []byte(text), 0o644); err != nil {
		t.Fatal(err)
	}
	return engine.LoadBlueprintsFromDirectory(dir)
}

func ordersRouter(t *testing.T) (*pkg.OctopusLiveEngine, *gin.Engine) {
	t.Helper()
	engine := pkg.NewOctopusLiveEngine("")
	engine.RegisterActivity("Mark", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		return map[string]interface{}{"marked": true}, nil
	})
	engine.RegisterActivity("Charge", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		return map[string]interface{}{"charged": true}, nil
	})
	engine.RegisterActivity("Explode", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		return nil, errors.New("boom")
	})
	if err := loadYAML(t, engine, ordersBlueprint); err != nil {
		t.Fatal(err)
	}
	router := gin.New()
	engine.MountRoutes(router)
	return engine, router
}

// listed is the job's item in every job list; they must agree.
func listed(t *testing.T, router *gin.Engine, jobID string) map[string]interface{} {
	t.Helper()
	var found []map[string]interface{}
	for _, path := range []string{"/api/jobs", "/api/visualizer/jobs", "/api/v1.0.0/orders/jobs"} {
		w := do(router, "GET", path, "", "127.0.0.1:50000", nil)
		if w.Code != 200 {
			t.Fatalf("%s: %d %s", path, w.Code, w.Body.String())
		}
		var items []map[string]interface{}
		if err := json.Unmarshal(w.Body.Bytes(), &items); err != nil {
			t.Fatalf("%s: %v", path, err)
		}
		var item map[string]interface{}
		for _, i := range items {
			if i["job_id"] == jobID {
				item = i
			}
		}
		if item == nil {
			t.Fatalf("%s doesn't list %s", path, jobID)
		}
		found = append(found, item)
	}
	a, _ := json.Marshal(found[0])
	for _, other := range found[1:] {
		if b, _ := json.Marshal(other); string(a) != string(b) {
			t.Fatalf("job lists disagree:\n%s\n%s", a, b)
		}
	}
	return found[0]
}

func TestASettledOrderAnswersWithTheSettleCodeAndIsListedSo(t *testing.T) {
	engine, router := ordersRouter(t)

	w := do(router, "POST", "/api/v1/orders", `{"total":0}`, "127.0.0.1:50000", nil)
	if w.Code != 200 || !strings.Contains(w.Body.String(), `"marked":true`) {
		t.Fatalf("settled: %d %s", w.Code, w.Body.String())
	}
	jobID := w.Header().Get("X-Job-ID")
	item := listed(t, router, jobID)
	if item["status_code"] != 200.0 || item["status"] != "COMPLETED" || item["settled_by"] != "finish_zero_order" {
		t.Fatalf("settled item: %v", item)
	}
	st, _ := engine.GetExecutionState(context.Background(), jobID)
	settle := st.Traces[len(st.Traces)-1]
	if settle.ActivityName != models.SettleActivity || settle.OutputPayload["status_code"] == nil {
		t.Fatalf("settle trace: %+v", settle)
	}

	// A repeated job id answers with the code the first request got.
	w = do(router, "POST", "/api/v1/orders", `{"total":0,"job_id":"`+jobID+`"}`, "127.0.0.1:50000", nil)
	if w.Code != 200 {
		t.Fatalf("repeated: %d %s", w.Code, w.Body.String())
	}

	// A placed order: the route's 201, listed as 201 rather than 200.
	w = do(router, "POST", "/api/v1/orders", `{"total":10}`, "127.0.0.1:50000", nil)
	if w.Code != 201 {
		t.Fatalf("placed: %d %s", w.Code, w.Body.String())
	}
	item = listed(t, router, w.Header().Get("X-Job-ID"))
	if item["status_code"] != 201.0 || item["settled_by"] != nil {
		t.Fatalf("placed item: %v", item)
	}

	// ?raw=1 answers with the same code.
	if w = do(router, "POST", "/api/v1/orders?raw=1", `{"total":0}`, "127.0.0.1:50000", nil); w.Code != 200 {
		t.Fatalf("raw: %d %s", w.Code, w.Body.String())
	}
}

func TestA204SettleAnswersWithNoBody(t *testing.T) {
	_, router := ordersRouter(t)
	w := do(router, "POST", "/api/v1/orders/cancel", `{}`, "127.0.0.1:50000", nil)
	if w.Code != 204 || w.Body.Len() != 0 || w.Header().Get("Content-Type") != "" {
		t.Fatalf("cancel: %d %q %v", w.Code, w.Body.String(), w.Header())
	}
	item := listed(t, router, w.Header().Get("X-Job-ID"))
	if item["status_code"] != 204.0 || item["settled_by"] != "cancelled" {
		t.Fatalf("cancel item: %v", item)
	}
}

func TestAFailedJobIsListedWithTheCodeItWasAnsweredWith(t *testing.T) {
	_, router := ordersRouter(t)
	w := do(router, "POST", "/api/v1/orders/fail", `{}`, "127.0.0.1:50000", nil)
	if w.Code != 500 {
		t.Fatalf("fail: %d %s", w.Code, w.Body.String())
	}
	item := listed(t, router, w.Header().Get("X-Job-ID"))
	if item["status_code"] != 500.0 || item["status"] != "FAILED" {
		t.Fatalf("failed item: %v", item)
	}
}

// A job that waited for a signal keeps the code its request got: 202, the
// paused answer (D24).
func TestAJobThatWaitedForASignalKeepsItsCode(t *testing.T) {
	engine, router := ordersRouter(t)
	w := do(router, "POST", "/api/v1/orders/wait", `{}`, "127.0.0.1:50000", nil)
	if w.Code != 202 {
		t.Fatalf("wait: %d %s", w.Code, w.Body.String())
	}
	jobID := w.Header().Get("X-Job-ID")
	if item := listed(t, router, jobID); item["status_code"] != 202.0 || item["status"] != "AWAITING_SIGNAL" {
		t.Fatalf("waiting item: %v", item)
	}
	if _, err := engine.Signal(context.Background(), jobID, "approve", nil, nil); err != nil {
		t.Fatal(err)
	}
	waitUntil(t, "the resumed run to finish", 3*time.Second, func() bool {
		st, err := engine.GetExecutionState(context.Background(), jobID)
		return err == nil && st.Status == models.StatusCompleted
	})
	if item := listed(t, router, jobID); item["status_code"] != 202.0 {
		t.Fatalf("resumed item: %v", item)
	}
}

func TestAJobStartedFromCodeHasNoCode(t *testing.T) {
	engine, _ := ordersRouter(t)
	st, err := engine.ExecuteSync(context.Background(), "orders", map[string]interface{}{"total": 10})
	if err != nil || st.StatusCode != nil {
		t.Fatalf("from code: %v %v", err, st.StatusCode)
	}
}

func TestSettleCodesAndSettleConditionsAreCheckedAtLoad(t *testing.T) {
	cases := map[string]string{
		"200 to 299":                          "      - id: stop\n        settle: true\n        status_code: 404\n",
		"only for a settle, terminate or compensate step": "      - id: stop\n        activity: Mark\n        status_code: 201\n",
		"can't have condition":                "      - id: stop\n        settle: true\n        condition:\n          field: total\n          operator: equals\n          value: 0\n",
	}
	for want, step := range cases {
		engine := pkg.NewOctopusLiveEngine("")
		bp := "workflow_name: bad\nversion: \"1.0.0\"\napi:\n  - route: /api/v1/bad\n    method: POST\n    steps:\n" + step
		err := loadYAML(t, engine, bp)
		if err == nil || !strings.Contains(err.Error(), want) || !strings.Contains(err.Error(), `"stop"`) {
			t.Fatalf("want %q, got %v", want, err)
		}
	}
}
