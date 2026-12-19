package tests

import (
	"context"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg"
)

// newRoleEngine loads a blueprint whose middlewares are mwBlock.
func newRoleEngine(t *testing.T, mwBlock string) *gin.Engine {
	t.Helper()
	gin.SetMode(gin.TestMode)
	dir := t.TempDir()
	bp := "workflow_name: reports\nversion: \"1.0.0\"\nmiddlewares:\n" + mwBlock +
		"api:\n  - route: /api/v1.0.0/reports/list\n    method: GET\n    steps:\n      - id: list\n        activity: List\n        is_output: true\n"
	if err := os.WriteFile(filepath.Join(dir, "reports.yaml"), []byte(bp), 0o644); err != nil {
		t.Fatal(err)
	}
	engine := pkg.NewOctopusLiveEngine("")
	engine.RegisterActivity("List", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		return map[string]interface{}{"reports": []interface{}{}}, nil
	})
	if err := engine.LoadBlueprintsFromDirectory(dir); err != nil {
		t.Fatal(err)
	}
	router := gin.New()
	engine.MountRoutes(router)
	return router
}

const reportsURL = "/api/v1.0.0/reports/list"

// Without a bearer middleware the roles come from the header the blueprint
// names (D31), and match exactly.
func TestRoleAuthorizationReadsTheHeaderWithoutClaims(t *testing.T) {
	r := newRoleEngine(t, "  - name: RoleAuthorization\n    config:\n      required_roles: [auditor]\n      roles_header: X-User-Roles\n")
	cases := map[string]int{
		"auditor":         200,
		"viewer, auditor": 200,
		"":                403,
		"viewer":          403,
		"Auditor":         403,
		"auditors":        403,
		"admin":           403, // no role passes every check
	}
	for roles, want := range cases {
		hdr := map[string]string{}
		if roles != "" {
			hdr["X-User-Roles"] = roles
		}
		if w := do(r, "GET", reportsURL, "", "", hdr); w.Code != want {
			t.Errorf("X-User-Roles %q: got %d, want %d (%s)", roles, w.Code, want, w.Body.String())
		}
	}
}

// With verified claims, only the claims' roles count: the header can't add one.
func TestRoleAuthorizationTrustsOnlyTheClaimsWhenThereAreSome(t *testing.T) {
	r := newRoleEngine(t, "  - name: BearerAuthAndClaimsMiddleware\n    config:\n      jwt_secret: role-test-secret\n"+
		"  - name: RoleAuthorization\n    config:\n      required_roles: [auditor]\n      roles_header: X-Roles\n")
	later := float64(time.Now().Add(time.Hour).Unix())
	bearer := func(claims map[string]interface{}) map[string]string {
		claims["exp"] = later
		return map[string]string{"Authorization": "Bearer " + hs256(t, claims, "role-test-secret", "HS256")}
	}

	if w := do(r, "GET", reportsURL, "", "", bearer(map[string]interface{}{"sub": "a", "roles": []interface{}{"viewer", "auditor"}})); w.Code != 200 {
		t.Errorf("roles claim with auditor: got %d", w.Code)
	}
	if w := do(r, "GET", reportsURL, "", "", bearer(map[string]interface{}{"sub": "a", "role": "auditor"})); w.Code != 200 {
		t.Errorf("role claim auditor: got %d", w.Code)
	}
	hdr := bearer(map[string]interface{}{"sub": "a"})
	hdr["X-Roles"] = "auditor"
	if w := do(r, "GET", reportsURL, "", "", hdr); w.Code != 403 {
		t.Errorf("a token without roles plus the roles header: got %d, want 403", w.Code)
	}
}
