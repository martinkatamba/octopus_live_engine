package tests

// API keys from OCTOPUS_API_KEYS, when the blueprint gives none (after D30).
// Not parallel: the cases set the process environment.

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

func envKeysBlueprint(config string) string {
	return `
workflow_name: partners
version: "1.0.0"
middlewares:
  - name: ApiKeyAuthMiddleware
    ` + config + `
api:
  - route: /api/v1/partner/orders
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
`
}

func loadErr(t *testing.T, yaml string) error {
	t.Helper()
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "bp.yaml"), []byte(yaml), 0o644); err != nil {
		t.Fatal(err)
	}
	return pkg.NewOctopusLiveEngine("").LoadBlueprintsFromDirectory(dir)
}

func TestAPIKeysComeFromTheEnvironmentWhenTheBlueprintGivesNone(t *testing.T) {
	t.Setenv(models.APIKeysEnv, "partner-acme=k-91be42, checkout-web=k-7f3a9c==")

	// No keys in the blueprint: the environment's, each known by its name.
	app := newD30App(t, envKeysBlueprint("excludes: [/health]"))
	w := app.call("POST", "/api/v1/partner/orders", map[string]string{"X-API-Key": "k-7f3a9c=="})
	if w.Code != 200 {
		t.Fatalf("got %d: %s", w.Code, w.Body.String())
	}
	got := body(t, w)
	if got["_injected_client_id"] != "checkout-web" || got["_injected_auth"] != "api_key" {
		t.Fatalf("caller: %v", got)
	}
	for _, hdr := range []map[string]string{{"X-API-Key": "k-nope"}, {}} {
		if w := app.call("POST", "/api/v1/partner/orders", hdr); w.Code != 401 {
			t.Fatalf("%v: got %d", hdr, w.Code)
		}
	}

	// Keys in the blueprint win.
	app = newD30App(t, envKeysBlueprint("config: {api_keys: {own: k-own}}"))
	if w := app.call("POST", "/api/v1/partner/orders", map[string]string{"X-API-Key": "k-own"}); w.Code != 200 {
		t.Fatalf("own key: got %d", w.Code)
	}
	if w := app.call("POST", "/api/v1/partner/orders", map[string]string{"X-API-Key": "k-91be42"}); w.Code != 401 {
		t.Fatalf("env key with blueprint keys: got %d", w.Code)
	}

	// A bad variable is refused at load, without showing a key; not when the
	// blueprint gives its own keys.
	t.Setenv(models.APIKeysEnv, "partner-acme=k-91be42,k-7f3a9c")
	err := loadErr(t, envKeysBlueprint("excludes: [/health]"))
	if err == nil || !strings.Contains(err.Error(), "OCTOPUS_API_KEYS: entry 2 has no name") {
		t.Fatalf("want a load refusal, got %v", err)
	}
	if strings.Contains(err.Error(), "k-7f3a9c") || strings.Contains(err.Error(), "k-91be42") {
		t.Fatalf("the message shows a key: %v", err)
	}
	if err := loadErr(t, envKeysBlueprint("config: {api_keys: [k-own]}")); err != nil {
		t.Fatalf("blueprint keys: %v", err)
	}

	// Unset or blank: no keys, as before.
	t.Setenv(models.APIKeysEnv, "")
	app = newD30App(t, envKeysBlueprint("excludes: [/health]"))
	if w := app.call("POST", "/api/v1/partner/orders", map[string]string{"X-API-Key": "k-91be42"}); w.Code != 401 {
		t.Fatalf("no keys: got %d", w.Code)
	}
}

func TestBadAPIKeysInTheEnvironmentAreRefusedWithoutShowingAKey(t *testing.T) {
	named, err := models.ParseAPIKeysEnv(" a = k1, b=s3cr3t==,, ")
	if err != nil || len(named) != 2 || named[0] != (models.NamedKey{Name: "a", Key: "k1"}) ||
		named[1] != (models.NamedKey{Name: "b", Key: "s3cr3t=="}) {
		t.Fatalf("got %v, %v", named, err)
	}
	for env, want := range map[string]string{
		"a=k1,s3cr3t-key":           "entry 2 has no name",
		"=s3cr3t-key":               "entry 1 has no name",
		"a=k1, b= ":                 `"b" is empty`,
		"a=s3cr3t:":                 `"a" has an empty role`,
		"a=s3cr3t:x:y":              `"a" has a role holding`,
		"a=s3cr3t|key":              `"a" holds ':' or '|'`,
		"a=k1,a=s3cr3t-key":         `"a" is given twice`,
		"a=s3cr3t-key,b=s3cr3t-key": `"a" and "b" are the same key`,
	} {
		_, err := models.ParseAPIKeysEnv(env)
		if err == nil || !strings.HasPrefix(err.Error(), "OCTOPUS_API_KEYS: ") || !strings.Contains(err.Error(), want) {
			t.Fatalf("%q: got %v", env, err)
		}
		if strings.Contains(err.Error(), "s3cr3t") || strings.Contains(err.Error(), "k1") {
			t.Fatalf("%q: the message shows a key: %v", env, err)
		}
	}
	// Keys in the config win, even an empty list.
	if _, named, _ := models.ParseAPIKeysFrom(map[string]interface{}{"api_keys": []interface{}{}}, "a=k1"); len(named) != 0 {
		t.Fatalf("env keys used despite api_keys: %v", named)
	}
}
