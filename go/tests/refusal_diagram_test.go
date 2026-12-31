package tests

import (
	"context"
	"testing"

	"github.com/martinkatamba/octopus_live_engine/go/pkg"
)

// The tutorial's D31 and #40: a request a middleware refuses is drawn with
// the guards failed, not passed, whatever the guard's exceptions name.
func TestARefusedRequestDrawsTheGuardsFailed(t *testing.T) {
	var engine *pkg.OctopusLiveEngine
	app := newD30App(t, d30Blueprint("", ""), func(e *pkg.OctopusLiveEngine) { engine = e })

	w := app.call("POST", "/api/v1/checkout/orders", nil)
	if w.Code != 401 {
		t.Fatalf("got %d: %s", w.Code, w.Body.String())
	}
	jobID := w.Header().Get("X-Job-ID")
	route, method := "/api/v1/checkout/orders", "POST"
	d, err := engine.VisualizerService.CompileX6Diagram(context.Background(), "checkout", &jobID, &route, &method)
	if err != nil {
		t.Fatal(err)
	}
	if got := guardsStatus(t, d); got != "FAILED" {
		t.Fatalf("the guards are drawn %q, want FAILED", got)
	}

	// A request let through draws them passed.
	ok := app.call("POST", "/api/v1/checkout/orders", map[string]string{
		"X-API-Key":     "k-91be42",
		"Authorization": d30Token(t, map[string]interface{}{"sub": "u-1"}),
	})
	okID := ok.Header().Get("X-Job-ID")
	d, err = engine.VisualizerService.CompileX6Diagram(context.Background(), "checkout", &okID, &route, &method)
	if err != nil {
		t.Fatal(err)
	}
	if got := guardsStatus(t, d); got != "COMPLETED" {
		t.Fatalf("the guards are drawn %q for a request let through, want COMPLETED", got)
	}
}

func guardsStatus(t *testing.T, d map[string]interface{}) string {
	t.Helper()
	nodes, _ := d["nodes"].([]map[string]interface{})
	if nodes == nil {
		if raw, ok := d["nodes"].([]interface{}); ok {
			for _, n := range raw {
				if m, ok := n.(map[string]interface{}); ok {
					nodes = append(nodes, m)
				}
			}
		}
	}
	for _, n := range nodes {
		if n["id"] == "node__ingress_guards" {
			data, _ := n["data"].(map[string]interface{})
			s, _ := data["status"].(string)
			return s
		}
	}
	t.Fatalf("no guards node in %v", d["nodes"])
	return ""
}
