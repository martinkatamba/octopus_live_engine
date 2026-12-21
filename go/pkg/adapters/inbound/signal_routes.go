package inbound

// D24: waiting for a signal. What the paused answer, the lookup, the signal
// and the webhook routes share; the routes are in RegisterLiveRoutesWithConfig.

import (
	"crypto/hmac"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/hex"
	"fmt"
	"log"
	"os"
	"strings"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/services"
)

// signalCaller is who calls a lookup or signal route, as the host read the
// request.
type signalCaller struct {
	// apiKeyOK: the request carries the engine API key, or the engine has
	// none and the tooling rule lets the caller in.
	apiKeyOK bool
	// claims are the verified claims an auth middleware recorded.
	claims map[string]interface{}
	// roles are the caller's roles (D31).
	roles []string
}

// newSignalCaller reads what middleware stored on the request: auth_claims,
// and roles (else the claims' roles or role).
func newSignalCaller(c *gin.Context, apiKeyOK bool) signalCaller {
	who := signalCaller{apiKeyOK: apiKeyOK}
	if v, ok := c.Get("auth_claims"); ok {
		who.claims, _ = v.(map[string]interface{})
	}
	listed := func(v interface{}) []string {
		switch r := v.(type) {
		case nil:
			return nil
		case []string:
			return append([]string{}, r...)
		case []interface{}:
			out := make([]string, 0, len(r))
			for _, i := range r {
				out = append(out, fmt.Sprint(i))
			}
			return out
		default:
			return []string{fmt.Sprint(r)}
		}
	}
	if v, ok := c.Get(services.CallerRoles); ok {
		switch v.(type) {
		case []string, []interface{}:
			who.roles = listed(v)
			return who
		}
	}
	if who.claims != nil {
		r, ok := who.claims["roles"]
		if !ok || r == nil {
			r = who.claims["role"]
		}
		who.roles = listed(r)
	}
	return who
}

// sub is the verified subject, or "".
func (w signalCaller) sub() string {
	s, _ := w.claims["sub"].(string)
	return s
}

func (w signalCaller) holdsAny(roles []string) bool {
	for _, r := range roles {
		for _, h := range w.roles {
			if r == h {
				return true
			}
		}
	}
	return false
}

// startedBy is the verified sub of whoever started the job, as it recorded
// it, or "".
func startedBy(state *models.ExecutionState) string {
	claims, _ := state.Data["_auth_claims"].(map[string]interface{})
	s, _ := claims["sub"].(string)
	return s
}

// currentWait is the wait a job is paused at, read from its blueprint.
func currentWait(bp *models.WorkflowBlueprint, state *models.ExecutionState) *models.SignalWait {
	if state.Status != models.StatusAwaitingSignal {
		return nil
	}
	if st := bp.FindStep(state.CurrentStepID); st != nil {
		return st.Wait()
	}
	return nil
}

// statusURL is where a job is looked up (D24): <prefix>/result/<job_id>.
func statusURL(bp *models.WorkflowBlueprint, jobID string) string {
	return fmt.Sprintf("%s/result/%s", bp.APIPrefix(), jobID)
}

// writePaused answers a job waiting for a signal (D24): 202 with where to
// look it up, the wait's name and when it times out, and output, what the
// route returned before the wait (a prompt to the client), when it returned
// something. Never a signal URL: whoever started the job mustn't be handed
// the means to approve it.
func writePaused(c *gin.Context, bp *models.WorkflowBlueprint, state *models.ExecutionState, output map[string]interface{}) {
	var waitingFor, expiresAt interface{}
	for i := len(state.Traces) - 1; i >= 0; i-- {
		if t := state.Traces[i]; t.Status == string(models.StatusAwaitingSignal) {
			waitingFor, expiresAt = t.OutputPayload["signal"], t.OutputPayload["expires_at"]
			break
		}
	}
	url := statusURL(bp, state.JobID)
	c.Header("Location", url)
	c.Header("X-Job-ID", state.JobID)
	c.Header("X-Execution-Status", string(state.Status))
	body := gin.H{
		"job_id":      state.JobID,
		"status":      state.Status,
		"waiting_for": waitingFor,
		"expires_at":  expiresAt,
		"status_url":  url,
	}
	if len(output) > 0 {
		body["output"] = output
	}
	c.JSON(202, body)
}

// atPath is the value at a dotted path in a JSON body (data.object.id).
func atPath(body map[string]interface{}, path string) (interface{}, bool) {
	var cur interface{} = body
	for _, part := range strings.Split(path, ".") {
		m, ok := cur.(map[string]interface{})
		if !ok {
			return nil, false
		}
		if cur, ok = m[part]; !ok {
			return nil, false
		}
	}
	return cur, true
}

// webhookVerified checks a webhook's request against the wait's verify, in
// constant time. The secret is read from its environment variable on each
// request; an unset or empty one refuses everything.
func webhookVerified(v *models.SignalVerify, c *gin.Context, raw []byte) bool {
	secret := os.Getenv(v.SecretEnv)
	if secret == "" {
		log.Printf("octopus: webhook verify: %s is not set, so every request is refused", v.SecretEnv)
		return false
	}
	given := strings.TrimSpace(c.GetHeader(v.Header))
	if v.Kind == models.VerifyAPIKey {
		return subtle.ConstantTimeCompare([]byte(given), []byte(secret)) == 1
	}
	given = strings.ToLower(strings.TrimPrefix(given, "sha256="))
	mac := hmac.New(sha256.New, []byte(secret))
	mac.Write(raw)
	want := hex.EncodeToString(mac.Sum(nil))
	return subtle.ConstantTimeCompare([]byte(given), []byte(want)) == 1
}
