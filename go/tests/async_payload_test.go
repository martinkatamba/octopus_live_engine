package tests

import (
	"context"
	"os"
	"path/filepath"
	"reflect"
	"sort"
	"sync"
	"testing"
	"time"

	"github.com/martinkatamba/octopus_live_engine/go/pkg"
)

const asyncPayloadBlueprint = `
workflow_name: async_payload
version: "1.0.0"
masking:
  fields: [password]
  mask_value: "[hidden]"
steps:
  - id: step_all
    activity: CaptureAll
    async: true
  - id: step_input
    activity: CaptureInput
    async: true
    input: [name, profile]
`

// A background step without input gets all the data except masked fields,
// and a masked field deeper in the data is masked (D25). With input it gets
// those fields as they are.
func TestBackgroundStepsNeverGetMaskedFields(t *testing.T) {
	var mu sync.Mutex
	seen := map[string]map[string]interface{}{}
	engine := pkg.NewOctopusLiveEngine("")
	for _, name := range []string{"CaptureAll", "CaptureInput"} {
		name := name
		engine.RegisterActivity(name, func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
			mu.Lock()
			seen[name] = in
			mu.Unlock()
			return map[string]interface{}{}, nil
		})
	}
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "async_payload.yaml"), []byte(asyncPayloadBlueprint), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := engine.LoadBlueprintsFromDirectory(dir); err != nil {
		t.Fatal(err)
	}

	profile := map[string]interface{}{"password": "s3cret", "city": "Kampala"}
	_, err := engine.ExecuteSync(context.Background(), "async_payload", map[string]interface{}{
		"job_id":             "job_async_payload",
		"name":               "Ada",
		"password":           "pw1",
		"_injected_password": "pw2",
		"profile":            profile,
	})
	if err != nil {
		t.Fatal(err)
	}
	waitUntil(t, "both background steps", 3*time.Second, func() bool {
		mu.Lock()
		defer mu.Unlock()
		return len(seen) == 2
	})
	mu.Lock()
	defer mu.Unlock()

	all := seen["CaptureAll"]
	if all["name"] != "Ada" {
		t.Fatalf("name: %v", all)
	}
	if _, ok := all["password"]; ok {
		t.Fatalf("password sent: %v", all)
	}
	if _, ok := all["_injected_password"]; ok {
		t.Fatalf("_injected_password sent: %v", all)
	}
	p, _ := all["profile"].(map[string]interface{})
	if p["password"] != "[hidden]" || p["city"] != "Kampala" {
		t.Fatalf("profile: %v", all["profile"])
	}

	withInput := seen["CaptureInput"]
	keys := make([]string, 0, len(withInput))
	for k := range withInput {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	if !reflect.DeepEqual(keys, []string{"job_id", "name", "profile"}) {
		t.Fatalf("input keys: %v", keys)
	}
	if !reflect.DeepEqual(withInput["profile"], profile) {
		t.Fatalf("input profile: %v", withInput["profile"])
	}
}
