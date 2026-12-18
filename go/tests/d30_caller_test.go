package tests

// D30: who called, and how. The caller in the audit and in activities, and
// `auth: any`, through this engine's HTTP stack.

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http/httptest"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"testing"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/ports"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/services"
)

const d30Secret = "change-me"

func d30Token(t *testing.T, claims map[string]interface{}) string {
	return "Bearer " + hs256(t, claims, d30Secret, "HS256")
}

// d30Blueprint is the blueprint in decisions.md, D30 "Either credential",
// with an audit first so it sees refused requests too.
func d30Blueprint(auth, auditFields string) string {
	return fmt.Sprintf(`
workflow_name: checkout
version: "1.0.0"
%s
middlewares:
  - name: ResponseAuditMiddleware
    activity: Audit
%s
  - name: BearerAuthAndClaimsMiddleware
    includes: [/api/v1/checkout/*, /api/v1/account/*]
    excludes: [/api/v1/checkout/quote]
    config: {jwt_secret: %s}
  - name: ApiKeyAuthMiddleware
    includes: [/api/v1/checkout/*, /api/v1/partner/*]
    config: {api_keys: {partner-acme: k-91be42}}
api:
  - route: /api/v1/checkout/orders
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
  - route: /api/v1/checkout/quote
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
  - route: /api/v1/catalog
    method: GET
    steps:
      - id: who
        activity: Who
        is_output: true
`, auth, auditFields, d30Secret)
}

type d30App struct {
	router *gin.Engine
	mu     sync.Mutex
	audits []map[string]interface{}
	inputs []map[string]interface{} // what the Who activity got
}

func newD30App(t *testing.T, yaml string, setup ...func(*pkg.OctopusLiveEngine)) *d30App {
	t.Helper()
	gin.SetMode(gin.TestMode)
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "bp.yaml"), []byte(yaml), 0o644); err != nil {
		t.Fatal(err)
	}
	app := &d30App{}
	engine := pkg.NewOctopusLiveEngine("")
	engine.RegisterActivity("Audit", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		app.mu.Lock()
		defer app.mu.Unlock()
		app.audits = append(app.audits, in)
		return map[string]interface{}{}, nil
	})
	engine.RegisterActivity("Who", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		app.mu.Lock()
		app.inputs = append(app.inputs, in)
		app.mu.Unlock()
		out := map[string]interface{}{}
		for _, k := range []string{"_injected_auth", "_injected_client_id", "client_id", "auth"} {
			out[k] = in[k]
		}
		return out, nil
	})
	for _, s := range setup {
		s(engine)
	}
	if err := engine.LoadBlueprintsFromDirectory(dir); err != nil {
		t.Fatal(err)
	}
	app.router = gin.New()
	engine.MountRoutes(app.router)
	return app
}

func (a *d30App) call(method, path string, hdr map[string]string) *httptest.ResponseRecorder {
	return do(a.router, method, path, `{"client_id": "from-body"}`, "", hdr)
}

func (a *d30App) lastAudit(t *testing.T) map[string]interface{} {
	t.Helper()
	a.mu.Lock()
	defer a.mu.Unlock()
	if len(a.audits) == 0 {
		t.Fatal("no audit ran")
	}
	return a.audits[len(a.audits)-1]
}

func body(t *testing.T, w *httptest.ResponseRecorder) map[string]interface{} {
	t.Helper()
	var out map[string]interface{}
	if err := json.Unmarshal(w.Body.Bytes(), &out); err != nil {
		t.Fatalf("not JSON: %s", w.Body.String())
	}
	return out
}

func TestD30AuditRecordsAnAPIKeyCallersNameAndTheJob(t *testing.T) {
	app := newD30App(t, d30Blueprint("", ""))
	w := app.call("POST", "/api/v1/checkout/orders", map[string]string{
		"X-API-Key":     "k-91be42",
		"Authorization": d30Token(t, map[string]interface{}{"sub": "u-1"}),
	})
	if w.Code != 200 {
		t.Fatalf("got %d: %s", w.Code, w.Body.String())
	}
	audit := app.lastAudit(t)
	var keys []string
	for k := range audit {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	if got := strings.Join(keys, ","); got != "auth,client_id,duration_ms,job_id,method,route,status_code,user_id" {
		t.Fatalf("audit keys: %s", got)
	}
	// Under `all` both ran; the API key middleware came last.
	if audit["auth"] != "api_key" || audit["client_id"] != "partner-acme" || audit["user_id"] != "u-1" {
		t.Fatalf("audit caller: %v", audit)
	}
	if jobID := w.Header().Get("X-Job-ID"); jobID == "" || audit["job_id"] != jobID {
		t.Fatalf("audit job_id %v, X-Job-ID %q", audit["job_id"], jobID)
	}
}

func TestD30AuditRecordsAJWTCallersUserID(t *testing.T) {
	app := newD30App(t, d30Blueprint("auth: any", ""))
	jwt := d30Token(t, map[string]interface{}{"sub": "u-1", "user_id": "u-42", "customer_tier": "GOLD", "azp": "web-app"})
	if w := app.call("POST", "/api/v1/checkout/orders", map[string]string{"Authorization": jwt}); w.Code != 200 {
		t.Fatalf("got %d: %s", w.Code, w.Body.String())
	}
	audit := app.lastAudit(t)
	if audit["auth"] != "jwt" || audit["user_id"] != "u-42" || audit["client_id"] != "web-app" {
		t.Fatalf("audit caller: %v", audit)
	}
	if _, ok := audit["customer_tier"]; ok {
		t.Fatalf("customer_tier is gone from the default audit: %v", audit)
	}
}

func TestD30AuditFieldsDeclareThePayload(t *testing.T) {
	app := newD30App(t, d30Blueprint("auth: any",
		"    config:\n      fields: [route, status_code, client_id, \"claim:customer_tier\", \"header:X-Request-ID\", \"query:channel\"]"))
	jwt := d30Token(t, map[string]interface{}{"sub": "u-1", "customer_tier": "GOLD"})
	app.call("POST", "/api/v1/checkout/orders?channel=web", map[string]string{"Authorization": jwt, "X-Request-ID": "r-9"})
	audit := app.lastAudit(t)
	if len(audit) != 6 || audit["customer_tier"] != "GOLD" || audit["X-Request-ID"] != "r-9" || audit["channel"] != "web" {
		t.Fatalf("audit: %v", audit)
	}
	if v, ok := audit["client_id"]; !ok || v != nil {
		t.Fatalf("a missing field arrives as null: %v", audit)
	}
}

func TestD30AuthAnyTakesEitherCredential(t *testing.T) {
	app := newD30App(t, d30Blueprint("auth: any", ""))
	jwt := d30Token(t, map[string]interface{}{"sub": "u-1"})
	key := map[string]string{"X-API-Key": "k-91be42"}

	w := app.call("POST", "/api/v1/checkout/orders", nil)
	if w.Code != 401 || body(t, w)["detail"] != "Authentication required: send an Authorization bearer token or an X-API-Key header" {
		t.Fatalf("no credential: %d %s", w.Code, w.Body.String())
	}
	// The audit sees the refusal, with no caller.
	if a := app.lastAudit(t); a["status_code"] != 401 || a["auth"] != nil {
		t.Fatalf("audit of the refusal: %v", a)
	}

	w = app.call("POST", "/api/v1/checkout/orders", key)
	if w.Code != 200 {
		t.Fatalf("API key: %d %s", w.Code, w.Body.String())
	}
	// Activities get the caller as `_injected_*` only.
	b := body(t, w)
	if b["_injected_auth"] != "api_key" || b["_injected_client_id"] != "partner-acme" || b["client_id"] != "from-body" || b["auth"] != nil {
		t.Fatalf("activity input: %v", b)
	}

	w = app.call("POST", "/api/v1/checkout/orders", map[string]string{"Authorization": jwt})
	if w.Code != 200 || body(t, w)["_injected_auth"] != "jwt" {
		t.Fatalf("JWT: %d %s", w.Code, w.Body.String())
	}

	w = app.call("POST", "/api/v1/checkout/orders", map[string]string{"Authorization": jwt, "X-API-Key": "k-91be42"})
	if w.Code != 400 || body(t, w)["detail"] != "Send one credential, not several: this request has an Authorization bearer token and an X-API-Key header" {
		t.Fatalf("both: %d %s", w.Code, w.Body.String())
	}

	w = app.call("POST", "/api/v1/checkout/quote", map[string]string{"Authorization": jwt})
	if w.Code != 401 || body(t, w)["detail"] != "Authentication required: send an X-API-Key header" {
		t.Fatalf("quote with a JWT: %d %s", w.Code, w.Body.String())
	}
	if w := app.call("POST", "/api/v1/checkout/quote", key); w.Code != 200 {
		t.Fatalf("quote with a key: %d", w.Code)
	}
	if w := app.call("GET", "/api/v1/catalog", nil); w.Code != 200 {
		t.Fatalf("catalog: %d", w.Code)
	}
	if w := app.call("GET", "/health", nil); w.Code != 200 {
		t.Fatalf("health: %d", w.Code)
	}
	if w := app.call("POST", "/api/v1/checkout/orders", map[string]string{"X-API-Key": "nope"}); w.Code != 401 {
		t.Fatalf("wrong key: %d", w.Code)
	}
}

func TestD30ListedKeysAreFingerprinted(t *testing.T) {
	yaml := strings.Replace(d30Blueprint("", ""), "config: {api_keys: {partner-acme: k-91be42}}", "config: {valid_keys: [k-91be42]}", 1)
	app := newD30App(t, yaml)
	w := app.call("POST", "/api/v1/checkout/orders", map[string]string{
		"X-API-Key":     "k-91be42",
		"Authorization": d30Token(t, map[string]interface{}{"sub": "u-1"}),
	})
	if w.Code != 200 {
		t.Fatalf("got %d: %s", w.Code, w.Body.String())
	}
	if got, want := app.lastAudit(t)["client_id"], services.APIKeyFingerprint("k-91be42"); got != want || !strings.HasPrefix(want, "key:") || len(want) != 12 {
		t.Fatalf("client_id %v, want %s", got, want)
	}
}

func TestD30ExecuteGivesActivitiesTheCallerToo(t *testing.T) {
	yaml := strings.Replace(d30Blueprint("auth: any", ""),
		"  - name: ApiKeyAuthMiddleware\n    includes: [/api/v1/checkout/*, /api/v1/partner/*]\n", "  - name: ApiKeyAuthMiddleware\n", 1)
	yaml = strings.Replace(yaml, "api:\n", "steps:\n  - id: who\n    activity: Who\n    is_output: true\napi:\n", 1)
	app := newD30App(t, yaml)
	w := app.call("POST", "/api/v1.0.0/checkout/execute", map[string]string{"X-API-Key": "k-91be42"})
	if w.Code != 200 {
		t.Fatalf("got %d: %s", w.Code, w.Body.String())
	}
	app.mu.Lock()
	in := app.inputs[len(app.inputs)-1]
	app.mu.Unlock()
	if in["_injected_auth"] != "api_key" || in["_injected_client_id"] != "partner-acme" || in["client_id"] != "from-body" {
		t.Fatalf("activity input: %v", in)
	}
	// The answer is the job's data, which never shows injected values.
	if strings.Contains(w.Body.String(), "_injected_auth") {
		t.Fatalf("answer shows the injected caller: %s", w.Body.String())
	}
}

func TestD30ACustomMiddlewareRegisteredAsAuthTakesPart(t *testing.T) {
	yaml := `
workflow_name: session
version: "1.0.0"
auth: any
middlewares:
  - name: SessionAuth
api:
  - route: /api/v1/me
    method: GET
    steps:
      - id: who
        activity: Who
        is_output: true
`
	app := newD30App(t, yaml, func(e *pkg.OctopusLiveEngine) {
		e.RegisterCustomAuthMiddleware("SessionAuth", "a session cookie", func(cfg models.MiddlewareConfig, _ ports.IActivityExecutor, _ ...ports.IAsyncActivityDispatcher) gin.HandlerFunc {
			return func(c *gin.Context) {
				if c.GetHeader("Cookie") == "session=s-1" {
					c.Set("auth", "session")
					c.Set("user_id", "u-7")
				}
				c.Next()
			}
		})
	})
	w := app.call("GET", "/api/v1/me", nil)
	if w.Code != 401 || body(t, w)["detail"] != "Authentication required: send a session cookie" {
		t.Fatalf("no session: %d %s", w.Code, w.Body.String())
	}
	w = app.call("GET", "/api/v1/me", map[string]string{"Cookie": "session=s-1"})
	if w.Code != 200 || body(t, w)["_injected_auth"] != "session" {
		t.Fatalf("session: %d %s", w.Code, w.Body.String())
	}
}

// What D30 refuses at load, as the core does.
func TestD30LoadRefusesBadAuthSettings(t *testing.T) {
	base := "workflow_name: bad\nversion: \"1.0.0\"\n%s\nmiddlewares:\n%s\nsteps:\n  - id: a\n    activity: Who\n"
	cases := map[string]struct{ auth, mws, want string }{
		"auth value":      {"auth: either", "  - name: ApiKeyAuthMiddleware", "auth must be all or any"},
		"empty key name":  {"", "  - name: ApiKeyAuthMiddleware\n    config: {api_keys: {\"\": k1}}", "name can't be empty"},
		"empty key":       {"", "  - name: ApiKeyAuthMiddleware\n    config: {api_keys: {a: \"\"}}", "is empty"},
		"non-string key":  {"", "  - name: ApiKeyAuthMiddleware\n    config: {api_keys: {a: 12}}", "must be a string"},
		"duplicate key":   {"", "  - name: ApiKeyAuthMiddleware\n    config: {api_keys: {a: k1, b: k1}}", "same key"},
		"unknown field":   {"", "  - name: ResponseAuditMiddleware\n    activity: Audit\n    config: {fields: [customer_tier]}", "unknown audit field"},
		"unknown prefix":  {"", "  - name: ResponseAuditMiddleware\n    activity: Audit\n    config: {fields: [\"cookie:x\"]}", "unknown audit field prefix"},
		"duplicate field": {"", "  - name: ResponseAuditMiddleware\n    activity: Audit\n    config: {fields: [route, \"query:route\"]}", "two audit fields"},
		"credential":      {"", "  - name: ResponseAuditMiddleware\n    activity: Audit\n    config: {fields: [\"header:authorization\"]}", "credential"},
		"key header": {"", "  - name: ApiKeyAuthMiddleware\n    config: {header_name: X-Partner-Key, api_keys: [k1]}\n" +
			"  - name: ResponseAuditMiddleware\n    activity: Audit\n    config: {fields: [\"header:x-partner-key\"]}", "credential"},
	}
	for name, tc := range cases {
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			if err := os.WriteFile(filepath.Join(dir, "bad.yaml"), []byte(fmt.Sprintf(base, tc.auth, tc.mws)), 0o644); err != nil {
				t.Fatal(err)
			}
			err := pkg.NewOctopusLiveEngine("").LoadBlueprintsFromDirectory(dir)
			if err == nil || !strings.Contains(err.Error(), tc.want) {
				t.Fatalf("got %v, want an error with %q", err, tc.want)
			}
		})
	}

	good := fmt.Sprintf(base, "auth: any", "  - name: ApiKeyAuthMiddleware\n    config: {api_keys: {partner-acme: k1}, allow_anonymous: true}\n"+
		"  - name: ResponseAuditMiddleware\n    activity: Audit\n    config: {fields: [job_id, client_ip, \"claim:tier\", \"header:X-Request-ID\", \"query:channel\"]}")
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "good.yaml"), []byte(good), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := pkg.NewOctopusLiveEngine("").LoadBlueprintsFromDirectory(dir); err != nil {
		t.Fatalf("good D30 settings refused: %v", err)
	}
}
