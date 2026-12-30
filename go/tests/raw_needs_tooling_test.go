package tests

import (
	"context"
	"encoding/json"
	"strings"
	"testing"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

// D47: on a declared route, ?raw=1 answers with the job's data and step
// traces only for a caller the tooling rule lets in. Anyone else gets the
// route's normal answer, as without ?raw.
func TestARawAnswerNeedsTheToolingRule(t *testing.T) {
	gin.SetMode(gin.TestMode)
	const remote, local = "203.0.113.5:4000", "127.0.0.1:4000"

	build := func(apiKey string, opts models.EngineOptions, authorizer func(*gin.Context) bool) *gin.Engine {
		engine := pkg.NewOctopusLiveEngine(apiKey)
		engine.SetOptions(opts)
		if authorizer != nil {
			engine.SetToolingAuthorizer(authorizer)
		}
		engine.RegisterActivity("Reserve", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
			return map[string]interface{}{"reservation_id": "res-1", "stock_left": 7}, nil
		})
		engine.RegisterActivity("Confirm", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
			return map[string]interface{}{"order_id": "o-1"}, nil
		})
		steps := []models.WorkflowStep{
			{ID: "reserve", Activity: "Reserve"},
			{ID: "confirm", Activity: "Confirm", IsOutput: true},
		}
		if err := engine.RegisterBlueprint(&models.WorkflowBlueprint{
			WorkflowName: "orders",
			Version:      "1.0.0",
			Steps:        steps,
			API:          []models.APIEndpointConfig{{Route: "/api/orders", Method: "POST", Steps: steps}},
		}); err != nil {
			t.Fatal(err)
		}
		router := gin.New()
		engine.MountRoutes(router)
		return router
	}
	raw := func(t *testing.T, r *gin.Engine, from string, hdr map[string]string) bool {
		t.Helper()
		w := do(r, "POST", "/api/orders?raw=1", `{}`, from, hdr)
		if w.Code != 200 {
			t.Fatalf("%d %s", w.Code, w.Body.String())
		}
		var out map[string]interface{}
		if err := json.Unmarshal(w.Body.Bytes(), &out); err != nil {
			t.Fatal(err)
		}
		_, isRaw := out["traces"]
		if !isRaw {
			if out["order_id"] != "o-1" || strings.Contains(w.Body.String(), "stock_left") {
				t.Errorf("want the route's normal answer, got %s", w.Body.String())
			}
		}
		return isRaw
	}

	t.Run("a caller the rule refuses gets the normal answer", func(t *testing.T) {
		if raw(t, build("", models.EngineOptions{}, nil), remote, nil) {
			t.Error("a remote caller got the raw answer")
		}
	})
	t.Run("a caller the rule lets in gets the raw answer", func(t *testing.T) {
		if !raw(t, build("", models.EngineOptions{}, nil), local, nil) {
			t.Error("from this machine")
		}
		if !raw(t, build("k", models.EngineOptions{}, nil), remote, map[string]string{"X-API-Key": "k"}) {
			t.Error("with the engine key")
		}
		if !raw(t, build("", models.EngineOptions{Tooling: models.ToolingOpen}, nil), remote, nil) {
			t.Error("with open tooling")
		}
	})
	t.Run("with the tooling disabled no one gets it", func(t *testing.T) {
		if raw(t, build("", models.EngineOptions{Tooling: models.ToolingDisabled}, nil), local, nil) {
			t.Error("from this machine")
		}
	})
	t.Run("a tooling authorizer decides", func(t *testing.T) {
		if !raw(t, build("", models.EngineOptions{}, func(*gin.Context) bool { return true }), remote, nil) {
			t.Error("an authorizer that allows")
		}
		if raw(t, build("", models.EngineOptions{}, func(*gin.Context) bool { return false }), local, nil) {
			t.Error("an authorizer that refuses")
		}
	})
}
