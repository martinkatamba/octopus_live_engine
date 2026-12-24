package services

import (
	"context"
	"fmt"
	"log"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

// SignalPaths is the job data field that holds the job's own webhook URLs
// (D24), for activities that hand a provider its callback URL. Answers
// leave it out, like the injected fields.
const SignalPaths = "_signal_paths"

// earlySignal is a webhook's signal that came before its job reached the
// wait (D24).
type earlySignal struct {
	event   string
	data    map[string]interface{}
	by      map[string]interface{}
	expires time.Time
}

// webhookBook keeps webhook signals for a wait not reached yet, and the
// waits already taken (so a second delivery answers already_received), each
// until its retention ends: the wait's timeout_seconds, else an hour (a
// taken wait at least an hour). Keyed by bookKey. In memory: a restart
// forgets them.
type webhookBook struct {
	mu       sync.Mutex
	early    map[string]earlySignal
	received map[string]time.Time
}

func newWebhookBook() *webhookBook {
	return &webhookBook{early: map[string]earlySignal{}, received: map[string]time.Time{}}
}

// prune drops what is past its retention. Called with mu held.
func (b *webhookBook) prune() {
	now := time.Now()
	for k, e := range b.early {
		if !e.expires.After(now) {
			log.Printf("octopus: dropped an early webhook signal (%s) that no job reached in time", strings.ReplaceAll(k, "\x1f", " / "))
			delete(b.early, k)
		}
	}
	for k, until := range b.received {
		if !until.After(now) {
			delete(b.received, k)
		}
	}
}

// takenFor is how long a taken webhook wait is remembered at least (an
// hour), so a late duplicate on the shared URL answers already_received
// instead of being kept for a later job with the same correlation value.
const takenFor = time.Hour

// bookKey is a wait's key in the webhookBook: by its job (job:<id>) or by
// its correlation value (corr:<value>).
func bookKey(workflow, wait, kind, value string) string {
	return workflow + "\x1f" + wait + "\x1f" + kind + ":" + value
}

// waitKeys are the keys a suspended webhook wait is known by.
func waitKeys(s *models.Suspension) []string {
	keys := []string{bookKey(s.WorkflowName, s.Wait.Name, "job", s.JobID)}
	if s.Correlation != "" {
		keys = append(keys, bookKey(s.WorkflowName, s.Wait.Name, "corr", s.Correlation))
	}
	return keys
}

// CorrelationText is a correlation value as text: a string as it is, a
// number as written; "" for anything else.
func CorrelationText(v interface{}) string {
	switch x := v.(type) {
	case string:
		return x
	case int:
		return strconv.Itoa(x)
	case int64:
		return strconv.FormatInt(x, 10)
	case float64:
		return strconv.FormatFloat(x, 'f', -1, 64)
	}
	return ""
}

// correlationOf is the job's value for a webhook wait's correlate.job_field.
func correlationOf(data map[string]interface{}, w *models.SignalWait) string {
	if w == nil || w.Correlate == nil {
		return ""
	}
	return CorrelationText(data[w.Correlate.JobField])
}

func longer(a, b time.Duration) time.Duration {
	if a > b {
		return a
	}
	return b
}

// takeEarly is the early signal kept for this wait, if one came (D24): by
// the job, or by its correlation value. Called with the book held.
func (p *PipelineManager) takeEarly(bp *models.WorkflowBlueprint, state *models.ExecutionState, step *models.WorkflowStep, w *models.SignalWait) *earlySignal {
	if !w.IsWebhook() {
		return nil
	}
	b := p.webhooks
	b.prune()
	keys := []string{bookKey(bp.WorkflowName, w.Name, "job", state.JobID)}
	if v := correlationOf(state.Data, w); v != "" {
		keys = append(keys, bookKey(bp.WorkflowName, w.Name, "corr", v))
	}
	var found *earlySignal
	for _, k := range keys {
		if e, ok := b.early[k]; ok && found == nil {
			e := e
			found = &e
		}
	}
	if found == nil {
		return nil
	}
	until := time.Now().Add(longer(takenFor, time.Duration(models.SignalRetentionSecs(step.TimeoutSeconds))*time.Second))
	for _, k := range keys {
		delete(b.early, k)
		b.received[k] = until
	}
	return found
}

// receiveSignal puts a signal in the job's data and its trace: what the
// steps after the wait read.
func receiveSignal(state *models.ExecutionState, stepID, name string, data, by map[string]interface{}, timedOut bool) {
	now := models.NowUTC()
	state.Data["signal"] = map[string]interface{}{
		"name": name, "data": data, "by": by, "timed_out": timedOut, "received_at": now,
	}
	status := "SIGNAL_RECEIVED"
	if timedOut {
		status = "SIGNAL_TIMED_OUT"
	}
	state.Traces = append(state.Traces, models.StepExecutionTrace{
		StepID: stepID, Status: status, InputPayload: map[string]interface{}{"signal": name, "data": data, "by": by},
		StartedAt: now, FinishedAt: now,
	})
}

// taken records that a wait was taken (D24): its timer stops, and a webhook
// wait is remembered, so a late or second delivery answers already_received.
// Called with the book held.
func (p *PipelineManager) taken(susp *models.Suspension) {
	p.timersMu.Lock()
	if t, ok := p.timers[susp.JobID]; ok {
		t.Stop()
		delete(p.timers, susp.JobID)
	}
	p.timersMu.Unlock()
	if !susp.Wait.IsWebhook() {
		return
	}
	var left time.Duration
	if susp.Deadline != nil {
		left = time.Until(*susp.Deadline)
	}
	until := time.Now().Add(longer(takenFor, left))
	for _, k := range waitKeys(susp) {
		p.webhooks.received[k] = until
	}
}

// signalPaths are the job's own webhook URLs (D24), by wait name.
func signalPaths(bp *models.WorkflowBlueprint, jobID string) map[string]interface{} {
	paths := map[string]interface{}{}
	for _, st := range bp.AllSteps() {
		if w := st.Wait(); w.IsWebhook() {
			paths[w.Name] = fmt.Sprintf("%s/webhook/%s/%s", bp.APIPrefix(), w.Name, jobID)
		}
	}
	return paths
}

// DeliverWebhook delivers a webhook's signal the route has verified (D24):
// it takes the wait of the job it names or correlates to and resumes the
// job in the background, or keeps it for a job that hasn't reached the wait
// yet; jobID is the job whose wait it took. An error means the job named
// doesn't exist or belongs to another workflow.
func (p *PipelineManager) DeliverWebhook(ctx context.Context, d models.WebhookDelivery) (outcome models.WebhookOutcome, jobID string, err error) {
	var key string
	switch {
	case d.JobID != "":
		key = bookKey(d.WorkflowName, d.Wait.Name, "job", d.JobID)
	case d.Correlation != "":
		key = bookKey(d.WorkflowName, d.Wait.Name, "corr", d.Correlation)
	default:
		return 0, "", fmt.Errorf("a webhook signal needs its job's URL, or a correlate value")
	}
	// The job's own URL names a job of this workflow. The job is stored from
	// the request that starts it, before an activity can hand its URL out,
	// so an unknown job is a URL built wrong: it answers 404, not a kept
	// signal that tells the provider all is well (the tutorial's 35).
	var stored *models.ExecutionState
	if d.JobID != "" {
		st, err := p.stateStore.GetState(ctx, d.JobID)
		if err != nil || st == nil {
			return 0, "", fmt.Errorf("no job %q: a job's own webhook URL names a job that has started", d.JobID)
		}
		stored = st
	}
	if stored != nil && stored.WorkflowName != d.WorkflowName {
		return 0, "", fmt.Errorf("job %q doesn't belong to workflow %q", d.JobID, d.WorkflowName)
	}

	b := p.webhooks
	b.mu.Lock()
	b.prune()
	list, err := p.suspensions.List(ctx)
	if err != nil {
		b.mu.Unlock()
		return 0, "", err
	}
	var waiting *models.Suspension
	for _, s := range list {
		if s.WorkflowName == d.WorkflowName && s.Wait.IsWebhook() && s.Wait.Name == d.Wait.Name &&
			((d.JobID != "" && s.JobID == d.JobID) || (d.JobID == "" && s.Correlation == d.Correlation)) {
			waiting = s
			break
		}
	}
	// A wait kept by another engine on the store (D38) isn't in this one's
	// memory: the job's own URL looks in the store too.
	candidate := ""
	if waiting != nil {
		candidate = waiting.JobID
	} else if d.JobID != "" && p.waitStore() != nil {
		candidate = d.JobID
	}
	// Taking is atomic: of two deliveries, one gets the wait.
	if candidate != "" {
		susp, terr := p.takeWait(ctx, candidate)
		if terr == nil && susp != nil &&
			!(susp.WorkflowName == d.WorkflowName && susp.Wait.IsWebhook() && susp.Wait.Name == d.Wait.Name) {
			p.putBack(ctx, susp)
			susp = nil
		}
		if terr == nil && susp != nil {
			p.taken(susp)
			b.mu.Unlock()
			by := map[string]interface{}{"source": "webhook", "name": d.Wait.Name}
			go func() {
				_, _ = p.resumeTaken(context.Background(), susp, d.Event, d.Data, by, false)
			}()
			return models.WebhookAccepted, susp.JobID, nil
		}
	}
	defer b.mu.Unlock()

	if _, ok := b.received[key]; ok {
		return models.WebhookAlreadyReceived, "", nil
	}
	if _, ok := b.early[key]; ok {
		return models.WebhookAlreadyReceived, "", nil
	}
	// The job is past the wait (it ended, or the wait was signalled or timed
	// out before this engine started remembering).
	if stored != nil {
		past := stored.Status == models.StatusCompleted || stored.Status == models.StatusFailed ||
			stored.Status == models.StatusRolledBack || stored.Status == models.StatusCancelled
		for _, t := range stored.Traces {
			past = past || (t.StepID == d.StepID && (t.Status == "SIGNAL_RECEIVED" || t.Status == "SIGNAL_TIMED_OUT"))
		}
		if past {
			return models.WebhookAlreadyReceived, "", nil
		}
	}
	// Early: kept until the job reaches the wait.
	b.early[key] = earlySignal{
		event: d.Event, data: d.Data,
		by:      map[string]interface{}{"source": "webhook", "name": d.Wait.Name},
		expires: time.Now().Add(time.Duration(models.SignalRetentionSecs(d.TimeoutSeconds)) * time.Second),
	}
	return models.WebhookKept, "", nil
}
