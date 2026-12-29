package tests

import (
	"bytes"
	"context"
	"log"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/ports"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/services"
)

// Go already read middleware names as the core does. Up to v1.3.1 an unknown
// name was dropped without a word, a middleware registered in code was found
// only by its exact name, and two names for one middleware in different
// blueprints mounted it twice.

type namesApp struct {
	router  *gin.Engine
	mu      sync.Mutex
	audited []string
}

func (a *namesApp) audits() []string {
	a.mu.Lock()
	defer a.mu.Unlock()
	return append([]string(nil), a.audited...)
}

// newNamesApp serves one blueprint per entry of blueprints, each declaring
// its middlewares block, with a GET route /api/v1/<name>/hello.
func newNamesApp(t *testing.T, register func(*pkg.OctopusLiveEngine), blueprints map[string]string) *namesApp {
	t.Helper()
	gin.SetMode(gin.TestMode)
	dir := t.TempDir()
	for name, mws := range blueprints {
		bp := "workflow_name: " + name + "\nversion: \"1.0.0\"\nmiddlewares:\n" + mws +
			"api:\n  - route: /api/v1/" + name + "/hello\n    method: GET\n    steps:\n      - id: greet\n        activity: Greet\n        is_output: true\n"
		if err := os.WriteFile(filepath.Join(dir, name+".yaml"), []byte(bp), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	app := &namesApp{}
	engine := pkg.NewOctopusLiveEngine("")
	engine.RegisterActivity("Greet", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		return map[string]interface{}{"msg": "hi"}, nil
	})
	engine.RegisterActivity("WriteAuditLog", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		app.mu.Lock()
		defer app.mu.Unlock()
		route, _ := in["route"].(string)
		app.audited = append(app.audited, route)
		return map[string]interface{}{}, nil
	})
	if register != nil {
		register(engine)
	}
	if err := engine.LoadBlueprintsFromDirectory(dir); err != nil {
		t.Fatal(err)
	}
	app.router = gin.New()
	engine.MountRoutes(app.router)
	return app
}

// captureLog returns what fn logs through the standard logger.
func captureLog(fn func()) string {
	var buf bytes.Buffer
	prev, flags := log.Writer(), log.Flags()
	log.SetOutput(&buf)
	defer func() { log.SetOutput(prev); log.SetFlags(flags) }()
	fn()
	return buf.String()
}

func TestMiddlewareNameKeyIgnoresCaseUnderscoresAndDashes(t *testing.T) {
	for _, name := range []string{"rate_limit", "RATE-LIMIT", "rateLimit", " RateLimitMiddleware "} {
		id := services.MiddlewareIdentity(models.MiddlewareConfig{Name: name}, nil)
		if id != "RateLimitMiddleware" {
			t.Errorf("%q: identity %q, want RateLimitMiddleware", name, id)
		}
	}
}

func TestTwoNamesForOneMiddlewareAreOneMiddleware(t *testing.T) {
	a := services.MiddlewareIdentity(models.MiddlewareConfig{Name: "AuditLogMiddleware", Activity: "WriteAuditLog"}, nil)
	b := services.MiddlewareIdentity(models.MiddlewareConfig{Name: "responseAudit"}, nil)
	if a != b {
		t.Fatalf("identities %q and %q differ", a, b)
	}
	// Post-request activities without a built-in name stay apart.
	c := services.MiddlewareIdentity(models.MiddlewareConfig{Type: "post-request", Activity: "A"}, nil)
	d := services.MiddlewareIdentity(models.MiddlewareConfig{Type: "post-request", Activity: "B"}, nil)
	if c == d {
		t.Fatalf("two post-request activities share the identity %q", c)
	}
}

func TestAnUnknownMiddlewareNameIsLogged(t *testing.T) {
	var app *namesApp
	out := captureLog(func() {
		app = newNamesApp(t, nil, map[string]string{"names": "  - name: AuditLgMiddleware\n    activity: WriteAuditLog\n"})
	})
	if !strings.Contains(out, `middleware "AuditLgMiddleware" in blueprint "names" is neither a built-in`) {
		t.Fatalf("no warning for the unknown name; log:\n%s", out)
	}
	if w := do(app.router, "GET", "/api/v1/names/hello", "", "", nil); w.Code != 200 {
		t.Fatalf("got %d: %s", w.Code, w.Body.String())
	}
}

func TestACustomMiddlewareIsFoundByAnySpellingOfItsName(t *testing.T) {
	register := func(e *pkg.OctopusLiveEngine) {
		e.RegisterCustomMiddleware("TenantGuard", func(cfg models.MiddlewareConfig, _ ports.IActivityExecutor, _ ...ports.IAsyncActivityDispatcher) gin.HandlerFunc {
			return func(c *gin.Context) {
				if c.GetHeader("X-Tenant") == "" {
					c.AbortWithStatusJSON(403, gin.H{"error": "TenantRequired"})
					return
				}
				c.Next()
			}
		})
	}
	app := newNamesApp(t, register, map[string]string{"names": "  - name: tenant_guard\n"})
	if w := do(app.router, "GET", "/api/v1/names/hello", "", "", nil); w.Code != 403 {
		t.Fatalf("without the header: got %d, want 403", w.Code)
	}
	if w := do(app.router, "GET", "/api/v1/names/hello", "", "", map[string]string{"X-Tenant": "t1"}); w.Code != 200 {
		t.Fatalf("with the header: got %d, want 200", w.Code)
	}
}

func TestTwoBlueprintsNamingOneAuditDifferentlyAuditOnce(t *testing.T) {
	var app *namesApp
	out := captureLog(func() {
		app = newNamesApp(t, nil, map[string]string{
			"one": "  - name: AuditLogMiddleware\n    activity: WriteAuditLog\n",
			"two": "  - name: ResponseAudit\n    activity: WriteAuditLog\n",
		})
	})
	if !strings.Contains(out, "declared again") {
		t.Fatalf("the second name wasn't reported as a repeat; log:\n%s", out)
	}
	if w := do(app.router, "GET", "/api/v1/one/hello", "", "", nil); w.Code != 200 {
		t.Fatalf("got %d: %s", w.Code, w.Body.String())
	}
	if got := app.audits(); len(got) != 1 {
		t.Fatalf("audited %d times (%v), want once", len(got), got)
	}
}

func TestCoreAliasesWithTheirSettings(t *testing.T) {
	app := newNamesApp(t, nil, map[string]string{"names": "  - name: api_key\n    valid_keys: [k-123]\n  - name: rate_limit\n    config:\n      limit: 1\n"})
	if w := do(app.router, "GET", "/api/v1/names/hello", "", "", nil); w.Code != 401 {
		t.Fatalf("no key: got %d, want 401", w.Code)
	}
	if w := do(app.router, "GET", "/api/v1/names/hello", "", "", map[string]string{"X-API-Key": "k-123"}); w.Code != 200 {
		t.Fatalf("first keyed request: got %d, want 200: %s", w.Code, w.Body.String())
	}
	if w := do(app.router, "GET", "/api/v1/names/hello", "", "", map[string]string{"X-API-Key": "k-123"}); w.Code != 429 {
		t.Fatalf("second keyed request: got %d, want 429", w.Code)
	}
}

// D46: two blueprints that declare one middleware differently each guard
// their own paths; neither declaration is dropped.
func TestTwoBlueprintsDeclaringOneMiddlewareEachGuardTheirOwnPaths(t *testing.T) {
	app := newNamesApp(t, nil, map[string]string{
		"shop":    "  - name: ApiKeyAuthMiddleware\n    includes: [/api/v1/shop/*]\n    config:\n      api_keys: [k1]\n",
		"reports": "  - name: ApiKeyAuthMiddleware\n    includes: [/api/v1/reports/*]\n    config:\n      api_keys: [k2]\n",
	})
	for _, c := range []struct {
		path, key string
		want      int
	}{
		{"/api/v1/shop/hello", "k1", 200},
		{"/api/v1/shop/hello", "k2", 401},
		{"/api/v1/reports/hello", "k2", 200},
		{"/api/v1/reports/hello", "k1", 401},
	} {
		if w := do(app.router, "GET", c.path, "", "", map[string]string{"X-API-Key": c.key}); w.Code != c.want {
			t.Errorf("%s with %s: got %d, want %d: %s", c.path, c.key, w.Code, c.want, w.Body.String())
		}
	}
}

// The .NET tutorial's D16, in Go too: a post-request entry keeps to its
// includes.
func TestAPostRequestEntryKeepsToItsIncludes(t *testing.T) {
	app := newNamesApp(t, nil, map[string]string{
		"shop":    "  - name: MeterUsage\n    type: post-request\n    activity: WriteAuditLog\n    includes: [/api/v1/shop/*]\n",
		"reports": "",
	})
	for _, path := range []string{"/api/v1/reports/hello", "/api/v1/shop/hello"} {
		if w := do(app.router, "GET", path, "", "", nil); w.Code != 200 {
			t.Fatalf("%s: got %d: %s", path, w.Code, w.Body.String())
		}
	}
	if got := app.audits(); len(got) != 1 || got[0] != "/api/v1/shop/hello" {
		t.Fatalf("recorded %v, want only /api/v1/shop/hello", got)
	}
}
