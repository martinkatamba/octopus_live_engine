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

// D27: ?raw=1 answers with the job's step traces. Their inputs mustn't carry
// what middleware set (_injected_*) or the token's claims (_auth_claims), as
// the job data in the same answer doesn't.
func TestRawAnswersLeaveInjectionsOutOfTheTraces(t *testing.T) {
	gin.SetMode(gin.TestMode)
	signIn := func(c *gin.Context) {
		c.Set("workflow_injections", map[string]interface{}{"user_id": "alice"})
		c.Set("auth_claims", map[string]interface{}{"sub": "alice", "email": "alice@example.com"})
		c.Next()
	}
	engine := pkg.NewOctopusLiveEngine("")
	engine.RegisterActivity("Who", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		_, claims := in["_auth_claims"]
		return map[string]interface{}{"saw_user": in["_injected_user_id"], "saw_claims": claims}, nil
	})
	step := models.WorkflowStep{ID: "who", Activity: "Who", IsOutput: true}
	if err := engine.RegisterBlueprint(&models.WorkflowBlueprint{
		WorkflowName: "whoami",
		Version:      "1.0.0",
		Steps:        []models.WorkflowStep{step},
		API:          []models.APIEndpointConfig{{Route: "/api/whoami", Method: "POST", Steps: []models.WorkflowStep{step}}},
	}); err != nil {
		t.Fatal(err)
	}
	engine.Use(signIn)
	router := gin.New()
	engine.MountRoutes(router)

	body := `{"user_id":"mallory","_injected_role":"admin","_auth_claims":"forged"}`
	post := func(t *testing.T, path string) map[string]interface{} {
		// From this machine: the tooling rule lets it see a raw answer (D47).
		w := do(router, "POST", path, body, "127.0.0.1:1234", nil)
		if w.Code != 200 {
			t.Fatalf("%s: %d %s", path, w.Code, w.Body.String())
		}
		var out map[string]interface{}
		if err := json.Unmarshal(w.Body.Bytes(), &out); err != nil {
			t.Fatal(err)
		}
		return out
	}

	t.Run("the activity still gets them", func(t *testing.T) {
		out := post(t, "/api/whoami")
		if out["saw_user"] != "alice" || out["saw_claims"] != true {
			t.Errorf("the activity saw user=%v claims=%v", out["saw_user"], out["saw_claims"])
		}
	})

	for _, path := range []string{"/api/v1.0.0/whoami/execute?raw=1", "/api/whoami?raw=1"} {
		t.Run(path, func(t *testing.T) {
			out := post(t, path)
			text, _ := json.Marshal(out)
			traces, _ := out["traces"].([]interface{})
			if len(traces) != 1 {
				t.Fatalf("want one trace: %s", text)
			}
			tr := traces[0].(map[string]interface{})
			in, _ := tr["input_payload"].(map[string]interface{})
			// What the client sent, never an injection (D33).
			if in["user_id"] != "mallory" {
				t.Errorf("trace input user_id = %v, want the client's mallory", in["user_id"])
			}
			outp, _ := tr["output_payload"].(map[string]interface{})
			if outp["saw_claims"] != true {
				t.Errorf("trace output saw_claims = %v, want true", outp["saw_claims"])
			}
			for _, leak := range []string{"_injected_", "_auth_claims", "alice@example.com", "forged"} {
				if strings.Contains(string(text), leak) {
					t.Errorf("the raw answer carries %s: %s", leak, text)
				}
			}
		})
	}
}
