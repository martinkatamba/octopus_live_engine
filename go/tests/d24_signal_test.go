package tests

// D24: waiting for a signal. The conformance cases 042-050 cover the paused
// answer, the lookup, a person's signal and the webhooks; these cover what
// they can't: roles and allow_self, who may look a job up, _signal_paths,
// the webhook routes' other answers, declared routes, and reading the long
// form from YAML.

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/services"
)

// d24Engine loads the YAML blueprint, registers activities that return
// {<name>: true}, and records a caller from X-Test-Sub and X-Test-Roles, as
// an auth middleware would.
func d24Engine(t *testing.T, apiKey, blueprint string, activities ...string) (*pkg.OctopusLiveEngine, *gin.Engine) {
	t.Helper()
	gin.SetMode(gin.TestMode)
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "bp.yaml"), []byte(blueprint), 0o600); err != nil {
		t.Fatal(err)
	}
	e := pkg.NewOctopusLiveEngine(apiKey)
	for _, name := range activities {
		name := name
		e.RegisterActivity(name, func(_ context.Context, _ map[string]interface{}) (map[string]interface{}, error) {
			return map[string]interface{}{strings.ToLower(name): true}, nil
		})
	}
	if err := e.LoadBlueprintsFromDirectory(dir); err != nil {
		t.Fatal(err)
	}
	e.Use(func(c *gin.Context) {
		if sub := c.GetHeader("X-Test-Sub"); sub != "" {
			c.Set("auth_claims", map[string]interface{}{"sub": sub})
			roles := []string{}
			if r := c.GetHeader("X-Test-Roles"); r != "" {
				roles = strings.Split(r, ",")
			}
			c.Set(services.CallerRoles, roles)
		}
		c.Next()
	})
	router := gin.New()
	e.MountRoutes(router)
	return e, router
}

const approvalBlueprint = `
workflow_name: expenses
version: "1.0.0"
steps:
  - id: request
    activity: RequestExpense
  - id: approve
    await_signal:
      name: manager_approval
      roles: [finance]
    timeout_seconds: 600
  - id: pay
    activity: PayExpense
`

func TestASignalWithRolesNeedsOneOfThem(t *testing.T) {
	engine, router := d24Engine(t, "k", approvalBlueprint, "RequestExpense", "PayExpense")
	key := map[string]string{"X-API-Key": "k"}

	start := do(router, "POST", "/api/v1.0.0/expenses/execute", `{}`, "203.0.113.9:1",
		map[string]string{"X-API-Key": "k", "X-Test-Sub": "alice"})
	if start.Code != 202 {
		t.Fatalf("start: %d %s", start.Code, start.Body.String())
	}
	paused := body(t, start)
	jobID := paused["job_id"].(string)
	if paused["expires_at"] == nil || start.Header().Get("Location") != paused["status_url"] {
		t.Fatalf("paused answer: %v %v", paused, start.Header())
	}
	// The job's output so far, as the core answers.
	if out, _ := paused["output"].(map[string]interface{}); out["requestexpense"] != true {
		t.Fatalf("output: %v", paused)
	}
	if strings.Contains(start.Body.String(), "/signal/") {
		t.Fatalf("the paused answer hands out a signal URL: %s", start.Body.String())
	}

	signal := "/api/v1.0.0/expenses/signal/" + jobID + "?signal=manager_approval"
	result := "/api/v1.0.0/expenses/result/" + jobID
	remote := "203.0.113.9:1"

	// The lookup: whoever started the job, the wait's roles, or the key.
	if w := do(router, "GET", result, "", remote, nil); w.Code != 401 {
		t.Fatalf("lookup by nobody: %d", w.Code)
	}
	if w := do(router, "GET", result, "", remote, map[string]string{"X-Test-Sub": "bob"}); w.Code != 403 {
		t.Fatalf("lookup by bob: %d", w.Code)
	}
	for _, who := range []map[string]string{{"X-Test-Sub": "alice"}, {"X-Test-Sub": "carol", "X-Test-Roles": "finance"}, key} {
		if w := do(router, "GET", result, "", remote, who); w.Code != 202 {
			t.Fatalf("lookup by %v: %d %s", who, w.Code, w.Body.String())
		}
	}

	// The signal: the wait has roles, so only they count, not the key.
	if w := do(router, "POST", signal, `{}`, remote, key); w.Code != 403 {
		t.Fatalf("signal with the key but no role: %d", w.Code)
	}
	if w := do(router, "POST", signal, `{}`, remote, map[string]string{"X-Test-Sub": "bob", "X-Test-Roles": "sales"}); w.Code != 403 {
		t.Fatalf("signal without the role: %d", w.Code)
	}
	// Self-approval is refused without allow_self.
	if w := do(router, "POST", signal, `{}`, remote, map[string]string{"X-Test-Sub": "alice", "X-Test-Roles": "finance"}); w.Code != 403 ||
		!strings.Contains(w.Body.String(), "allow_self") {
		t.Fatalf("self-approval: %d %s", w.Code, w.Body.String())
	}
	w := do(router, "POST", signal, `{"approved":true}`, remote, map[string]string{"X-Test-Sub": "carol", "X-Test-Roles": "finance"})
	if w.Code != 200 || body(t, w)["status"] != "COMPLETED" {
		t.Fatalf("signal by carol: %d %s", w.Code, w.Body.String())
	}
	st, _ := engine.GetExecutionState(context.Background(), jobID)
	sig := st.Data["signal"].(map[string]interface{})
	if by := sig["by"].(map[string]interface{}); by["sub"] != "carol" {
		t.Fatalf("signal.by: %v", sig)
	}
	if w := do(router, "GET", result, "", remote, key); w.Code != 200 || body(t, w)["payexpense"] != true {
		t.Fatalf("lookup after: %d %s", w.Code, w.Body.String())
	}
}

func TestAllowSelfLetsTheStarterSignal(t *testing.T) {
	bp := strings.Replace(approvalBlueprint, "roles: [finance]", "roles: [finance]\n      allow_self: true", 1)
	_, router := d24Engine(t, "k", bp, "RequestExpense", "PayExpense")
	alice := map[string]string{"X-API-Key": "k", "X-Test-Sub": "alice", "X-Test-Roles": "finance"}
	start := do(router, "POST", "/api/v1.0.0/expenses/execute", `{}`, "", alice)
	jobID := start.Header().Get("X-Job-ID")
	if w := do(router, "POST", "/api/v1.0.0/expenses/signal/"+jobID, `{}`, "", alice); w.Code != 200 {
		t.Fatalf("self-approval with allow_self: %d %s", w.Code, w.Body.String())
	}
}

const webhookBlueprint = `
workflow_name: shop
version: "1.0.0"
api:
  - route: /api/v1/shop/orders
    method: POST
    status_code: 201
    steps:
      - id: place
        activity: PlaceOrder
        is_output: true
      - id: wait_payment
        await_signal:
          name: payment_result
          source: webhook
          verify:
            api_key: {header: X-Webhook-Key, secret_env: D24_TEST_WEBHOOK_KEY}
        timeout_seconds: 60
      - id: ship
        activity: ShipOrder
`

func TestAWebhookWaitOnADeclaredRoute(t *testing.T) {
	t.Setenv("D24_TEST_WEBHOOK_KEY", "whk")
	engine, router := d24Engine(t, "", webhookBlueprint, "PlaceOrder", "ShipOrder")

	// The paused answer carries what the route returned before the wait.
	w := do(router, "POST", "/api/v1/shop/orders", `{"_signal_paths":{"x":"/evil"}}`, "127.0.0.1:1", nil)
	if w.Code != 202 {
		t.Fatalf("order: %d %s", w.Code, w.Body.String())
	}
	paused := body(t, w)
	if out, _ := paused["output"].(map[string]interface{}); out["placeorder"] != true || paused["waiting_for"] != "payment_result" {
		t.Fatalf("paused: %v", paused)
	}
	jobID := paused["job_id"].(string)

	// The job knows its own webhook URL; answers never show it.
	st, _ := engine.GetExecutionState(context.Background(), jobID)
	paths, _ := st.Data[services.SignalPaths].(map[string]interface{})
	own := "/api/v1.0.0/shop/webhook/payment_result/" + jobID
	if paths["payment_result"] != own || paths["x"] != nil {
		t.Fatalf("_signal_paths: %v", st.Data[services.SignalPaths])
	}
	if strings.Contains(w.Body.String(), "_signal_paths") {
		t.Fatalf("answer shows _signal_paths: %s", w.Body.String())
	}

	hook := map[string]string{"X-Webhook-Key": "whk"}
	for _, c := range []struct {
		path, body string
		hdr        map[string]string
		code       int
	}{
		{"/api/v1.0.0/shop/webhook/no_such_wait/" + jobID, `{}`, hook, 404},
		{"/api/v1.0.0/shop/webhook/payment_result", `{}`, hook, 404}, // no correlate: only the job's own URL
		// The tutorial's 35: a job's own URL for no job is built wrong.
		{"/api/v1.0.0/shop/webhook/payment_result/job_00000000-0000-0000-0000-000000000000", `{}`, hook, 404},
		{own, `{}`, map[string]string{"X-Webhook-Key": "wrong"}, 401},
		{own, `[1, 2]`, hook, 400},
		{own, `not json`, hook, 400},
	} {
		if w := do(router, "POST", c.path, c.body, "", c.hdr); w.Code != c.code {
			t.Fatalf("POST %s %s: %d, want %d (%s)", c.path, c.body, w.Code, c.code, w.Body.String())
		}
	}
	if w := do(router, "POST", own, `{"paid":true}`, "", hook); w.Code != 202 || body(t, w)["job_id"] != jobID {
		t.Fatalf("delivery: %d %s", w.Code, w.Body.String())
	}
	waitUntil(t, "the job to resume", 3*time.Second, func() bool {
		st, _ := engine.GetExecutionState(context.Background(), jobID)
		return st != nil && st.Status == models.StatusCompleted
	})
	// The lookup answers what the route would have: its output.
	if w := do(router, "GET", "/api/v1.0.0/shop/result/"+jobID, "", "127.0.0.1:1", nil); w.Code != 200 ||
		body(t, w)["placeorder"] != true {
		t.Fatalf("lookup: %d %s", w.Code, w.Body.String())
	}
	if w := do(router, "POST", "/api/v1.0.0/shop/webhook/payment_result/"+jobID, `{}`, "", hook); w.Code != 200 ||
		body(t, w)["status"] != "already_received" {
		t.Fatalf("second delivery: %d %s", w.Code, w.Body.String())
	}
}

func TestAnUnsetWebhookSecretRefusesEverything(t *testing.T) {
	_ = os.Unsetenv("D24_TEST_WEBHOOK_KEY")
	_, router := d24Engine(t, "", webhookBlueprint, "PlaceOrder", "ShipOrder")
	w := do(router, "POST", "/api/v1/shop/orders", `{}`, "127.0.0.1:1", nil)
	jobID := w.Header().Get("X-Job-ID")
	if w := do(router, "POST", "/api/v1.0.0/shop/webhook/payment_result/"+jobID, `{}`, "", map[string]string{"X-Webhook-Key": ""}); w.Code != 401 {
		t.Fatalf("empty key with the secret unset: %d", w.Code)
	}
}

func TestTheLongFormIsCheckedAtLoad(t *testing.T) {
	load := func(wait string) error {
		dir := t.TempDir()
		bp := "workflow_name: w\nversion: \"1.0.0\"\nsteps:\n  - id: wait\n" + wait + "\n  - id: after\n    activity: A\n"
		if err := os.WriteFile(filepath.Join(dir, "bp.yaml"), []byte(bp), 0o600); err != nil {
			t.Fatal(err)
		}
		return pkg.NewOctopusLiveEngine("").LoadBlueprintsFromDirectory(dir)
	}
	verify := "verify: {api_key: {header: K, secret_env: E}}"
	for _, ok := range []string{
		"    await_signal: {name: a}",
		"    human_step: {name: a, roles: [finance], allow_self: true}",
		"    await_signal: {name: a, source: webhook, " + verify + ", correlate: {body: ref}}",
	} {
		if err := load(ok); err != nil {
			t.Errorf("%s: %v", ok, err)
		}
	}
	for wait, says := range map[string]string{
		"    await_signal: {name: a, sorce: human}":                                               `unknown key "sorce"`,
		"    await_signal: {source: human}":                                                       "needs a name",
		"    await_signal: {name: a, source: email}":                                              "source must be",
		"    await_signal: {name: a, source: webhook}":                                            "needs verify",
		"    await_signal: {name: a, events: [x]}":                                                "events is only for a webhook wait",
		"    await_signal: {name: a, roles: finance}":                                             "roles must be a list",
		"    await_signal: {name: a, allow_self: yes please}":                                     "allow_self must be",
		"    await_signal: {name: a, source: webhook, roles: [r], " + verify + "}":                "roles is only for a person's wait",
		"    await_signal: {name: a, source: webhook, verify: {md5: {header: K, secret_env: E}}}": `unknown key "md5" in verify`,
		"    await_signal: {name: a, source: webhook, verify: {api_key: {header: K}}}":            "verify.api_key needs secret_env",
		"    await_signal: [a]":                                                                   "takes a signal name",
		"    human_step: {name: a, sorce: human}":                                                 "human_step: unknown key",
		"    await_signal: a\n    then_steps: [{id: b, activity: B}]":                             "can't have then_steps",
		"    await_signal: {name: a}\n    conditions: {match: all, conditions: []}":               "can't have conditions",
		"    await_signal: a\n    async: true":                                                    "can't be async",
	} {
		err := load(wait)
		if err == nil || !strings.Contains(err.Error(), says) {
			t.Errorf("%s: got %v, want %q", wait, err, says)
		}
	}
}

func TestTwoWebhookWaitsCantShareAName(t *testing.T) {
	wait := func(header string) string {
		return "{id: w, await_signal: {name: paid, source: webhook, verify: {api_key: {header: " + header + ", secret_env: E}}}}"
	}
	load := func(other string) error {
		dir := t.TempDir()
		bp := "workflow_name: w\nversion: \"1.0.0\"\nsteps:\n  - id: pick\n    condition: {rule: \"x > 1\"}\n" +
			"    then_steps: [" + wait("K") + "]\n    else_steps: [" + other + "]\n"
		if err := os.WriteFile(filepath.Join(dir, "bp.yaml"), []byte(bp), 0o600); err != nil {
			t.Fatal(err)
		}
		return pkg.NewOctopusLiveEngine("").LoadBlueprintsFromDirectory(dir)
	}
	if err := load(wait("K")); err != nil {
		t.Fatalf("the same wait in two branches: %v", err)
	}
	if err := load(wait("OTHER")); err == nil || !strings.Contains(err.Error(), "must name one wait") {
		t.Fatalf("two waits named paid: %v", err)
	}
}

// Durable suspension stores keep the wait as JSON.
func TestASuspensionKeepsItsWaitAsJSON(t *testing.T) {
	at := "2026-12-21T10:00:00Z"
	in := models.Suspension{
		JobID: "j", Wait: models.SignalWait{Name: "paid", Source: "webhook", Correlate: &models.SignalCorrelate{Body: "ref", JobField: "order_id"},
			Verify: &models.SignalVerify{Kind: models.VerifyHmacSha256, Header: "X-Sig", SecretEnv: "S"}},
		Correlation: "o-1", ExpiresAt: &at,
		Steps: []models.WorkflowStep{{ID: "later", SignalWait: &models.SignalWait{Name: "again", Roles: []string{"r"}}}},
	}
	raw, err := json.Marshal(in)
	if err != nil {
		t.Fatal(err)
	}
	var out models.Suspension
	if err := json.Unmarshal(raw, &out); err != nil {
		t.Fatal(err)
	}
	if !out.Wait.Equal(&in.Wait) || out.Correlation != "o-1" || *out.ExpiresAt != at || out.Steps[0].Wait().Roles[0] != "r" {
		t.Fatalf("round trip: %s", raw)
	}
}
