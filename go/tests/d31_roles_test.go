package tests

// D31: roles for API keys, keys a lookup activity finds, and no roles a
// client sets itself, through this engine's HTTP stack; the load checks.

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

const d31StaticKeys = `      api_keys:
        back-office: {key: k-2c71d0, roles: [admin]}
        web: k-7f3a9c`

const d31Lookup = "    activity: VerifyApiKey"

// d31Blueprint: partners call with API keys; the /admin routes need the
// admin role. The open route has no auth middleware.
func d31Blueprint(keys, activity, roleExtra string) string {
	return fmt.Sprintf(`
workflow_name: partners
version: "1.0.0"
middlewares:
  - name: ResponseAuditMiddleware
    activity: Audit
    async: false
    config: {fields: [route, client_id, roles]}
  - name: BearerAuthAndClaimsMiddleware
    includes: [/api/v1/open/token]
    config: {jwt_secret: %s}
  - name: ApiKeyAuthMiddleware
    includes: [/api/v1/partner/*]
%s
    config:
      header_name: X-API-Key
%s
  - name: RoleAuthorizationMiddleware
    includes: [/api/v1/partner/admin, /api/v1/open/admin, /api/v1/open/token]
    config:
      required_roles: [admin]
%s
api:
  - route: /api/v1/partner/orders
    method: POST
    steps: [{id: who, activity: Who, is_output: true}]
  - route: /api/v1/partner/admin
    method: POST
    steps: [{id: who, activity: Who, is_output: true}]
  - route: /api/v1/open/admin
    method: POST
    steps: [{id: who, activity: Who, is_output: true}]
  - route: /api/v1/open/token
    method: POST
    steps: [{id: who, activity: Who, is_output: true}]
`, d30Secret, activity, keys, roleExtra)
}

type d31App struct {
	router  *gin.Engine
	mu      sync.Mutex
	audits  []map[string]interface{}
	lookups []map[string]interface{}
}

type verifyFunc func(in map[string]interface{}) (map[string]interface{}, error)

func loadD31(yaml string, verify verifyFunc) (*d31App, error) {
	gin.SetMode(gin.TestMode)
	dir, err := os.MkdirTemp("", "d31-")
	if err != nil {
		return nil, err
	}
	defer os.RemoveAll(dir)
	if err := os.WriteFile(filepath.Join(dir, "bp.yaml"), []byte(yaml), 0o644); err != nil {
		return nil, err
	}
	app := &d31App{}
	engine := pkg.NewOctopusLiveEngine("")
	engine.RegisterActivity("Audit", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		app.mu.Lock()
		defer app.mu.Unlock()
		app.audits = append(app.audits, in)
		return map[string]interface{}{}, nil
	})
	engine.RegisterActivity("Who", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		out := map[string]interface{}{}
		for _, k := range []string{"_injected_auth", "_injected_client_id", "_injected_roles"} {
			out[k] = in[k]
		}
		return out, nil
	})
	if verify != nil {
		engine.RegisterActivity("VerifyApiKey", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
			app.mu.Lock()
			app.lookups = append(app.lookups, in)
			app.mu.Unlock()
			return verify(in)
		})
	}
	if err := engine.LoadBlueprintsFromDirectory(dir); err != nil {
		return nil, err
	}
	app.router = gin.New()
	engine.MountRoutes(app.router)
	return app, nil
}

func newD31App(t *testing.T, yaml string, verify verifyFunc) *d31App {
	t.Helper()
	app, err := loadD31(yaml, verify)
	if err != nil {
		t.Fatal(err)
	}
	return app
}

func (a *d31App) post(t *testing.T, path string, hdr map[string]string) (int, map[string]interface{}) {
	t.Helper()
	w := do(a.router, "POST", path, `{"roles": "from-body"}`, "", hdr)
	var body map[string]interface{}
	_ = json.Unmarshal(w.Body.Bytes(), &body)
	return w.Code, body
}

func (a *d31App) lookupCount() int {
	a.mu.Lock()
	defer a.mu.Unlock()
	return len(a.lookups)
}

func rolesOf(body map[string]interface{}) string {
	b, _ := json.Marshal(body["_injected_roles"])
	return string(b)
}

func TestD31ANamedKeysRolesPassTheRoleCheck(t *testing.T) {
	app := newD31App(t, d31Blueprint(d31StaticKeys, "", ""), nil)
	code, body := app.post(t, "/api/v1/partner/admin", map[string]string{"X-API-Key": "k-2c71d0"})
	if code != 200 || body["_injected_client_id"] != "back-office" || rolesOf(body) != `["admin"]` {
		t.Fatalf("got %d %v", code, body)
	}
	app.mu.Lock()
	audit := app.audits[len(app.audits)-1]
	app.mu.Unlock()
	if b, _ := json.Marshal(audit["roles"]); string(b) != `["admin"]` {
		t.Errorf("audit roles: %s", b)
	}
	// A key without roles is refused, whatever header it sends.
	if code, body = app.post(t, "/api/v1/partner/admin", map[string]string{"X-API-Key": "k-7f3a9c", "X-User-Roles": "admin"}); code != 403 {
		t.Errorf("a key without roles: got %d %v", code, body)
	}
	if code, body = app.post(t, "/api/v1/partner/orders", map[string]string{"X-API-Key": "k-7f3a9c"}); code != 200 || rolesOf(body) != `[]` {
		t.Errorf("a key without roles: got %d %v", code, body)
	}
}

func TestD31TheRolesHeaderCountsOnlyWhenNamedAndNobodyAuthenticated(t *testing.T) {
	admin := map[string]string{"X-User-Roles": "admin"}
	app := newD31App(t, d31Blueprint(d31StaticKeys, "", ""), nil)
	if code, _ := app.post(t, "/api/v1/open/admin", admin); code != 403 {
		t.Errorf("unnamed header: got %d", code)
	}
	app = newD31App(t, d31Blueprint(d31StaticKeys, "", "      roles_header: X-User-Roles"), nil)
	if code, _ := app.post(t, "/api/v1/open/admin", admin); code != 200 {
		t.Errorf("named header: got %d", code)
	}
	// Never for a caller someone authenticated.
	if code, _ := app.post(t, "/api/v1/partner/admin", map[string]string{"X-API-Key": "k-7f3a9c", "X-User-Roles": "admin"}); code != 403 {
		t.Errorf("an authenticated caller's header: got %d", code)
	}
}

func TestD31RolesFromTheEnvironment(t *testing.T) {
	t.Setenv(models.APIKeysEnv, "back-office=k-2c71d0:admin|ops, web=k-7f3a9c")
	app := newD31App(t, d31Blueprint("", "", ""), nil)
	code, body := app.post(t, "/api/v1/partner/admin", map[string]string{"X-API-Key": "k-2c71d0"})
	if code != 200 || rolesOf(body) != `["admin","ops"]` {
		t.Fatalf("got %d %v", code, body)
	}
	if code, _ = app.post(t, "/api/v1/partner/admin", map[string]string{"X-API-Key": "k-7f3a9c"}); code != 403 {
		t.Errorf("web: got %d", code)
	}
}

func TestD31ATokensRolesReachActivities(t *testing.T) {
	app := newD31App(t, d31Blueprint(d31StaticKeys, "", ""), nil)
	code, body := app.post(t, "/api/v1/open/token", map[string]string{"Authorization": d30Token(t, map[string]interface{}{"sub": "u-1", "roles": []interface{}{"admin"}})})
	if code != 200 || rolesOf(body) != `["admin"]` {
		t.Fatalf("got %d %v", code, body)
	}
	if code, _ = app.post(t, "/api/v1/open/token", map[string]string{"Authorization": d30Token(t, map[string]interface{}{"sub": "u-1"}), "X-User-Roles": "admin"}); code != 403 {
		t.Errorf("a token without roles: got %d", code)
	}
}

func partnerAcme(in map[string]interface{}) (map[string]interface{}, error) {
	sum := sha256.Sum256([]byte("k-91be42"))
	if in["key_sha256"] == hex.EncodeToString(sum[:]) {
		return map[string]interface{}{"client_id": "partner-acme", "roles": []interface{}{"admin"}}, nil
	}
	return map[string]interface{}{"client_id": nil}, nil
}

func TestD31ALookupActivityFindsKeysNoStaticKeyMatches(t *testing.T) {
	app := newD31App(t, d31Blueprint(d31StaticKeys, d31Lookup, ""), partnerAcme)
	code, body := app.post(t, "/api/v1/partner/admin", map[string]string{"X-API-Key": "k-91be42"})
	if code != 200 || body["_injected_client_id"] != "partner-acme" || body["_injected_auth"] != "api_key" || rolesOf(body) != `["admin"]` {
		t.Fatalf("got %d %v", code, body)
	}
	app.mu.Lock()
	got := app.lookups[0]
	app.mu.Unlock()
	if len(got) != 4 || got["header"] != "X-API-Key" || got["route"] != "/api/v1/partner/admin" || got["method"] != "POST" {
		t.Errorf("lookup input: %v", got)
	}
	if b, _ := json.Marshal(got); strings.Contains(string(b), "k-91be42") {
		t.Errorf("the lookup got the key: %s", b)
	}
	// Static keys first, without asking; an unknown key is a wrong key, and
	// without a cache each asks again.
	if code, _ = app.post(t, "/api/v1/partner/orders", map[string]string{"X-API-Key": "k-7f3a9c"}); code != 200 || app.lookupCount() != 1 {
		t.Errorf("static key: got %d after %d lookups", code, app.lookupCount())
	}
	if code, body = app.post(t, "/api/v1/partner/orders", map[string]string{"X-API-Key": "k-nope"}); code != 401 || body["error"] != "InvalidApiKeyException" {
		t.Errorf("unknown key: got %d %v", code, body)
	}
	app.post(t, "/api/v1/partner/orders", map[string]string{"X-API-Key": "k-91be42"})
	if n := app.lookupCount(); n != 3 {
		t.Errorf("lookups: %d, want 3", n)
	}
}

func TestD31FoundCallersAreCachedAndUnknownKeysNeverAre(t *testing.T) {
	app := newD31App(t, d31Blueprint("      cache_seconds: 60", d31Lookup, ""), partnerAcme)
	for i := 0; i < 3; i++ {
		if code, _ := app.post(t, "/api/v1/partner/orders", map[string]string{"X-API-Key": "k-91be42"}); code != 200 {
			t.Fatalf("found: got %d", code)
		}
	}
	if n := app.lookupCount(); n != 1 {
		t.Errorf("lookups for a found key: %d, want 1", n)
	}
	for i := 0; i < 2; i++ {
		if code, _ := app.post(t, "/api/v1/partner/orders", map[string]string{"X-API-Key": "k-nope"}); code != 401 {
			t.Fatalf("unknown: got %d", code)
		}
	}
	if n := app.lookupCount(); n != 3 {
		t.Errorf("lookups: %d, want 3", n)
	}
}

func TestD31AFailingOrMissingLookupActivityAnswers503(t *testing.T) {
	cases := map[string]verifyFunc{
		"failing": func(map[string]interface{}) (map[string]interface{}, error) {
			return nil, errors.New("database down")
		},
		"nonsense": func(map[string]interface{}) (map[string]interface{}, error) {
			return map[string]interface{}{"roles": []interface{}{"admin"}}, nil
		},
		"missing": nil,
	}
	for name, verify := range cases {
		app := newD31App(t, d31Blueprint("", d31Lookup, ""), verify)
		code, body := app.post(t, "/api/v1/partner/orders", map[string]string{"X-API-Key": "k-1"})
		if code != 503 || body["error"] != "ApiKeyLookupFailed" || strings.Contains(fmt.Sprint(body), "database") {
			t.Errorf("%s: got %d %v", name, code, body)
		}
	}
}

func TestD31TheLookupActivitysOwnErrorCanBeMapped(t *testing.T) {
	mapped := d31Lookup + "\n    exceptions:\n      - exception: KeyExpired\n        code: 401\n        message: This key has expired; ask for a new one"
	app := newD31App(t, d31Blueprint("", mapped, ""), func(map[string]interface{}) (map[string]interface{}, error) {
		return nil, errors.New("KeyExpired: key expired")
	})
	code, body := app.post(t, "/api/v1/partner/orders", map[string]string{"X-API-Key": "k-1"})
	if code != 401 || body["error"] != "KeyExpired" || body["detail"] != "This key has expired; ask for a new one" {
		t.Errorf("got %d %v", code, body)
	}
}

func TestD31BadSettingsAreRefusedAtLoad(t *testing.T) {
	cases := map[string]string{
		"      api_keys:\n        a: {key: s3cr3t, roles: admin}":     "must be a list of names",
		"      api_keys:\n        a: {key: s3cr3t, roles: [\"\"]}":    "has an empty role",
		"      api_keys:\n        a: {key: s3cr3t, roles: [\"a:b\"]}": "has a role holding",
		"      api_keys:\n        a: {key: s3cr3t, role: admin}":      "give only key and roles",
		"      cache_seconds: -1":                                     "cache_seconds",
		"      cache_seconds: 1.5":                                    "cache_seconds",
	}
	for keys, want := range cases {
		_, err := loadD31(d31Blueprint(keys, d31Lookup, ""), partnerAcme)
		if err == nil || !strings.Contains(err.Error(), want) || strings.Contains(err.Error(), "s3cr3t") {
			t.Errorf("%q: got %v, want %q", keys, err, want)
		}
	}
}

func TestD31KeysWithRolesInTheEnvironmentAreParsed(t *testing.T) {
	keys, err := models.ReadAPIKeysEnv(" a = k1:x| y , b=s3cr3t== ")
	if err != nil || len(keys.Named) != 2 || strings.Join(keys.Roles["a"], ",") != "x,y" || keys.Roles["b"] != nil || keys.Named[1].Key != "s3cr3t==" {
		t.Fatalf("got %+v, %v", keys, err)
	}
	// The D30 function still reads them, without the roles.
	named, err := models.ParseAPIKeysEnv("a=k1:x")
	if err != nil || len(named) != 1 || named[0] != (models.NamedKey{Name: "a", Key: "k1"}) {
		t.Fatalf("got %+v, %v", named, err)
	}
	for value, want := range map[string]string{
		"a=s3cr3t:":     "has an empty role",
		"a=s3cr3t:x||y": "has an empty role",
		"a=s3cr3t|key":  "holds ':' or '|'",
	} {
		_, err := models.ReadAPIKeysEnv(value)
		if err == nil || !strings.Contains(err.Error(), want) || strings.Contains(err.Error(), "s3cr3t") {
			t.Errorf("%q: got %v, want %q", value, err, want)
		}
	}
}
