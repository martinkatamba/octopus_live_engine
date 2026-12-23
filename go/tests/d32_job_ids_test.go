package tests

import (
	"context"
	"errors"
	"net/http"
	"strings"
	"testing"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/adapters/outbound"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/services"
)

// D32: a job ID comes from X-Job-ID or the body's job_id only.
func TestJobIDsComeOnlyFromXJobIDOrTheBody(t *testing.T) {
	r := newSecurityEngine(t, "", models.EngineOptions{AllowClientJobIDs: true})
	echo := "/api/v1.0.0/acct/echo"

	if w := do(r, "POST", echo, `{"value":"a","job_id":"body-1"}`, "", nil); w.Header().Get("X-Job-ID") != "body-1" {
		t.Errorf("body job_id not used: %q", w.Header().Get("X-Job-ID"))
	}
	for _, header := range []string{"X-Request-ID", "X-Correlation-ID"} {
		w := do(r, "POST", echo, `{"value":"a"}`, "", map[string]string{header: "trace-1"})
		if w.Code != http.StatusOK || w.Header().Get("X-Job-ID") == "trace-1" {
			t.Errorf("%s named the job: %d %q", header, w.Code, w.Header().Get("X-Job-ID"))
		}
	}
	if w := do(r, "POST", echo+"?job_id=query-1", `{"value":"a"}`, "", nil); w.Code != http.StatusOK || w.Header().Get("X-Job-ID") == "query-1" {
		t.Errorf("?job_id= named the job: %d %q", w.Code, w.Header().Get("X-Job-ID"))
	}
	if w := do(r, "POST", "/api/v1.0.0/acct/initiate", `{"value":"a"}`, "", map[string]string{"X-Request-ID": "trace-2"}); w.Header().Get("X-Job-ID") == "trace-2" {
		t.Error("X-Request-ID named an initiated job")
	}
}

// D32: a repeat replays only the same request; a changed one is 422, another
// route's job 409, with nothing of the stored job.
func TestARepeatedJobIDReplaysOnlyTheSameRequest(t *testing.T) {
	r := newSecurityEngine(t, "", models.EngineOptions{AllowClientJobIDs: true})
	echo := "/api/v1.0.0/acct/echo"
	id := map[string]string{"X-Job-ID": "order-7"}

	if w := do(r, "POST", echo, `{"value":"ada"}`, "", id); w.Code != http.StatusOK {
		t.Fatalf("first: %d %s", w.Code, w.Body.String())
	}
	if w := do(r, "POST", echo, `{"value":"ada"}`, "", id); w.Code != http.StatusOK || !strings.Contains(w.Body.String(), "ada") {
		t.Fatalf("replay: %d %s", w.Code, w.Body.String())
	}

	changed := do(r, "POST", echo, `{"value":"bob"}`, "", id)
	if changed.Code != http.StatusUnprocessableEntity {
		t.Fatalf("changed body: %d %s", changed.Code, changed.Body.String())
	}
	b := body(t, changed)
	if b["error"] != "JobIdReused" || b["status"] != nil || b["job_id"] != "order-7" ||
		strings.Contains(changed.Body.String(), "ada") || changed.Header().Get("X-Execution-Status") != "" {
		t.Fatalf("refusal: %v %v", b, changed.Header())
	}

	if w := do(r, "GET", "/api/v1.0.0/acct/me", "", "", id); w.Code != http.StatusConflict || !strings.Contains(w.Body.String(), "JobIdInUse") {
		t.Fatalf("another route: %d %s", w.Code, w.Body.String())
	}
	initiated := do(r, "POST", "/api/v1.0.0/acct/initiate", `{"value":"ada"}`, "", id)
	if initiated.Code != http.StatusConflict || !strings.Contains(initiated.Body.String(), "JobIdInUse") ||
		strings.Contains(initiated.Body.String(), "ada") || initiated.Header().Get("X-Job-ID") != "order-7" {
		t.Fatalf("initiate: %d %s", initiated.Code, initiated.Body.String())
	}

}

// D32: the same request from another caller is refused, with nothing of the job.
func TestAnotherCallersJobIDIsInUse(t *testing.T) {
	asCaller := func(c *gin.Context) {
		if sub := c.GetHeader("X-Test-Sub"); sub != "" {
			c.Set("auth_claims", map[string]interface{}{"sub": sub})
		}
		c.Next()
	}
	r := newSecurityEngine(t, "", models.EngineOptions{AllowClientJobIDs: true}, asCaller)
	echo := "/api/v1.0.0/acct/echo"
	if w := do(r, "POST", echo, `{"value":"ada"}`, "", map[string]string{"X-Job-ID": "o-9", "X-Test-Sub": "alice"}); w.Code != http.StatusOK {
		t.Fatalf("alice: %d %s", w.Code, w.Body.String())
	}
	w := do(r, "POST", echo, `{"value":"ada"}`, "", map[string]string{"X-Job-ID": "o-9", "X-Test-Sub": "bob"})
	if w.Code != http.StatusConflict || !strings.Contains(w.Body.String(), "JobIdInUse") || strings.Contains(w.Body.String(), "ada") {
		t.Fatalf("bob: %d %s", w.Code, w.Body.String())
	}
	if w := do(r, "POST", echo, `{"value":"ada"}`, "", map[string]string{"X-Job-ID": "o-9", "X-Test-Sub": "alice"}); w.Code != http.StatusOK {
		t.Fatalf("alice again: %d %s", w.Code, w.Body.String())
	}
}

// D32 answer 3: a failed job's repeat replays its failure.
func TestAFailedJobReplaysItsFailure(t *testing.T) {
	r := newSecurityEngine(t, "", models.EngineOptions{AllowClientJobIDs: true})
	id := map[string]string{"X-Job-ID": "boom-1"}
	first := do(r, "POST", "/api/v1.0.0/acct/fail", `{}`, "", id)
	again := do(r, "POST", "/api/v1.0.0/acct/fail", `{}`, "", id)
	if first.Code != http.StatusInternalServerError || again.Code != first.Code || again.Body.String() != first.Body.String() {
		t.Fatalf("replayed failure: %d %s / %d %s", first.Code, first.Body.String(), again.Code, again.Body.String())
	}
}

func ordersEngine(t *testing.T, store *outbound.InMemoryStateStore, runs *int) *pkg.OctopusLiveEngine {
	t.Helper()
	e := pkg.NewOctopusLiveEngine("")
	e.SetStateStore(store)
	e.RegisterActivity("Place", func(_ context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		*runs++
		if in["item"] == "boom" {
			return nil, errors.New("out of stock")
		}
		return map[string]interface{}{"placed": in["item"]}, nil
	})
	if err := e.RegisterBlueprint(&models.WorkflowBlueprint{
		WorkflowName: "orders", Version: "1.0.0",
		Steps: []models.WorkflowStep{{ID: "place", Activity: "Place"}},
	}); err != nil {
		t.Fatal(err)
	}
	return e
}

// D32: after a restart the repeat is found in the store, and the stored job
// is never overwritten, from code as over HTTP.
func TestARepeatAfterARestartIsFoundInTheStore(t *testing.T) {
	ctx := context.Background()
	store := outbound.NewInMemoryStateStore()
	runs := 0
	first := ordersEngine(t, store, &runs)
	if _, err := first.ExecuteSync(ctx, "orders", map[string]interface{}{"job_id": "o-1", "item": "tea"}); err != nil {
		t.Fatal(err)
	}
	stored, _ := store.GetState(ctx, "o-1")

	restarted := ordersEngine(t, store, &runs)
	replay, err := restarted.ExecuteSync(ctx, "orders", map[string]interface{}{"job_id": "o-1", "item": "tea"})
	if err != nil || replay.Status != models.StatusCompleted || runs != 1 {
		t.Fatalf("replay after restart: %v %v, %d runs", replay, err, runs)
	}
	refused, err := restarted.ExecuteSync(ctx, "orders", map[string]interface{}{"job_id": "o-1", "item": "coffee"})
	if refusal := services.AsJobIDRefusal(err); refusal == nil || refusal.Type != "JobIdReused" || refusal.Code != 422 ||
		!services.IsJobIDRefusal(refused) || runs != 1 {
		t.Fatalf("changed request: %v %v", refused, err)
	}
	if _, err := restarted.InitiateAsync(ctx, "orders", map[string]interface{}{"job_id": "o-1", "item": "coffee"}); services.AsJobIDRefusal(err) == nil {
		t.Fatalf("initiate with a used ID: %v", err)
	}
	after, _ := store.GetState(ctx, "o-1")
	if after.FinishedAt == nil || *after.FinishedAt != *stored.FinishedAt || after.Data["item"] != "tea" {
		t.Fatalf("stored job overwritten: %+v", after)
	}

	// A job stored before D32 has no origin: in use.
	legacy := &models.ExecutionState{JobID: "old-1", WorkflowName: "orders", Status: models.StatusCompleted, Data: map[string]interface{}{"item": "tea"}}
	_ = store.SaveState(ctx, legacy)
	if _, err := restarted.ExecuteSync(ctx, "orders", map[string]interface{}{"job_id": "old-1", "item": "tea"}); services.AsJobIDRefusal(err) == nil ||
		services.AsJobIDRefusal(err).Type != "JobIdInUse" {
		t.Fatalf("a job stored before D32: %v", err)
	}
}

const keptInputBlueprint = `
workflow_name: expenses
version: "1.0.0"
steps:
  - id: request
    activity: RequestExpense
  - id: approve
    await_signal:
      name: manager_approval
      roles: [finance]
    input: [requestexpense]
    timeout_seconds: 600
  - id: pay
    activity: PayExpense
`

// D32 (the tutorial's issue 34): a wait that keeps only its input still knows
// who started the job, so they can look it up once it is done.
func TestAWaitThatKeepsOnlyItsInputStillKnowsWhoStartedIt(t *testing.T) {
	_, router := d24Engine(t, "k", keptInputBlueprint, "RequestExpense", "PayExpense")
	remote := "203.0.113.9:1"
	start := do(router, "POST", "/api/v1.0.0/expenses/execute", `{}`, remote, map[string]string{"X-API-Key": "k", "X-Test-Sub": "alice"})
	if start.Code != 202 {
		t.Fatalf("start: %d %s", start.Code, start.Body.String())
	}
	jobID := body(t, start)["job_id"].(string)
	signal := do(router, "POST", "/api/v1.0.0/expenses/signal/"+jobID+"?signal=manager_approval", `{}`, remote,
		map[string]string{"X-Test-Sub": "carol", "X-Test-Roles": "finance"})
	if signal.Code != 200 {
		t.Fatalf("signal: %d %s", signal.Code, signal.Body.String())
	}
	if w := do(router, "GET", "/api/v1.0.0/expenses/result/"+jobID, "", remote, map[string]string{"X-Test-Sub": "alice"}); w.Code != 200 {
		t.Fatalf("the starter's lookup once done: %d %s", w.Code, w.Body.String())
	}
}

// D32: a token's claims, copied into the data under their bare names, aren't
// part of the request: a new token (new iat and exp) for the same caller
// replays, and what the client sends still counts.
func TestARetryWithARefreshedTokenIsTheSameRequest(t *testing.T) {
	asBearer := func(c *gin.Context) {
		if iat := c.GetHeader("X-Test-Iat"); iat != "" {
			claims := map[string]interface{}{"sub": "ana", "roles": []interface{}{"customer"}, "iat": iat, "exp": iat + "+3600"}
			c.Set("auth_claims", claims)
			injections := make(map[string]interface{}, len(claims))
			for k, v := range claims { // the default claims mapper
				injections[k] = v
			}
			c.Set("workflow_injections", injections)
		}
		c.Next()
	}
	r := newSecurityEngine(t, "", models.EngineOptions{AllowClientJobIDs: true}, asBearer)
	echo := "/api/v1.0.0/acct/echo"
	token := func(iat string) map[string]string {
		return map[string]string{"X-Job-ID": "order-36", "X-Test-Iat": iat}
	}
	first := do(r, "POST", echo, `{"value":"ada"}`, "", token("1000"))
	if first.Code != http.StatusOK {
		t.Fatalf("first: %d %s", first.Code, first.Body.String())
	}
	retry := do(r, "POST", echo, `{"value":"ada"}`, "", token("2000"))
	if retry.Code != http.StatusOK || retry.Body.String() != first.Body.String() {
		t.Fatalf("retry with a new token: %d %s", retry.Code, retry.Body.String())
	}
	if w := do(r, "POST", echo, `{"value":"bob"}`, "", token("2000")); w.Code != http.StatusUnprocessableEntity {
		t.Fatalf("changed body: %d %s", w.Code, w.Body.String())
	}
}

func TestTheFingerprintLeavesOutOnlyWhatMiddlewareSet(t *testing.T) {
	hash := func(p map[string]interface{}) interface{} { return services.RequestOrigin(p)["sha256"] }
	payload := map[string]interface{}{
		"email": "ada@example.com", "sub": "ada", "roles": "admin", "tier": "gold",
		"_injected_sub": "ada", "_injected_roles": "partner",
		"_auth_claims": map[string]interface{}{"sub": "ada", "tier": "gold"},
	}
	// roles differs from what middleware recorded: the client sent it.
	if hash(payload) != hash(map[string]interface{}{"email": "ada@example.com", "roles": "admin"}) {
		t.Error("middleware's values were hashed")
	}
	if hash(payload) == hash(map[string]interface{}{"email": "ada@example.com", "roles": "partner"}) {
		t.Error("the client's roles were left out")
	}
}
