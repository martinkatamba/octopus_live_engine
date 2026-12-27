package services

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"sync"

	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

// JobOrigin is the data key a job keeps who started it and what they sent
// (decision D32). Answers and the visualizer leave it out; activities see it.
const JobOrigin = "_job_origin"

// The refusals of a repeated job ID (decision D32).
const (
	JobIDInUse    = "JobIdInUse"
	JobIDReused   = "JobIdReused"
	JobInProgress = "JobInProgress"
)

var jobIDRefusalCodes = map[string]int{JobIDInUse: 409, JobIDReused: 422, JobInProgress: 409}

// JobIDRefusal is the error of a request refused for its repeated job ID
// (D32): nothing was run or saved, and nothing of the job it named is in it.
type JobIDRefusal struct {
	Type  string
	Code  int
	JobID string
	msg   string
}

func (e *JobIDRefusal) Error() string { return e.Type + ": " + e.msg }

// Detail is the refusal's message without its type.
func (e *JobIDRefusal) Detail() string { return e.msg }

func newJobIDRefusal(kind, jobID string) *JobIDRefusal {
	var msg string
	switch kind {
	case JobIDReused:
		msg = fmt.Sprintf("Job ID '%s' was already used for a different request.", jobID)
	case JobInProgress:
		msg = fmt.Sprintf("Job '%s' is still running.", jobID)
	default:
		msg = fmt.Sprintf("Job ID '%s' is already in use.", jobID)
	}
	return &JobIDRefusal{Type: kind, Code: jobIDRefusalCodes[kind], JobID: jobID, msg: msg}
}

// state is the refusal as a run's state: failed, never saved.
func (e *JobIDRefusal) state(workflowName string) *models.ExecutionState {
	msg, code, kind := e.msg, e.Code, e.Type
	return &models.ExecutionState{
		JobID: e.JobID, WorkflowName: workflowName, Status: models.StatusFailed,
		Error: &msg, ErrorCode: &code, ErrorType: &kind,
	}
}

// AsJobIDRefusal is the refusal err carries, or nil.
func AsJobIDRefusal(err error) *JobIDRefusal {
	var r *JobIDRefusal
	if errors.As(err, &r) {
		return r
	}
	return nil
}

// IsJobIDRefusal says whether a run's state is a refusal of its job ID (D32):
// its answer has no status, and the request gets no X-Execution-Status.
func IsJobIDRefusal(state *models.ExecutionState) bool {
	if state == nil || state.Status != models.StatusFailed || state.ErrorType == nil || state.ErrorCode == nil {
		return false
	}
	code, ok := jobIDRefusalCodes[*state.ErrorType]
	return ok && code == *state.ErrorCode
}

// RequestOrigin is who sent a request and what (D32). The caller is what
// auth middleware recorded (D30): _injected_auth, _injected_client_id and
// the verified claims' sub as user_id, each nil when nobody authenticated.
// The fingerprint is the SHA-256 of the client's fields as JSON with sorted
// keys: every key but job_id, client_ip, client_host, those starting with
// "_", which the engine and its middleware own, and those holding what
// middleware recorded for them, under _injected_<key> or in _auth_claims (a
// token's claims copied under their bare names, whose iat and exp change
// with every token). A file the request uploaded, one whose descriptor's id
// is listed under _uploads, counts without that id (D44).
func RequestOrigin(payload map[string]interface{}) map[string]interface{} {
	claims, _ := payload["_auth_claims"].(map[string]interface{})
	fromMiddleware := func(k string, v interface{}) bool {
		if injected, ok := payload["_injected_"+k]; ok && sameJSON(injected, v) {
			return true
		}
		claim, ok := claims[k]
		return ok && sameJSON(claim, v)
	}
	// A file the request uploaded counts as the client sent it: its
	// descriptor without the id the engine gave it, new with each upload (D44).
	listed := map[string]bool{}
	if ids, ok := payload[Uploads].([]interface{}); ok {
		for _, id := range ids {
			if s, ok := id.(string); ok {
				listed[s] = true
			}
		}
	}
	var asSent func(v interface{}) interface{}
	asSent = func(v interface{}) interface{} {
		switch d := v.(type) {
		case map[string]interface{}:
			if id, ok := d["id"].(string); ok && listed[id] {
				out := make(map[string]interface{}, len(d))
				for k, x := range d {
					if k != "id" {
						out[k] = x
					}
				}
				return out
			}
		case []interface{}:
			out := make([]interface{}, len(d))
			for i, x := range d {
				out[i] = asSent(x)
			}
			return out
		}
		return v
	}
	sent := make(map[string]interface{}, len(payload))
	for k, v := range payload {
		if strings.HasPrefix(k, "_") || k == "job_id" || k == "client_ip" || k == "client_host" || fromMiddleware(k, v) {
			continue
		}
		sent[k] = asSent(v)
	}
	raw, _ := json.Marshal(sent) // map keys come out sorted
	sum := sha256.Sum256(raw)
	var userID interface{}
	if claims != nil {
		userID = claims["sub"]
	}
	return map[string]interface{}{
		"caller": map[string]interface{}{
			"auth":      payload["_injected_"+CallerAuth],
			"client_id": payload["_injected_"+CallerClientID],
			"user_id":   userID,
		},
		"sha256": hex.EncodeToString(sum[:]),
	}
}

// sameJSON compares two values as JSON, so a job read back from a store
// (numbers as float64, lists as []interface{}) matches what a request sent.
func sameJSON(a, b interface{}) bool {
	ra, errA := json.Marshal(a)
	rb, errB := json.Marshal(b)
	return errA == nil && errB == nil && string(ra) == string(rb)
}

// jobClaims are the job IDs this process is running: claimed before a run,
// released when it ends or pauses.
type jobClaims struct {
	mu  sync.Mutex
	ids map[string]bool
}

func (c *jobClaims) release(jobID string) {
	c.mu.Lock()
	delete(c.ids, jobID)
	c.mu.Unlock()
}

// repeat is what a request with a job ID the engine already has gets: the
// first answer (state, err), or a refusal.
type repeat struct {
	state   *models.ExecutionState
	err     error
	refusal *JobIDRefusal
}

// claimJobID checks a job ID before a run (D32). A new ID is claimed for the
// run, which releases it when it ends or pauses, and nil comes back. An ID
// the engine already has (running here, in the replay cache, or in the job
// store) is a repeat: the first answer for the same caller sending the same
// request, a refusal otherwise. Nothing is run or saved for a repeat, so a
// stored job is never overwritten.
func (p *PipelineManager) claimJobID(ctx context.Context, bp *models.WorkflowBlueprint, jobID, idemKey,
	workflowName, route, method string, origin map[string]interface{}) *repeat {
	p.claims.mu.Lock()
	runningHere := p.claims.ids[jobID]
	existing, ok := p.idempotencyManager.Get(idemKey)
	if !ok {
		if st, err := p.stateStore.GetState(ctx, jobID); err == nil && st != nil {
			existing = st
		} else {
			existing = nil
		}
	}
	if existing == nil {
		if runningHere {
			// Claimed, not saved yet.
			p.claims.mu.Unlock()
			return &repeat{refusal: newJobIDRefusal(JobInProgress, jobID)}
		}
		p.claims.ids[jobID] = true
		p.claims.mu.Unlock()
		return nil
	}
	p.claims.mu.Unlock()

	refuse := func(kind string) *repeat { return &repeat{refusal: newJobIDRefusal(kind, jobID)} }
	// Another workflow's or route's job, or one stored before D32 (no origin
	// to compare): in use, and nothing about it is shown.
	samePlace := existing.WorkflowName == workflowName && existing.Route == route &&
		strings.EqualFold(existing.Method, method)
	first, hasOrigin := existing.Data[JobOrigin].(map[string]interface{})
	if !samePlace || !hasOrigin || !sameJSON(first["caller"], origin["caller"]) {
		return refuse(JobIDInUse)
	}
	if first["sha256"] != origin["sha256"] {
		return refuse(JobIDReused)
	}
	switch existing.Status {
	case models.StatusCompleted, models.StatusAwaitingSignal:
		// The paused answer again, as result/<job_id> gives it (D24).
		return &repeat{state: p.returned(existing, bp)}
	case models.StatusFailed, models.StatusRolledBack, models.StatusCancelled:
		// A failure is replayed too (D32 answer 3): the client sends a new ID
		// to try again.
		msg := "workflow failed"
		if existing.Error != nil && *existing.Error != "" {
			msg = *existing.Error
		}
		return &repeat{state: p.returned(existing, bp), err: errors.New(msg)}
	}
	return refuse(JobInProgress)
}

// withoutJobOrigin is a payload as the visualizer shows it: without the
// job's origin (D32).
func withoutJobOrigin(m map[string]interface{}) map[string]interface{} {
	if _, ok := m[JobOrigin]; !ok {
		return m
	}
	out := make(map[string]interface{}, len(m))
	for k, v := range m {
		if k != JobOrigin {
			out[k] = v
		}
	}
	return out
}
