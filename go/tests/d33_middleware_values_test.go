package tests

// D33: what middleware gives activities. A token's claims and the caller
// reach activities under `_injected_*` only, so a body can't pass for the
// token; a refusal's activity never gets the request's credentials.

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg"
)

func TestATokensClaimsReachActivitiesUnderInjectedNamesOnly(t *testing.T) {
	app := newD30App(t, d30Blueprint("auth: any", ""))
	lastInput := func() map[string]interface{} {
		app.mu.Lock()
		defer app.mu.Unlock()
		if len(app.inputs) == 0 {
			t.Fatal("the activity never ran")
		}
		return app.inputs[len(app.inputs)-1]
	}
	body := `{"user_id": "mallory", "sub": "forged", "roles": ["admin"]}`

	token := d30Token(t, map[string]interface{}{"sub": "ada", "customer_tier": "gold", "exp": 4102444800})
	if w := do(app.router, "POST", "/api/v1/checkout/orders", body, "", map[string]string{"Authorization": token}); w.Code != 200 {
		t.Fatalf("bearer caller: %d %s", w.Code, w.Body.String())
	}
	in := lastInput()
	for k, want := range map[string]interface{}{
		"_injected_sub":           "ada",
		"_injected_customer_tier": "gold",
		"_injected_user_id":       "ada",
		"_injected_auth":          "jwt",
		"sub":                     "forged", // the body's, never the token's
		"user_id":                 "mallory",
		"customer_tier":           nil,
		"exp":                     nil,
	} {
		if in[k] != want {
			t.Errorf("bearer caller: %s = %v, want %v", k, in[k], want)
		}
	}

	if w := do(app.router, "POST", "/api/v1/checkout/orders", body, "", map[string]string{"X-API-Key": "k-91be42"}); w.Code != 200 {
		t.Fatalf("API key caller: %d %s", w.Code, w.Body.String())
	}
	in = lastInput()
	for k, want := range map[string]interface{}{
		"_injected_client_id": "partner-acme",
		"_injected_user_id":   nil,
		"user_id":             "mallory",
		"sub":                 "forged",
	} {
		if in[k] != want {
			t.Errorf("API key caller: %s = %v, want %v", k, in[k], want)
		}
	}
	if roles, _ := json.Marshal(in["roles"]); string(roles) != `["admin"]` {
		t.Errorf("API key caller: roles = %s, want the body's", roles)
	}
}

func TestARefusalsActivityNeverGetsTheCredentials(t *testing.T) {
	gin.SetMode(gin.TestMode)
	dir := t.TempDir()
	yaml := `
workflow_name: guarded
version: "1.0.0"
middlewares:
  - name: BearerAuthAndClaimsMiddleware
    config: {jwt_secret: d33-secret}
    exceptions:
      - exception: UserNotAuthenticated
        code: 401
        activity: Flag
api:
  - route: /api/v1/guarded
    method: POST
    steps:
      - id: ok
        activity: Ok
        is_output: true
`
	if err := os.WriteFile(filepath.Join(dir, "bp.yaml"), []byte(yaml), 0o644); err != nil {
		t.Fatal(err)
	}
	var mu sync.Mutex
	var got map[string]interface{}
	engine := pkg.NewOctopusLiveEngine("")
	engine.RegisterActivity("Flag", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		mu.Lock()
		got = in
		mu.Unlock()
		return map[string]interface{}{}, nil
	})
	engine.RegisterActivity("Ok", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		return map[string]interface{}{}, nil
	})
	if err := engine.LoadBlueprintsFromDirectory(dir); err != nil {
		t.Fatal(err)
	}
	router := gin.New()
	engine.MountRoutes(router)

	w := do(router, "POST", "/api/v1/guarded?api_key=q-secret", `{"password": "b-secret"}`, "",
		map[string]string{"Authorization": "Bearer not-a-token", "X-API-Key": "h-secret", "Cookie": "session=c-secret"})
	if w.Code != 401 {
		t.Fatalf("want 401, got %d %s", w.Code, w.Body.String())
	}
	deadline := time.Now().Add(2 * time.Second)
	for {
		mu.Lock()
		in := got
		mu.Unlock()
		if in != nil {
			for _, k := range []string{"headers", "query_params", "data"} {
				if _, ok := in[k]; ok {
					t.Errorf("the refusal's activity got %q", k)
				}
			}
			text, _ := json.Marshal(in)
			for _, secret := range []string{"not-a-token", "h-secret", "c-secret", "q-secret", "b-secret"} {
				if strings.Contains(string(text), secret) {
					t.Errorf("the refusal's activity got %s: %s", secret, text)
				}
			}
			if in["status_code"] == nil || in["path"] != "/api/v1/guarded" || in["method"] != "POST" {
				t.Errorf("the refusal's activity lacks the refusal or the request: %s", text)
			}
			return
		}
		if time.Now().After(deadline) {
			t.Fatal("the refusal's activity never ran")
		}
		time.Sleep(20 * time.Millisecond)
	}
}
