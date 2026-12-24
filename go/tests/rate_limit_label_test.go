package tests

import (
	"context"
	"encoding/json"
	"strings"
	"testing"

	"github.com/martinkatamba/octopus_live_engine/go/pkg"
)

// The tutorial's 29: the visualizer's rate-limit label says the blueprint's
// limit, as the refusal's detail does, not a fixed "60 req/min".
func TestTheRateLimitLabelSaysTheBlueprintsLimit(t *testing.T) {
	e := pkg.NewOctopusLiveEngine("")
	bp := `workflow_name: hosts
version: "1.0.0"
middlewares:
  - name: RateLimitMiddleware
    limit: 5
    window_seconds: 30
    exceptions:
      - exception: RateLimitExceeded
        code: 429
        activity: AuditRate
api:
  - route: /api/v1/hosts/hello
    method: GET
    steps:
      - id: greet
        activity: Greet
`
	if err := loadYAML(t, e, bp); err != nil {
		t.Fatal(err)
	}
	route, method := "/api/v1/hosts/hello", "GET"
	d, err := e.VisualizerService.CompileX6Diagram(context.Background(), "hosts", nil, &route, &method)
	if err != nil {
		t.Fatal(err)
	}
	b, _ := json.Marshal(d)
	s := string(b)
	if !strings.Contains(s, "Quota: 5 req/30s") || strings.Contains(s, "60 req/min") {
		t.Fatalf("label not from the blueprint: %s", s)
	}
}
