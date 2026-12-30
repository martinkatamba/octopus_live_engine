package services

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"strings"
	"time"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/ports"
)

// A request a middleware refuses is a job of its own (D48), as on Python's
// engine and the core: a failed job job-mw-... with the guard's error and
// code, kept in the engine's store and listed with the other jobs. The
// answer carries its ID in X-Job-ID, and the request's context gets it as
// job_id, so the audit of an earlier middleware records it.

// RefusalStep is the step a refusal's job failed at.
const RefusalStep = "ingress_guards"

const (
	refusalRecorderKey = "octopus_refusal_recorder"
	mountedAsKey       = "octopus_mounted_middleware"
)

// MountedAs is the middleware a mounted handler is, and the blueprint that
// declared it.
type MountedAs struct {
	Name       string
	DeclaredBy string
}

// MarkMounted wraps a mounted middleware so a refusal knows whose it is.
func MarkMounted(h gin.HandlerFunc, name, declaredBy string) gin.HandlerFunc {
	at := MountedAs{Name: name, DeclaredBy: declaredBy}
	return func(c *gin.Context) {
		c.Set(mountedAsKey, at)
		h(c)
	}
}

// RefusalRecorder keeps refused requests as jobs in the store store()
// returns now; blueprints() gives the routes, to find the job's workflow.
func RefusalRecorder(store func() ports.IStateStore, blueprints func() []models.WorkflowBlueprint) gin.HandlerFunc {
	record := func(c *gin.Context, errName string, status int, message string) string {
		st := store()
		if st == nil {
			return ""
		}
		at, _ := c.Get(mountedAsKey)
		mounted, _ := at.(MountedAs)
		name := mounted.Name
		if name == "" {
			name = errName
		}
		b := make([]byte, 16)
		_, _ = rand.Read(b)
		jobID := "job-mw-" + hex.EncodeToString(b)
		now := time.Now().UTC().Format(time.RFC3339Nano)
		path, method := c.Request.URL.Path, c.Request.Method
		refusal := map[string]interface{}{
			"exception":   errName,
			"error":       errName,
			"status_code": status,
			"path":        path,
			"method":      method,
			"client_host": c.ClientIP(),
		}
		input := make(map[string]interface{}, len(refusal))
		for k, v := range refusal {
			input[k] = v
		}
		code, msg, typ := status, message, errName
		state := &models.ExecutionState{
			JobID:         jobID,
			WorkflowName:  workflowOf(blueprints(), method, path, mounted.DeclaredBy),
			Status:        models.StatusFailed,
			Route:         path,
			Method:        method,
			CurrentStepID: RefusalStep,
			Data:          refusal,
			Traces: []models.StepExecutionTrace{{
				StepID:       RefusalStep,
				ActivityName: name,
				Status:       "FAILED",
				InputPayload: input,
				ErrorMessage: message,
				Attempts:     1,
				StartedAt:    now,
				FinishedAt:   now,
			}},
			StartedAt:  now,
			FinishedAt: &now,
			ClientHost: c.ClientIP(),
			Error:      &msg,
			ErrorCode:  &code,
			ErrorType:  &typ,
			StatusCode: &code,
		}
		// A store that fails leaves the refusal unrecorded, never a
		// different answer.
		if err := st.SaveState(context.Background(), state); err != nil {
			return ""
		}
		return jobID
	}
	return func(c *gin.Context) {
		c.Set(refusalRecorderKey, record)
		c.Next()
	}
}

// recordRefusal keeps the refusal as a job, when the engine records them,
// and answers with its ID.
func recordRefusal(c *gin.Context, errName string, status int, message string) {
	if status < 400 {
		return
	}
	v, ok := c.Get(refusalRecorderKey)
	if !ok {
		return
	}
	record, ok := v.(func(*gin.Context, string, int, string) string)
	if !ok {
		return
	}
	if jobID := record(c, errName, status, message); jobID != "" {
		c.Header("X-Job-ID", jobID)
		c.Set("job_id", jobID)
	}
}

// workflowOf is the workflow whose route the request was for: a declared
// route that matches the path and method, else an engine route
// (/api/v<version>/<workflow>/...), else the declaring blueprint.
func workflowOf(blueprints []models.WorkflowBlueprint, method, path, declaredBy string) string {
	for _, bp := range blueprints {
		for _, ep := range bp.API {
			m := ep.Method
			if m == "" {
				m = "POST"
			}
			if strings.EqualFold(m, method) && pathMatches(ep.Route, path) {
				return bp.WorkflowName
			}
		}
	}
	parts := strings.Split(strings.Trim(path, "/"), "/")
	if len(parts) >= 3 && parts[0] == "api" && strings.HasPrefix(parts[1], "v") {
		for _, bp := range blueprints {
			if bp.WorkflowName == parts[2] {
				return bp.WorkflowName
			}
		}
	}
	return declaredBy
}

func pathMatches(route, path string) bool {
	want := strings.Split(strings.Trim(route, "/"), "/")
	got := strings.Split(strings.Trim(path, "/"), "/")
	if len(want) != len(got) {
		return false
	}
	for i, w := range want {
		param := (strings.HasPrefix(w, "{") && strings.HasSuffix(w, "}")) || strings.HasPrefix(w, ":")
		if param && got[i] != "" {
			continue
		}
		if w != got[i] {
			return false
		}
	}
	return true
}
