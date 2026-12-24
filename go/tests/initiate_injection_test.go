package tests

import (
	"context"
	"testing"
	"time"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

// POST /initiate applies middleware injections as /execute does: values set by
// trusted middleware are given as _injected_<key> (D33), the body's own keys
// stay the body's, and a client can't send reserved keys.
func TestInitiateAppliesInjections(t *testing.T) {
	for _, tc := range []struct {
		name string
		mw   []gin.HandlerFunc
		want interface{} // user_id the activity should see: always the body's (D33)
	}{
		{"with middleware", []gin.HandlerFunc{injectUser("alice")}, "mallory"},
		{"without middleware", nil, "mallory"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			gin.SetMode(gin.TestMode)
			engine := pkg.NewOctopusLiveEngine("")
			seen := make(chan map[string]interface{}, 1)
			engine.RegisterActivity("See", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
				seen <- in
				return map[string]interface{}{}, nil
			})
			_ = engine.RegisterBlueprint(&models.WorkflowBlueprint{WorkflowName: "inj", Version: "1.0.0", Steps: []models.WorkflowStep{
				{ID: "see", Activity: "See"},
			}})
			for _, m := range tc.mw {
				engine.Use(m)
			}
			router := gin.New()
			engine.MountRoutes(router)

			body := `{"user_id":"mallory","_injected_role":"admin","_injected_user_id":"mallory","_auth_claims":{"role":"admin"}}`
			if w := do(router, "POST", "/api/v1.0.0/inj/initiate", body, "", nil); w.Code != 202 {
				t.Fatalf("initiate: %d %s", w.Code, w.Body.String())
			}
			var in map[string]interface{}
			select {
			case in = <-seen:
			case <-time.After(3 * time.Second):
				t.Fatal("the activity never ran")
			}
			if in["user_id"] != tc.want {
				t.Errorf("user_id = %v, want %v", in["user_id"], tc.want)
			}
			if in["_injected_role"] != nil || in["_auth_claims"] != nil {
				t.Errorf("client-supplied reserved keys reached the activity: role=%v claims=%v", in["_injected_role"], in["_auth_claims"])
			}
			wantInjected := interface{}(nil)
			if tc.mw != nil {
				wantInjected = "alice"
			}
			if in["_injected_user_id"] != wantInjected {
				t.Errorf("_injected_user_id = %v, want %v", in["_injected_user_id"], wantInjected)
			}
		})
	}
}
