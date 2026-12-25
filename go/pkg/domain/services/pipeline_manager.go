package services

import (
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"reflect"
	"strings"
	"sync"
	"time"

	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/ports"
)

type PipelineManager struct {
	blueprintRepo      ports.IBlueprintRepository
	activityExecutor   ports.IActivityExecutor
	stateStore         ports.IStateStore
	asyncDispatcher    ports.IAsyncActivityDispatcher
	conditionEvaluator *ConditionEvaluator
	sagaManager        *SagaManager
	idempotencyManager *IdempotencyManager
	claims             jobClaims // job IDs running here (D32)
	options            models.EngineOptions

	// saveMu serialises persisting states with recording async outcomes, so
	// an async result is never overwritten by a stale save.
	suspensions ports.ISuspensionStore
	timersMu    sync.Mutex
	timers      map[string]*time.Timer // job id -> signal timeout
	// webhooks is held while a wait is taken or saved, so a webhook signal
	// and the job reaching its wait can't miss each other (D24).
	webhooks *webhookBook

	saveMu        sync.Mutex
	outcomesMu    sync.RWMutex
	asyncOutcomes map[string]asyncOutcome // jobID|stepID -> final async outcome
	outcomeOrder  []string
}

type asyncOutcome struct {
	result map[string]interface{}
	err    error
	at     string
}

func NewPipelineManager(
	repo ports.IBlueprintRepository,
	executor ports.IActivityExecutor,
	store ports.IStateStore,
) *PipelineManager {
	return NewPipelineManagerWithDispatcher(repo, executor, store, nil)
}

func NewPipelineManagerWithDispatcher(
	repo ports.IBlueprintRepository,
	executor ports.IActivityExecutor,
	store ports.IStateStore,
	dispatcher ports.IAsyncActivityDispatcher,
) *PipelineManager {
	p := &PipelineManager{
		blueprintRepo:      repo,
		activityExecutor:   executor,
		stateStore:         store,
		conditionEvaluator: NewConditionEvaluator(),
		sagaManager:        NewSagaManager(executor),
		idempotencyManager: NewIdempotencyManager(10000, 1*time.Hour),
		claims:             jobClaims{ids: map[string]bool{}},
		asyncOutcomes:      map[string]asyncOutcome{},
		suspensions:        newMemorySuspensions(),
		timers:             map[string]*time.Timer{},
		webhooks:           newWebhookBook(),
	}
	p.SetAsyncDispatcher(dispatcher)
	return p
}

func (p *PipelineManager) SetAsyncDispatcher(dispatcher ports.IAsyncActivityDispatcher) {
	p.asyncDispatcher = dispatcher
	if sd, ok := dispatcher.(ports.IStepAwareDispatcher); ok {
		sd.SetCompletionHook(p.onAsyncDone)
	}
}

// SetOptions applies engine options (see models.EngineOptions).
func (p *PipelineManager) SetOptions(opts models.EngineOptions) { p.options = opts }

func (p *PipelineManager) SetStateStore(store ports.IStateStore) {
	p.stateStore = store
	if p.waitStore() != nil {
		p.RestoreKeptWaits(context.Background())
	}
}

func (p *PipelineManager) ExecuteSync(
	ctx context.Context,
	workflowName string,
	payload map[string]interface{},
) (*models.ExecutionState, error) {
	return p.ExecuteEndpointSync(ctx, workflowName, nil, "", "", payload)
}

func (p *PipelineManager) ExecuteEndpointSync(
	ctx context.Context,
	workflowName string,
	endpoint *models.APIEndpointConfig,
	route string,
	method string,
	payload map[string]interface{},
) (*models.ExecutionState, error) {
	return p.runJob(ctx, workflowName, endpoint, route, method, payload, nil, false)
}

// runJob runs a job; answered is the code its request was already answered
// with (202 for /initiate), nil when none was. claimed: the job ID was
// already checked and claimed (D32), as /initiate does before its run.
func (p *PipelineManager) runJob(
	ctx context.Context,
	workflowName string,
	endpoint *models.APIEndpointConfig,
	route string,
	method string,
	payload map[string]interface{},
	answered *int,
	claimed bool,
) (*models.ExecutionState, error) {
	pipelineStartTime := time.Now()
	bp, err := p.blueprintRepo.GetBlueprint(ctx, workflowName)
	if err != nil {
		return nil, fmt.Errorf("workflow blueprint '%s' not found: %w", workflowName, err)
	}

	jobID := ""
	if j, ok := payload["job_id"].(string); ok && j != "" {
		jobID = j
	} else {
		jobID = NewJobID()
	}

	// Job ids double as idempotency keys; scope them so a reused id can
	// never replay another workflow's or route's response.
	idemKey := workflowName + "|" + method + "|" + route + "|" + jobID
	if endpoint != nil {
		idemKey = workflowName + "|" + strings.ToUpper(endpoint.Method) + "|" + endpoint.Route + "|" + jobID
	}

	stepsToRun := bp.Steps
	if endpoint != nil && len(endpoint.Steps) > 0 {
		stepsToRun = endpoint.Steps
	} else if len(stepsToRun) == 0 && len(bp.API) > 0 && len(bp.API[0].Steps) > 0 {
		stepsToRun = bp.API[0].Steps
	}

	reqRoute := route
	if reqRoute == "" && endpoint != nil {
		reqRoute = endpoint.Route
	}
	reqMethod := method
	if reqMethod == "" && endpoint != nil {
		reqMethod = endpoint.Method
	}

	// A job ID the engine already has replays or is refused (D32).
	origin := RequestOrigin(payload)
	if !claimed {
		if r := p.claimJobID(ctx, bp, jobID, idemKey, workflowName, reqRoute, reqMethod, origin); r != nil {
			if r.refusal != nil {
				return r.refusal.state(workflowName), r.refusal
			}
			return r.state, r.err
		}
	}
	// Released when the run ends or pauses.
	defer p.claims.release(jobID)

	clientHost := clientHostOf(payload)

	state := &models.ExecutionState{
		JobID:        jobID,
		WorkflowName: workflowName,
		Status:       models.StatusRunning,
		Route:        reqRoute,
		Method:       reqMethod,
		ClientHost:   clientHost,
		TotalSteps:   len(stepsToRun),
		Data:         make(map[string]interface{}),
		Traces:       make([]models.StepExecutionTrace, 0),
		StartedAt:    models.NowUTC(),
		StatusCode:   answered,
	}
	if endpoint != nil {
		// The route's own code, until the job records what it answered (D29).
		state.RouteStatusCode = endpoint.StatusCode
		if state.RouteStatusCode == 0 {
			state.RouteStatusCode = 200
		}
	}

	// Merge initial payload
	for k, v := range payload {
		state.Data[k] = v
	}
	state.Data["job_id"] = jobID
	state.Data[JobOrigin] = origin
	// The job's own webhook URLs (D24), for activities that hand a provider
	// its callback URL.
	if paths := signalPaths(bp, jobID); len(paths) > 0 {
		state.Data[SignalPaths] = paths
	} else {
		delete(state.Data, SignalPaths)
	}

	_ = p.save(ctx, state, bp)
	_ = p.stateStore.PublishEvent(ctx, jobID, models.LiveEvent{
		Event: "workflow_started",
		Data:  p.snapshot(state, bp),
	})

	return p.runSteps(ctx, bp, state, stepsToRun, 0, nil, pipelineStartTime, idemKey)
}

// runSteps executes steps[stepIndex:] for an execution (new or resumed). It
// returns the masked view (see returned).
func (p *PipelineManager) runSteps(
	ctx context.Context,
	bp *models.WorkflowBlueprint,
	state *models.ExecutionState,
	steps []models.WorkflowStep,
	stepIndex int,
	sagaActions []SagaAction,
	pipelineStartTime time.Time,
	idemKey string,
) (result *models.ExecutionState, err error) {
	defer func() {
		if result != nil {
			result = p.returned(result, bp)
		}
	}()
	jobID := state.JobID

	for stepIndex < len(steps) {
		step := steps[stepIndex]
		state.CurrentIndex = stepIndex
		state.CurrentStepID = step.ID

		// Pause until a signal arrives (or the step's timeout passes),
		// unless a webhook's signal came first (D24).
		if wait := step.Wait(); wait != nil {
			p.webhooks.mu.Lock()
			if early := p.takeEarly(bp, state, &step, wait); early != nil {
				p.webhooks.mu.Unlock()
				receiveSignal(state, step.ID, early.event, early.data, early.by, false)
				stepIndex++
				continue
			}
			out, err := p.suspend(ctx, bp, state, &step, wait, steps[stepIndex+1:], sagaActions, idemKey)
			p.webhooks.mu.Unlock()
			return out, err
		}

		// Pre-execution delay
		if step.DelaySeconds > 0 {
			time.Sleep(time.Duration(step.DelaySeconds * float64(time.Second)))
		}

		// Early termination / settlement
		if step.Terminate || step.Settle {
			reason := step.Reason
			if reason == "" {
				reason = "Workflow settled gracefully"
			}
			out := p.maskPayload(map[string]interface{}{"settled": true, "reason": reason}, bp, &step)
			if step.StatusCode != nil {
				// The code a declared route answers with (decision D29).
				out["status_code"] = *step.StatusCode
			}
			trace := models.StepExecutionTrace{
				StepID:        step.ID,
				ActivityName:  models.SettleActivity,
				Status:        "COMPLETED",
				OutputPayload: out,
				StartedAt:     models.NowUTC(),
				FinishedAt:    models.NowUTC(),
			}
			state.Traces = append(state.Traces, trace)
			state.Status = models.StatusCompleted
			break
		}

		// Declarative compensation trigger
		if step.Compensate || step.Rollback || step.TriggerCompensation {
			reason := step.Reason
			if reason == "" {
				reason = fmt.Sprintf("Declarative compensation triggered at step '%s'", step.ID)
			}
			// D34: the blueprint's own reason, shown, with the step's
			// status_code (400-599), else 500.
			compensated, code := "Compensated", 500
			if step.StatusCode != nil {
				code = *step.StatusCode
			}
			state.Error = &reason
			state.ErrorType = &compensated
			state.ErrorCode = &code
			state.Status = models.StatusRolledBack

			if bp.CompensationMode == "async" {
				actionsCopy := append([]SagaAction{}, sagaActions...)
				for i := len(actionsCopy) - 1; i >= 0; i-- {
					action := actionsCopy[i]
					if p.asyncDispatcher != nil {
						p.asyncDispatcher.Dispatch(ctx, action.Compensation, action.Payload, jobID, "saga_"+action.StepID, p.activityExecutor)
					} else {
						go func(act SagaAction) {
							bgCtx := context.Background()
							_, _ = p.activityExecutor.ExecuteActivity(bgCtx, act.Compensation, act.Payload)
						}(action)
					}
				}
			} else {
				p.compensate(ctx, state, sagaActions)
			}

			now := models.NowUTC()
			state.FinishedAt = &now
			state.DurationMs = float64(time.Since(pipelineStartTime).Microseconds()) / 1000.0
			state.RecordAnswerCode()
			_ = p.save(ctx, state, bp)
			_ = p.stateStore.PublishEvent(ctx, jobID, models.LiveEvent{
				Event: "workflow_rolled_back",
				Data:  p.snapshot(state, bp),
			})
			return state, fmt.Errorf("%s", reason)
		}

		// Evaluate branching condition if present
		hasBranches := len(step.GetThenSteps()) > 0 || len(step.GetElseSteps()) > 0 || step.Condition != nil || step.Conditions != nil || step.BranchingStep != ""
		if hasBranches {
			evalResult := p.conditionEvaluator.EvaluateStep(&step, state.Data)
			var branchSteps []models.WorkflowStep
			branch := "else"
			if evalResult {
				branchSteps = step.GetThenSteps()
				branch = "then"
			} else {
				branchSteps = step.GetElseSteps()
			}
			if len(branchSteps) == 0 {
				branch = "skip"
			}
			// Record the verdict so the visualizer shows the path taken, even
			// when no branch step runs (a false condition without else).
			runsWork := step.Activity != "" || step.Loop != nil || step.ForEach != nil
			skipped := runsWork && !evalResult
			if !runsWork || skipped {
				out := map[string]interface{}{"result": evalResult, "branch": branch}
				if skipped {
					out["skipped"] = true
				}
				now := models.NowUTC()
				state.Traces = append(state.Traces, models.StepExecutionTrace{
					StepID: step.ID, ActivityName: "condition", Status: "COMPLETED",
					InputPayload:  p.maskPayload(p.conditionEvaluator.ConditionFields(&step, state.Data), bp, &step),
					OutputPayload: out, StartedAt: now, FinishedAt: now,
				})
			}

			if len(branchSteps) > 0 {
				newSteps := append([]models.WorkflowStep{}, steps[:stepIndex+1]...)
				newSteps = append(newSteps, branchSteps...)
				newSteps = append(newSteps, steps[stepIndex+1:]...)
				steps = newSteps
				state.TotalSteps = len(steps)
			}

			// A false condition gates the step's own work (decision D1).
			if !runsWork || skipped {
				stepIndex++
				continue
			}
		}

		// Loop execution
		if step.Loop != nil || step.ForEach != nil {
			// A failed item fails the step with the item's own error, which
			// the step's exceptions, the middlewares' and the global handler
			// map as for any step (the tutorial's 23).
			if itemErr := p.executeLoopStep(ctx, &step, state, bp); itemErr != nil {
				return p.failStep(ctx, state, bp, &step, itemErr, sagaActions, pipelineStartTime)
			}
			// A loop step is compensated like any other (the tutorial's 24).
			if step.Compensation != "" {
				sagaActions = append(sagaActions, SagaAction{
					StepID:       step.ID,
					Compensation: step.Compensation,
					Payload:      copyMap(state.Data),
				})
			}
			stepIndex++
			continue
		}

		// Activity Execution (Sync or Async)
		if step.Activity != "" {
			if step.Async || step.IsAsync {
				p.dispatchAsyncActivity(ctx, &step, state, bp)
			} else {
				_ = p.stateStore.PublishEvent(ctx, jobID, models.LiveEvent{
					Event: "step_started",
					Data: map[string]interface{}{
						"step_id":     step.ID,
						"activity":    step.Activity,
						"index":       stepIndex,
						"total_steps": state.TotalSteps,
					},
				})

				startT := time.Now()
				outPayload, actErr, attempts := p.runActivity(ctx, &step, bp, step.Activity, state.Data)
				duration := float64(time.Since(startT).Microseconds()) / 1000.0

				trace := models.StepExecutionTrace{
					StepID:        step.ID,
					ActivityName:  step.Activity,
					Attempts:      attempts,
					InputPayload:  p.maskPayload(state.Data, bp, &step),
					OutputPayload: p.maskPayload(outPayload, bp, &step),
					StartedAt:     startT.UTC().Format(time.RFC3339Nano),
					FinishedAt:    models.NowUTC(),
					DurationMs:    duration,
				}

				if actErr != nil {
					trace.Status = "FAILED"
					trace.ErrorMessage = actErr.Error()
					state.Traces = append(state.Traces, trace)
					return p.failStep(ctx, state, bp, &step, actErr, sagaActions, pipelineStartTime)
				}

				trace.Status = "COMPLETED"
				state.Traces = append(state.Traces, trace)

				// Merge output to workflow data
				for k, v := range outPayload {
					state.Data[k] = v
				}

				if step.IsOutput || step.Output || state.OutputData == nil {
					state.OutputData = copyMap(outPayload)
				}

				if step.Compensation != "" {
					sagaActions = append(sagaActions, SagaAction{
						StepID:       step.ID,
						Compensation: step.Compensation,
						Payload:      copyMap(state.Data),
					})
				}

				_ = p.stateStore.PublishEvent(ctx, jobID, models.LiveEvent{
					Event: "step_completed",
					Data:  trace,
				})
			}
		}

		// A pivot is the point of no return: once it has run, earlier steps
		// are no longer compensated if a later step fails.
		if step.Pivot && len(sagaActions) > 0 {
			sagaActions = nil
			state.Traces = append(state.Traces, models.StepExecutionTrace{
				StepID: step.ID + ".pivot", ActivityName: "pivot", Status: "COMPLETED",
				OutputPayload: map[string]interface{}{"compensations_cleared": true},
				StartedAt:     models.NowUTC(), FinishedAt: models.NowUTC(),
			})
		}

		// Handle jump by step index
		if step.JumpToStepIndex != nil && *step.JumpToStepIndex >= 0 && *step.JumpToStepIndex < len(steps) {
			stepIndex = *step.JumpToStepIndex
			continue
		}
		if step.RewindToStepIndex != nil && *step.RewindToStepIndex >= 0 && *step.RewindToStepIndex < len(steps) {
			stepIndex = *step.RewindToStepIndex
			continue
		}

		// Handle named jump_to
		if step.JumpTo != "" {
			targetIdx := -1
			for i, s := range steps {
				if s.ID == step.JumpTo {
					targetIdx = i
					break
				}
			}
			if targetIdx >= 0 {
				stepIndex = targetIdx
				continue
			}
		}

		stepIndex++
	}

	if state.Status == models.StatusRunning {
		state.Status = models.StatusCompleted
	}
	if state.OutputData == nil {
		state.OutputData = copyMap(state.Data)
	}
	now := models.NowUTC()
	state.FinishedAt = &now
	state.DurationMs = float64(time.Since(pipelineStartTime).Microseconds()) / 1000.0
	state.RecordAnswerCode()
	p.idempotencyManager.Set(idemKey, replayCopy(state))
	_ = p.save(ctx, state, bp)

	_ = p.stateStore.PublishEvent(ctx, jobID, models.LiveEvent{
		Event: "workflow_completed",
		Data:  p.snapshot(state, bp),
	})

	return state, nil
}

func (p *PipelineManager) dispatchAsyncActivity(ctx context.Context, step *models.WorkflowStep, state *models.ExecutionState, bp *models.WorkflowBlueprint) {
	dispatcherType := "IN_MEMORY"
	if p.asyncDispatcher != nil {
		dispatcherType = p.asyncDispatcher.GetDispatcherType()
	}

	trace := models.StepExecutionTrace{
		StepID:        step.ID,
		ActivityName:  step.Activity,
		Status:        "ASYNC_DISPATCHED",
		IsAsync:       true,
		InputPayload:  p.maskPayload(state.Data, bp, step),
		OutputPayload: p.maskPayload(map[string]interface{}{"async_dispatched": true, "dispatcher": dispatcherType}, bp, step),
		StartedAt:     models.NowUTC(),
		FinishedAt:    models.NowUTC(),
	}
	state.Traces = append(state.Traces, trace)

	dataCopy := p.asyncPayload(step, state.Data, bp)
	trace.InputPayload = MaskPayload(dataCopy, nil, "")
	state.Traces[len(state.Traces)-1] = trace
	actName := step.Activity
	switch d := p.asyncDispatcher.(type) {
	case ports.IStepAwareDispatcher:
		d.DispatchStep(ctx, step, dataCopy, state.JobID, p.activityExecutor)
	case nil:
		jobID, stepCopy := state.JobID, *step
		go func() {
			out, err, _ := p.runActivity(context.Background(), &stepCopy, bp, actName, dataCopy)
			p.onAsyncDone(jobID, stepCopy.ID, actName, out, err)
		}()
	default:
		d.Dispatch(ctx, actName, dataCopy, state.JobID, step.ID, p.activityExecutor)
	}
}

// executeLoopStep runs the step's activity for each item. An item failure
// fails the step (and the workflow) unless the loop sets continue_on_error.
func (p *PipelineManager) executeLoopStep(ctx context.Context, step *models.WorkflowStep, state *models.ExecutionState, bp *models.WorkflowBlueprint) error {
	loopCfg := step.Loop
	if loopCfg == nil {
		loopCfg = step.ForEach
	}
	if loopCfg == nil {
		return nil
	}

	var items []interface{}
	itemsField, _ := loopCfg["items_field"].(string)
	if itemsField == "" {
		itemsField, _ = loopCfg["items"].(string)
	}
	if itemsField != "" {
		if rawVal, exists := state.Data[itemsField]; exists {
			items = toInterfaceSlice(rawVal)
		}
	} else if rawList, ok := loopCfg["items"].([]interface{}); ok {
		items = rawList
	}

	maxIter := 100
	if n := models.ToInt(loopCfg["max_iterations"]); n > 0 {
		maxIter = n
	}
	continueOnError, _ := loopCfg["continue_on_error"].(bool)
	itemVarName, _ := loopCfg["item_variable"].(string)
	if itemVarName == "" {
		itemVarName = "item"
	}

	// collect names a data field for the per-item outcomes (D22).
	collectField, _ := loopCfg["collect"].(string)
	collectField = strings.TrimSpace(collectField)
	collected := &loopCollector{succeeded: []interface{}{}, failed: []interface{}{}}

	loopResults := []interface{}{}
	failures := []string{}
	startT := models.NowUTC()
	for i, item := range items {
		if i >= maxIter {
			break
		}
		itemPayload := copyMap(state.Data)
		itemPayload["_item"] = item
		itemPayload["_index"] = i
		itemPayload[itemVarName] = item

		if step.Activity == "" {
			continue
		}
		out, err, _ := p.runActivity(ctx, step, bp, step.Activity, itemPayload)
		if err != nil {
			failures = append(failures, fmt.Sprintf("item %d: %v", i, err))
			collected.fail(i, item, err.Error())
			if !continueOnError {
				collected.write(collectField, state.Data)
				state.Traces = append(state.Traces, models.StepExecutionTrace{
					StepID: step.ID, ActivityName: step.Activity, Status: "FAILED",
					InputPayload: p.maskPayload(itemPayload, bp, step), ErrorMessage: err.Error(),
					StartedAt: startT, FinishedAt: models.NowUTC(),
				})
				// The item's own error, so it maps as a step's does.
				return err
			}
			loopResults = append(loopResults, map[string]interface{}{"_error": err.Error(), "_index": i})
			continue
		}
		loopResults = append(loopResults, out)
		collected.succeed(i, item, out)
		for k, v := range out {
			state.Data[k] = v
		}
	}

	state.Data[fmt.Sprintf("%s_results", step.ID)] = loopResults
	collected.write(collectField, state.Data)
	trace := models.StepExecutionTrace{
		StepID:        step.ID,
		ActivityName:  step.Activity,
		Status:        "COMPLETED",
		InputPayload:  p.maskPayload(state.Data, bp, step),
		OutputPayload: p.maskPayload(map[string]interface{}{"iterations": len(loopResults), "results": loopResults, "failures": failures}, bp, step),
		StartedAt:     startT,
		FinishedAt:    models.NowUTC(),
	}
	state.Traces = append(state.Traces, trace)
	return nil
}

// loopCollector keeps a loop's per-item outcomes for its collect field
// (decision D22): {"total", "succeeded": [{"index", "item", "output"}],
// "failed": [{"index", "item", "error"}]}, in item order.
type loopCollector struct {
	succeeded []interface{}
	failed    []interface{}
}

func (c *loopCollector) succeed(index int, item interface{}, output map[string]interface{}) {
	c.succeeded = append(c.succeeded, map[string]interface{}{"index": index, "item": item, "output": copyMap(output)})
}

func (c *loopCollector) fail(index int, item interface{}, message string) {
	c.failed = append(c.failed, map[string]interface{}{"index": index, "item": item, "error": message})
}

// write puts the outcomes so far in field of the job's data, if the loop
// names one.
func (c *loopCollector) write(field string, data map[string]interface{}) {
	if field == "" {
		return
	}
	data[field] = map[string]interface{}{
		"total":     len(c.succeeded) + len(c.failed),
		"succeeded": append([]interface{}{}, c.succeeded...),
		"failed":    append([]interface{}{}, c.failed...),
	}
}

func toInterfaceSlice(v interface{}) []interface{} {
	if list, ok := v.([]interface{}); ok {
		return list
	}
	rv := reflect.ValueOf(v)
	if rv.Kind() != reflect.Slice && rv.Kind() != reflect.Array {
		return nil
	}
	out := make([]interface{}, rv.Len())
	for i := range out {
		out[i] = rv.Index(i).Interface()
	}
	return out
}

// retryable reports whether a failed attempt is tried again (D35): not
// when the error carries a 4xx status of its own (a validation or
// authorization error), nor when an `exceptions` entry that names its type
// (the step's, then a middleware's; not a catch-all or the global handler)
// gives it a 4xx code. Before D35 that entry's code didn't count, so a
// declined card was charged max_attempts times before it answered 402 (the
// tutorial's 8).
func (p *PipelineManager) retryable(step *models.WorkflowStep, bp *models.WorkflowBlueprint, err error) bool {
	var mwErr *OctopusMiddlewareError
	if errors.As(err, &mwErr) && mwErr.Code >= 400 && mwErr.Code < 500 {
		return false
	}
	if errors.Is(err, context.Canceled) {
		return false
	}
	if ec := p.findExceptionEntry(step, bp, err, false); ec != nil && ec.Code >= 400 && ec.Code < 500 {
		return false
	}
	return true
}

// runActivity executes an activity honouring the step's timeout_seconds and
// retry_policy (sync steps default to a single attempt).
func (p *PipelineManager) runActivity(ctx context.Context, step *models.WorkflowStep, bp *models.WorkflowBlueprint, name string, input map[string]interface{}) (map[string]interface{}, error, int) {
	rp := models.StepRetryPolicy(step, models.RetryPolicy{MaxAttempts: 1, InitialInterval: 200 * time.Millisecond, BackoffCoefficient: 2})
	delay := rp.InitialInterval
	var out map[string]interface{}
	var err error
	attempt := 0
	for attempt < rp.MaxAttempts {
		attempt++
		out, err = p.runOnce(ctx, step, name, input)
		if err == nil || !p.retryable(step, bp, err) || attempt >= rp.MaxAttempts {
			break
		}
		select {
		case <-ctx.Done():
			return nil, ctx.Err(), attempt
		case <-time.After(delay):
		}
		delay = time.Duration(float64(delay) * rp.BackoffCoefficient)
		if rp.MaximumInterval > 0 && delay > rp.MaximumInterval {
			delay = rp.MaximumInterval
		}
	}
	return out, err, attempt
}

func (p *PipelineManager) runOnce(ctx context.Context, step *models.WorkflowStep, name string, input map[string]interface{}) (map[string]interface{}, error) {
	if step == nil || step.TimeoutSeconds <= 0 {
		return p.activityExecutor.ExecuteActivity(ctx, name, input)
	}
	tctx, cancel := context.WithTimeout(ctx, time.Duration(step.TimeoutSeconds)*time.Second)
	defer cancel()
	type result struct {
		out map[string]interface{}
		err error
	}
	done := make(chan result, 1)
	go func() {
		out, err := p.activityExecutor.ExecuteActivity(tctx, name, input)
		done <- result{out, err}
	}()
	select {
	case r := <-done:
		return r.out, r.err
	case <-tctx.Done():
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		// The activity keeps running until it honours its context; the step
		// fails now instead of hanging the request.
		return nil, &OctopusMiddlewareError{Name: "ActivityTimeout", Code: 504,
			Message: fmt.Sprintf("Activity '%s' did not finish within %ds.", name, step.TimeoutSeconds)}
	}
}

// compensate runs the compensations and merges their output into the job
// data, so the final state shows what was undone (decision D4).
//
// Each compensation leaves a trace, as the core's do and the reference
// lists: "<step>.compensation", COMPENSATED with its output, FAILED with its
// error, or SKIPPED when no activity has that name. A FAILED one makes the
// job compensation_failed (D34).
func (p *PipelineManager) compensate(ctx context.Context, state *models.ExecutionState, saga []SagaAction) {
	for i := len(saga) - 1; i >= 0; i-- {
		action := saga[i]
		if action.Compensation == "" {
			continue
		}
		start := time.Now()
		trace := models.StepExecutionTrace{
			StepID:       action.StepID + ".compensation",
			ActivityName: action.Compensation,
			InputPayload: action.Payload,
			StartedAt:    start.UTC().Format(time.RFC3339Nano),
		}
		if p.activityExecutor.HasActivity(action.Compensation) {
			trace.Attempts = 1
			out, err := p.activityExecutor.ExecuteActivity(ctx, action.Compensation, action.Payload)
			if err != nil {
				trace.Status = "FAILED"
				trace.ErrorMessage = fmt.Sprintf("compensation '%s' failed for step '%s': %v", action.Compensation, action.StepID, err)
			} else {
				trace.Status = "COMPENSATED"
				trace.OutputPayload = out
				for k, v := range out {
					state.Data[k] = v
				}
			}
		} else {
			trace.Status = "SKIPPED"
			trace.ErrorMessage = fmt.Sprintf("no activity named '%s' is registered", action.Compensation)
		}
		trace.FinishedAt = models.NowUTC()
		trace.DurationMs = float64(time.Since(start).Microseconds()) / 1000.0
		state.Traces = append(state.Traces, trace)
	}
}

// abort fails the execution outside the per-activity path (e.g. a loop),
// running registered compensations like an activity failure does.
func (p *PipelineManager) abort(ctx context.Context, state *models.ExecutionState, bp *models.WorkflowBlueprint, saga []SagaAction, err error, start time.Time) (*models.ExecutionState, error) {
	msg, code := err.Error(), 500
	state.Error, state.ErrorCode = &msg, &code
	var mwErr *OctopusMiddlewareError
	if errors.As(err, &mwErr) {
		code = mwErr.Code
		state.ErrorType = &mwErr.Name
	}
	state.Status = models.StatusFailed
	if len(saga) > 0 {
		p.compensate(ctx, state, saga)
		state.Status = models.StatusRolledBack
	}
	now := models.NowUTC()
	state.FinishedAt = &now
	state.DurationMs = float64(time.Since(start).Microseconds()) / 1000.0
	state.RecordAnswerCode()
	_ = p.save(ctx, state, bp)
	_ = p.stateStore.PublishEvent(ctx, state.JobID, models.LiveEvent{Event: "workflow_failed", Data: p.snapshot(state, bp)})
	return state, err
}

func (p *PipelineManager) InitiateAsync(
	ctx context.Context,
	workflowName string,
	payload map[string]interface{},
) (*models.ExecutionState, error) {
	return p.InitiateAsyncFrom(ctx, workflowName, "", "", payload)
}

// InitiateAsyncFrom is InitiateAsync recording the request's route and method
// on the job; the client host comes from the payload, as for ExecuteSync.
func (p *PipelineManager) InitiateAsyncFrom(
	ctx context.Context,
	workflowName, route, method string,
	payload map[string]interface{},
) (*models.ExecutionState, error) {
	bp, err := p.blueprintRepo.GetBlueprint(ctx, workflowName)
	if err != nil {
		return nil, fmt.Errorf("workflow blueprint '%s' not found: %w", workflowName, err)
	}
	// Work on a copy that carries the job id, so the returned id is the one
	// that actually runs and the caller's map is never shared.
	data := copyMap(payload)
	jobID, _ := data["job_id"].(string)
	if jobID == "" {
		jobID = NewJobID()
	}
	// The same check as a run's (D32); the run this starts only releases the
	// claim. A refusal is the error, a *JobIDRefusal.
	origin := RequestOrigin(data)
	idemKey := workflowName + "|" + method + "|" + route + "|" + jobID
	if r := p.claimJobID(ctx, bp, jobID, idemKey, workflowName, route, method, origin); r != nil {
		if r.refusal != nil {
			return nil, r.refusal
		}
		return p.snapshot(r.state, bp), nil
	}
	data["job_id"] = jobID
	data[JobOrigin] = origin
	accepted := 202 // /initiate answers 202 Accepted

	state := &models.ExecutionState{
		JobID:        jobID,
		WorkflowName: workflowName,
		Status:       models.StatusRunning,
		Route:        route,
		Method:       method,
		ClientHost:   clientHostOf(data),
		StartedAt:    models.NowUTC(),
		Data:         data,
		StatusCode:   &accepted,
	}
	_ = p.save(ctx, state, bp)

	// The run records the same origin, and the 202 /initiate answered with
	// (decision D29), so its saves keep them.
	go func() {
		code := accepted
		_, _ = p.runJob(context.Background(), workflowName, nil, route, method, copyMap(data), &code, true)
	}()
	return p.snapshot(state, bp), nil
}

func (p *PipelineManager) StreamEvents(ctx context.Context, jobID string) (<-chan models.LiveEvent, error) {
	ch, _, err := p.stateStore.SubscribeEvents(ctx, jobID)
	return ch, err
}

func (p *PipelineManager) GetExecutionState(ctx context.Context, jobID string) (*models.ExecutionState, error) {
	return p.stateStore.GetState(ctx, jobID)
}

func (p *PipelineManager) ListExecutionStates(ctx context.Context, workflowName string, limit int) ([]*models.ExecutionState, error) {
	return p.stateStore.ListStates(ctx, workflowName, limit)
}

// clientHostOf is where a request came from, as the host put it in the
// payload (client_host, else client_ip); 127.0.0.1 when it didn't.
func clientHostOf(payload map[string]interface{}) string {
	if ch, ok := payload["client_host"].(string); ok && ch != "" {
		return ch
	}
	if ci, ok := payload["client_ip"].(string); ok && ci != "" {
		return ci
	}
	return "127.0.0.1"
}

func copyMap(m map[string]interface{}) map[string]interface{} {
	cp := make(map[string]interface{})
	for k, v := range m {
		cp[k] = v
	}
	return cp
}

func (p *PipelineManager) findExceptionConfig(step *models.WorkflowStep, blueprint *models.WorkflowBlueprint, err error) *models.MiddlewareExceptionConfig {
	return p.findExceptionEntry(step, blueprint, err, true)
}

// findExceptionEntry is the entry that answers an error: the step's named
// entries, its catch-all, the middlewares' named entries, their catch-all,
// then the global handler. With catchAlls false, only the named entries
// (D35's retry rule, which a catch-all doesn't change).
func (p *PipelineManager) findExceptionEntry(step *models.WorkflowStep, blueprint *models.WorkflowBlueprint, err error, catchAlls bool) *models.MiddlewareExceptionConfig {
	if err == nil {
		return nil
	}

	errStr := err.Error()
	// The error's type names: each OctopusMiddlewareError in its Unwrap
	// chain, so a Cause counts as a base type (D14).
	var errTypes []string
	for e := err; e != nil; e = errors.Unwrap(e) {
		if mwErr, ok := e.(*OctopusMiddlewareError); ok && mwErr.Name != "" {
			errTypes = append(errTypes, mwErr.Name)
		}
	}
	isType := func(name string) bool {
		for _, t := range errTypes {
			if strings.EqualFold(name, t) {
				return true
			}
		}
		return false
	}

	// A named entry: the error's type, or a word of its message. A catch-all
	// is never named: `error` and `exception` used to match by message, so a
	// step's catch-all answered only for messages that happened to contain
	// the word, and `*` never (D36).
	named := func(ec models.MiddlewareExceptionConfig) bool {
		if isCatchAll(ec.Exception) {
			return false
		}
		return isType(ec.Exception) ||
			(ec.Exception != "" && strings.Contains(strings.ToLower(errStr), strings.ToLower(ec.Exception)))
	}

	// 1. The step's own entries: its named ones, then its catch-all (D36;
	// the tutorial's 37).
	if step != nil {
		for _, ec := range step.Exceptions {
			if named(ec) {
				return &ec
			}
		}
		if catchAlls {
			for _, ec := range step.Exceptions {
				if isCatchAll(ec.Exception) {
					return &ec
				}
			}
		}
	}

	// 2. Check workflow-level middleware exceptions
	if blueprint != nil {
		for _, mw := range blueprint.Middlewares {
			for _, ec := range mw.Exceptions {
				if named(ec) {
					return &ec
				}
			}
		}
		if !catchAlls {
			return nil
		}

		// 3. Middleware Wildcard '*'
		for _, mw := range blueprint.Middlewares {
			for _, ec := range mw.Exceptions {
				if isCatchAll(ec.Exception) {
					return &ec
				}
			}
		}

		// 4. Global Exception Handler (Declarative Safety Net)
		var gh *models.GlobalExceptionHandlerConfig
		if blueprint.ErrorHandling != nil && blueprint.ErrorHandling.GlobalHandler != nil {
			gh = blueprint.ErrorHandling.GlobalHandler
		} else if blueprint.GlobalExceptionHandler != nil {
			gh = blueprint.GlobalExceptionHandler
		}

		if gh != nil && gh.Activity != "" {
			code := gh.Code
			if code == 0 {
				code = 500
			}
			return &models.MiddlewareExceptionConfig{
				Exception: "*",
				Code:      code,
				Message:   gh.Message,
				Activity:  gh.Activity,
				IsAsync:   gh.GetIsAsync(),
				Headers:   gh.Headers,
			}
		}
	}
	return nil
}

func (p *PipelineManager) maskPayload(payload map[string]interface{}, bp *models.WorkflowBlueprint, step *models.WorkflowStep) map[string]interface{} {
	if bp == nil {
		return copyMap(payload)
	}
	fields, maskVal := bp.StepMaskConfig(step)
	return MaskPayload(payload, fields, maskVal)
}

// snapshot is a deep, redacted copy of the state for storage and events:
// readers never share memory with the running execution, and fields declared
// sensitive anywhere in the blueprint (including struct fields) are masked.
func (p *PipelineManager) snapshot(state *models.ExecutionState, bp *models.WorkflowBlueprint) *models.ExecutionState {
	fields, maskValue := bp.AllMaskFields()
	cp := *state
	cp.RouteOutput = nil
	cp.Data = MaskPayload(state.Data, fields, maskValue)
	if state.OutputData != nil {
		cp.OutputData = MaskPayload(state.OutputData, fields, maskValue)
	}
	cp.Traces = make([]models.StepExecutionTrace, len(state.Traces))
	for i, t := range state.Traces {
		// A step's own mask_value stays on its trace (the tutorial's 17).
		stepValue := bp.MaskValueForStepID(t.StepID)
		t.InputPayload = MaskPayload(t.InputPayload, fields, stepValue)
		t.OutputPayload = MaskPayload(t.OutputPayload, fields, stepValue)
		cp.Traces[i] = t
	}
	p.applyAsyncOutcomes(&cp, fields, maskValue)
	return &cp
}

// returned is what execute hands back: masked like the stored job (decision
// D5), plus the real output for a declared route's response. Activities
// always receive the real values.
func (p *PipelineManager) returned(state *models.ExecutionState, bp *models.WorkflowBlueprint) *models.ExecutionState {
	cp := p.snapshot(state, bp)
	if state.OutputData != nil {
		cp.RouteOutput = copyMap(state.OutputData)
	}
	return cp
}

func (p *PipelineManager) save(ctx context.Context, state *models.ExecutionState, bp *models.WorkflowBlueprint) error {
	p.saveMu.Lock()
	defer p.saveMu.Unlock()
	return p.stateStore.SaveState(ctx, p.snapshot(state, bp))
}

// applyAsyncOutcomes marks dispatched async steps with their final result.
func (p *PipelineManager) applyAsyncOutcomes(st *models.ExecutionState, fields []string, maskValue string) {
	p.outcomesMu.RLock()
	defer p.outcomesMu.RUnlock()
	for i, t := range st.Traces {
		if t.Status != "ASYNC_DISPATCHED" {
			continue
		}
		o, ok := p.asyncOutcomes[st.JobID+"|"+t.StepID]
		if !ok {
			continue
		}
		t.FinishedAt = o.at
		if o.err != nil {
			t.Status, t.ErrorMessage = "ASYNC_FAILED", o.err.Error()
		} else {
			t.Status, t.OutputPayload = "ASYNC_COMPLETED", MaskPayload(o.result, fields, maskValue)
		}
		st.Traces[i] = t
	}
}

// onAsyncDone records an async step's outcome and updates the stored job,
// so the visualizer shows ASYNC_COMPLETED / ASYNC_FAILED instead of
// ASYNC_DISPATCHED forever.
func (p *PipelineManager) onAsyncDone(jobID, stepID, activity string, result map[string]interface{}, err error) {
	if jobID == "" {
		return
	}
	p.saveMu.Lock()
	defer p.saveMu.Unlock()
	key := jobID + "|" + stepID
	p.outcomesMu.Lock()
	if _, seen := p.asyncOutcomes[key]; !seen {
		p.outcomeOrder = append(p.outcomeOrder, key)
		if len(p.outcomeOrder) > 2000 {
			delete(p.asyncOutcomes, p.outcomeOrder[0])
			p.outcomeOrder = p.outcomeOrder[1:]
		}
	}
	p.asyncOutcomes[key] = asyncOutcome{result: copyMapRecursive(result), err: err, at: models.NowUTC()}
	p.outcomesMu.Unlock()

	ctx := context.Background()
	stored, getErr := p.stateStore.GetState(ctx, jobID)
	if getErr != nil || stored == nil {
		return // the running execution applies it on its next save
	}
	var fields []string
	maskValue := ""
	if bp, bErr := p.blueprintRepo.GetBlueprint(ctx, stored.WorkflowName); bErr == nil {
		fields, maskValue = bp.AllMaskFields()
	}
	cp := *stored
	cp.Traces = append([]models.StepExecutionTrace(nil), stored.Traces...)
	p.applyAsyncOutcomes(&cp, fields, maskValue)
	_ = p.stateStore.SaveState(ctx, &cp)
}

// asyncPayload is what an async step receives (and a durable dispatcher
// stores): only the keys in step.Input when set, otherwise everything except
// fields declared sensitive, which are masked deeper in the data (D25).
func (p *PipelineManager) asyncPayload(step *models.WorkflowStep, data map[string]interface{}, bp *models.WorkflowBlueprint) map[string]interface{} {
	out := make(map[string]interface{})
	if len(step.Input) > 0 {
		for _, k := range step.Input {
			if v, ok := data[k]; ok {
				out[k] = v
			}
		}
		if v, ok := data["job_id"]; ok {
			out["job_id"] = v
		}
		return out
	}
	fields, maskValue := bp.AllMaskFields()
	sensitive := make(map[string]bool, len(fields))
	for _, f := range fields {
		sensitive[strings.ToLower(f)] = true
	}
	for k, v := range data {
		if !sensitive[strings.ToLower(k)] && !sensitive[strings.ToLower(strings.TrimPrefix(k, "_injected_"))] {
			out[k] = v
		}
	}
	if len(fields) == 0 {
		return out
	}
	return MaskPayload(out, fields, maskValue)
}

// NewJobID returns an unguessable execution id.
func NewJobID() string {
	b := make([]byte, 16)
	_, _ = rand.Read(b)
	b[6], b[8] = (b[6]&0x0f)|0x40, (b[8]&0x3f)|0x80
	return fmt.Sprintf("job_%x-%x-%x-%x-%x", b[0:4], b[4:6], b[6:8], b[8:10], b[10:])
}

// replayCopy keeps what an idempotent retry answers with (D6): the outcome,
// the data (which /execute returns) and the output (which a declared route
// returns), deep-copied, without the traces.
func replayCopy(state *models.ExecutionState) *models.ExecutionState {
	cp := *state
	cp.Data = copyMapRecursive(state.Data)
	cp.OutputData = copyMapRecursive(state.OutputData)
	cp.Traces = nil
	return &cp
}

// ErrNoSuspension / ErrSignalMismatch are returned by Signal.
var (
	ErrNoSuspension   = errors.New("no workflow is awaiting a signal for this job")
	ErrSignalMismatch = errors.New("the workflow is waiting for a different signal")
	// ErrSignalData starts the error for a signal whose data doesn't fit the
	// wait's fields (D37); the wait stays open. Match it with errors.Is.
	ErrSignalData = errors.New("SignalDataInvalid")
)

// SetSuspensionStore replaces where paused workflows are kept (default:
// in-memory). Call RestoreSuspensions after setting a durable store.
func (p *PipelineManager) SetSuspensionStore(store ports.ISuspensionStore) { p.suspensions = store }

func (p *PipelineManager) suspend(ctx context.Context, bp *models.WorkflowBlueprint, state *models.ExecutionState,
	step *models.WorkflowStep, wait *models.SignalWait, rest []models.WorkflowStep, saga []SagaAction, idemKey string) (*models.ExecutionState, error) {
	now := models.NowUTC()
	var expiresAt *string
	var expires interface{}
	if step.TimeoutSeconds > 0 {
		at := time.Now().UTC().Add(time.Duration(step.TimeoutSeconds) * time.Second).Format(time.RFC3339Nano)
		expiresAt, expires = &at, at
	}
	state.Status = models.StatusAwaitingSignal
	state.Traces = append(state.Traces, models.StepExecutionTrace{
		StepID: step.ID, Status: string(models.StatusAwaitingSignal),
		OutputPayload: map[string]interface{}{"signal": wait.Name, "timeout_seconds": step.TimeoutSeconds, "expires_at": expires},
		StartedAt:     now, FinishedAt: now,
	})

	data := state.Data
	if len(step.Input) > 0 { // keep only what the rest of the flow needs
		data = map[string]interface{}{"job_id": state.JobID}
		// And who started the job (D30, D32), so a lookup after the wait
		// still knows them.
		for _, k := range []string{"_auth_claims", JobOrigin} {
			if v, ok := state.Data[k]; ok {
				data[k] = v
			}
		}
		for _, k := range step.Input {
			if v, ok := state.Data[k]; ok {
				data[k] = v
			}
		}
	}
	susp := &models.Suspension{
		JobID: state.JobID, WorkflowName: state.WorkflowName, StepID: step.ID, Signal: wait.Name,
		Route: state.Route, Method: state.Method, IdemKey: idemKey, StartedAt: state.StartedAt,
		Steps: append([]models.WorkflowStep(nil), rest...), Data: copyMap(data),
		OutputData: copyMap(state.OutputData), Traces: append([]models.StepExecutionTrace(nil), state.Traces...),
		Wait: *wait, ExpiresAt: expiresAt,
	}
	if wait.IsWebhook() {
		susp.Correlation = correlationOf(state.Data, wait)
	}
	for _, a := range saga {
		susp.Compensations = append(susp.Compensations, models.CompensationRecord{StepID: a.StepID, Compensation: a.Compensation, Payload: a.Payload})
	}
	if step.TimeoutSeconds > 0 {
		deadline := time.Now().Add(time.Duration(step.TimeoutSeconds) * time.Second)
		susp.Deadline = &deadline
	}
	// Kept with the job, when the store can (D38), so a restart or another
	// engine on the store can still take it.
	p.keepWait(ctx, susp)
	if err := p.suspensions.Save(ctx, susp); err != nil {
		return p.abort(ctx, state, bp, saga, fmt.Errorf("suspending at '%s': %w", step.ID, err), time.Now())
	}
	p.scheduleTimeout(susp)
	state.RecordAnswerCode()
	_ = p.save(ctx, state, bp)
	_ = p.stateStore.PublishEvent(ctx, state.JobID, models.LiveEvent{Event: "workflow_suspended", Data: p.snapshot(state, bp)})
	return state, nil
}

func (p *PipelineManager) scheduleTimeout(susp *models.Suspension) {
	if susp.Deadline == nil {
		return
	}
	jobID, signal := susp.JobID, susp.Signal
	wait := time.Until(*susp.Deadline)
	if wait < 0 {
		wait = 0
	}
	p.timersMu.Lock()
	defer p.timersMu.Unlock()
	if t, ok := p.timers[jobID]; ok {
		t.Stop()
	}
	workflow := susp.WorkflowName
	var fire func()
	fire = func() {
		// A wait restored before its blueprint is loaded (D38) keeps
		// waiting for it rather than being lost.
		if bp, err := p.blueprintRepo.GetBlueprint(context.Background(), workflow); err != nil || bp == nil {
			p.timersMu.Lock()
			if _, ok := p.timers[jobID]; ok {
				p.timers[jobID] = time.AfterFunc(timeoutRetry, fire)
			}
			p.timersMu.Unlock()
			return
		}
		_, _ = p.resume(context.Background(), jobID, signal, nil, nil, true)
	}
	p.timers[jobID] = time.AfterFunc(wait, fire)
}

// StopTimers stops every signal timeout this engine started, as a process
// that ends does: with a store that keeps waits (D38), whichever engine
// starts on the store next restores them and their timeouts.
func (p *PipelineManager) StopTimers() {
	p.timersMu.Lock()
	defer p.timersMu.Unlock()
	for id, t := range p.timers {
		t.Stop()
		delete(p.timers, id)
	}
}

// restoredTimeoutGrace: a wait restored from the job store whose timeout
// passed while no engine ran times out this long after it is restored, so
// the host has time to register its activities and blueprints first (D38).
const restoredTimeoutGrace = 3 * time.Second

// timeoutRetry is how often a timeout whose workflow isn't loaded yet
// looks again (D38).
const timeoutRetry = time.Second

// waitStore is where the job store keeps waits (D38), or nil.
func (p *PipelineManager) waitStore() ports.IWaitStore {
	ws, _ := p.stateStore.(ports.IWaitStore)
	if k, ok := ws.(interface{ KeepsWaits() bool }); ok && !k.KeepsWaits() {
		return nil
	}
	return ws
}

// keepWait keeps a new wait in the job store too, when the store can (D38).
// A store that fails leaves it in memory only, as before.
func (p *PipelineManager) keepWait(ctx context.Context, susp *models.Suspension) {
	susp.Kept = false
	ws := p.waitStore()
	if ws == nil {
		return
	}
	body, err := json.Marshal(susp)
	if err == nil {
		err = ws.SaveWait(ctx, susp.JobID, susp.WorkflowName, string(body))
	}
	if err != nil {
		fmt.Printf("⚠️ [OCTOPUS] job %s: the store couldn't keep its wait, so a restart loses it: %v\n", susp.JobID, err)
		return
	}
	susp.Kept = true
}

// takeWait takes the job's wait: from memory, and from the job store when
// it keeps waits (D38). A wait another engine on the store took isn't this
// engine's to resume.
func (p *PipelineManager) takeWait(ctx context.Context, jobID string) (*models.Suspension, error) {
	mem, merr := p.suspensions.Take(ctx, jobID)
	if merr != nil {
		mem = nil
	}
	ws := p.waitStore()
	if ws == nil || (mem != nil && !mem.Kept) {
		if mem == nil {
			return nil, ErrNoSuspension
		}
		return mem, nil
	}
	body, ok, err := ws.TakeWait(ctx, jobID)
	switch {
	case err != nil:
		// The store is down: the copy in memory, if there is one.
		fmt.Printf("⚠️ [OCTOPUS] job %s: taking its kept wait: %v\n", jobID, err)
		if mem == nil {
			return nil, ErrNoSuspension
		}
		return mem, nil
	case !ok:
		return nil, ErrNoSuspension
	case mem != nil:
		return mem, nil
	}
	var susp models.Suspension
	if err := json.Unmarshal([]byte(body), &susp); err != nil {
		return nil, fmt.Errorf("job %s: its kept wait can't be read: %w", jobID, err)
	}
	susp.Kept = true
	return &susp, nil
}

// putBack puts back a wait that was taken but not used (the wrong signal,
// data that doesn't fit), in memory and in the store if it was kept there.
func (p *PipelineManager) putBack(ctx context.Context, susp *models.Suspension) {
	if susp.Kept {
		p.keepWait(ctx, susp)
	}
	_ = p.suspensions.Save(ctx, susp)
}

// RestoreKeptWaits reads back the waits the job store keeps (D38) and starts
// their timers, so a job paused before a restart can still be signalled or
// time out. Called whenever a store is set; returns how many.
func (p *PipelineManager) RestoreKeptWaits(ctx context.Context) int {
	ws := p.waitStore()
	if ws == nil {
		return 0
	}
	bodies, err := ws.ListWaits(ctx)
	if err != nil {
		fmt.Printf("⚠️ [OCTOPUS] reading the store's kept waits: %v\n", err)
		return 0
	}
	restored := 0
	for _, body := range bodies {
		var susp models.Suspension
		if err := json.Unmarshal([]byte(body), &susp); err != nil {
			fmt.Printf("⚠️ [OCTOPUS] a kept wait can't be read; it stays in the store: %v\n", err)
			continue
		}
		susp.Kept = true
		if susp.Deadline != nil {
			if earliest := time.Now().Add(restoredTimeoutGrace); susp.Deadline.Before(earliest) {
				susp.Deadline = &earliest
			}
		}
		if p.suspensions.Save(ctx, &susp) == nil {
			p.scheduleTimeout(&susp)
			restored++
		}
	}
	return restored
}

// Signal resumes a workflow paused at an await_signal step. data is the
// signal's (untrusted) content, available to later steps as signal.data;
// by is optional trusted identity (e.g. auth claims) as signal.by. An empty
// name matches whatever the workflow is waiting for.
func (p *PipelineManager) Signal(ctx context.Context, jobID, name string, data, by map[string]interface{}) (*models.ExecutionState, error) {
	return p.resume(ctx, jobID, name, data, by, false)
}

func (p *PipelineManager) resume(ctx context.Context, jobID, name string, data, by map[string]interface{}, timedOut bool) (*models.ExecutionState, error) {
	p.webhooks.mu.Lock()
	susp, err := p.takeWait(ctx, jobID)
	if err != nil || susp == nil {
		p.webhooks.mu.Unlock()
		return nil, ErrNoSuspension
	}
	if name != "" && name != susp.Signal {
		p.putBack(ctx, susp) // not ours: keep waiting
		p.webhooks.mu.Unlock()
		return nil, ErrSignalMismatch
	}
	// The data is checked before the wait is taken (D37), so a signal that
	// doesn't fit leaves the job waiting for one that does. A timeout has no
	// data to check.
	if !timedOut {
		if cerr := susp.Wait.CheckData(data); cerr != nil {
			p.putBack(ctx, susp)
			p.webhooks.mu.Unlock()
			return nil, fmt.Errorf("%w: %s", ErrSignalData, cerr.Error())
		}
	}
	p.taken(susp)
	p.webhooks.mu.Unlock()
	return p.resumeTaken(ctx, susp, susp.Signal, data, by, timedOut)
}

// resumeTaken resumes a job whose wait was taken, with the signal name (the
// wait's name, or a webhook's event).
func (p *PipelineManager) resumeTaken(ctx context.Context, susp *models.Suspension, name string, data, by map[string]interface{}, timedOut bool) (*models.ExecutionState, error) {
	jobID := susp.JobID
	bp, err := p.blueprintRepo.GetBlueprint(ctx, susp.WorkflowName)
	if err != nil {
		return nil, err
	}
	state := &models.ExecutionState{
		JobID: susp.JobID, WorkflowName: susp.WorkflowName, Status: models.StatusRunning,
		Route: susp.Route, Method: susp.Method, StartedAt: susp.StartedAt,
		Data: copyMap(susp.Data), OutputData: copyMap(susp.OutputData), Traces: susp.Traces,
		TotalSteps: len(susp.Traces) + len(susp.Steps),
	}
	if len(susp.OutputData) == 0 {
		state.OutputData = nil
	}
	// It keeps the code its request was answered with (decision D29).
	if kept, err := p.stateStore.GetState(ctx, jobID); err == nil && kept != nil {
		state.StatusCode = kept.StatusCode
	}
	receiveSignal(state, susp.StepID, name, data, by, timedOut)
	var saga []SagaAction
	for _, c := range susp.Compensations {
		saga = append(saga, SagaAction{StepID: c.StepID, Compensation: c.Compensation, Payload: c.Payload})
	}
	_ = p.stateStore.PublishEvent(ctx, jobID, models.LiveEvent{Event: "workflow_resumed", Data: p.snapshot(state, bp)})
	return p.runSteps(ctx, bp, state, susp.Steps, 0, saga, time.Now(), susp.IdemKey)
}

// RestoreSuspensions re-arms signal timeouts after a restart (durable stores).
func (p *PipelineManager) RestoreSuspensions(ctx context.Context) error {
	p.RestoreKeptWaits(ctx)
	list, err := p.suspensions.List(ctx)
	if err != nil {
		return err
	}
	for _, susp := range list {
		p.scheduleTimeout(susp)
	}
	return nil
}

// memorySuspensions is the default store (lost on restart).
type memorySuspensions struct {
	mu   sync.Mutex
	byID map[string]*models.Suspension
}

func newMemorySuspensions() *memorySuspensions {
	return &memorySuspensions{byID: map[string]*models.Suspension{}}
}

func (m *memorySuspensions) Save(_ context.Context, s *models.Suspension) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.byID[s.JobID] = s
	return nil
}

func (m *memorySuspensions) Take(_ context.Context, jobID string) (*models.Suspension, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	s, ok := m.byID[jobID]
	if !ok {
		return nil, ErrNoSuspension
	}
	delete(m.byID, jobID)
	return s, nil
}

func (m *memorySuspensions) List(_ context.Context) ([]*models.Suspension, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	out := make([]*models.Suspension, 0, len(m.byID))
	for _, s := range m.byID {
		out = append(out, s)
	}
	return out, nil
}

// isCatchAll reports whether an exceptions entry matches any error: `*`,
// `exception` or `error` (the global handler matches as `*`).
func isCatchAll(exception string) bool {
	return exception == "*" || strings.EqualFold(exception, "exception") || strings.EqualFold(exception, "error")
}

// failStep ends a job whose step failed with actErr (its trace is already
// recorded): the step's, then the middlewares', exceptions, then the global
// handler, map the failure and run their activity; completed steps are
// compensated. A loop step's failed item ends it here too, with the item's
// own error (the tutorial's 23).
func (p *PipelineManager) failStep(
	ctx context.Context,
	state *models.ExecutionState,
	bp *models.WorkflowBlueprint,
	step *models.WorkflowStep,
	actErr error,
	sagaActions []SagaAction,
	pipelineStartTime time.Time,
) (*models.ExecutionState, error) {
	jobID := state.JobID
	// Check step-level or blueprint middleware exception config mapping
	excCfg := p.findExceptionConfig(step, bp, actErr)
	if excCfg != nil {
		msg := excCfg.Message
		if msg == "" {
			msg = actErr.Error()
		}
		code := excCfg.Code
		if code == 0 {
			code = 400
		}
		// A catch-all (`*`, `exception`, `error`, the global
		// handler) names the error's own type when it has
		// one, not `*` (the tutorial's 4).
		errType := excCfg.Exception
		if isCatchAll(errType) {
			var mwErr *OctopusMiddlewareError
			if errors.As(actErr, &mwErr) && mwErr.Name != "" {
				errType = mwErr.Name
			}
		}
		state.Error = &msg
		state.ErrorCode = &code
		state.ErrorType = &errType
		// The entry's headers go with the answer (the tutorial's 1).
		state.ErrorHeaders = excCfg.Headers

		if excCfg.Activity != "" && p.activityExecutor != nil {
			actPayload := map[string]interface{}{
				"exception":       errType,
				"error":           errType,
				"error_type":      errType,
				"error_message":   actErr.Error(),
				"message":         msg,
				"status_code":     code,
				"job_id":          jobID,
				"workflow_name":   bp.WorkflowName,
				"failing_step_id": step.ID,
				"route":           state.Route,
				"path":            state.Route,
				"method":          state.Method,
				"client_host":     "127.0.0.1",
				"timestamp":       models.NowUTC(),
				"data":            p.snapshot(state, bp).Data,
			}

			if excCfg.GetIsAsync() {
				dispatcherType := "IN_MEMORY"
				if p.asyncDispatcher != nil {
					dispatcherType = p.asyncDispatcher.GetDispatcherType()
				}
				state.Traces = append(state.Traces, models.StepExecutionTrace{
					StepID:        "exc_" + strings.ToLower(excCfg.Activity),
					ActivityName:  excCfg.Activity,
					Status:        "ASYNC_DISPATCHED",
					IsAsync:       true,
					InputPayload:  p.maskPayload(actPayload, bp, step),
					OutputPayload: p.maskPayload(map[string]interface{}{"async_dispatched": true, "dispatcher": dispatcherType}, bp, step),
					StartedAt:     models.NowUTC(),
					FinishedAt:    models.NowUTC(),
				})

				if p.asyncDispatcher != nil {
					p.asyncDispatcher.Dispatch(ctx, excCfg.Activity, actPayload, jobID, "exc_"+strings.ToLower(excCfg.Activity), p.activityExecutor)
				} else {
					go func() {
						bgCtx := context.Background()
						_, _ = p.activityExecutor.ExecuteActivity(bgCtx, excCfg.Activity, actPayload)
					}()
				}
			} else {
				actStart := time.Now()
				actRes, actExecErr := p.activityExecutor.ExecuteActivity(ctx, excCfg.Activity, actPayload)
				durMs := float64(time.Since(actStart).Microseconds()) / 1000.0
				if actExecErr == nil {
					state.Traces = append(state.Traces, models.StepExecutionTrace{
						StepID:        "exc_" + strings.ToLower(excCfg.Activity),
						ActivityName:  excCfg.Activity,
						Status:        "COMPLETED",
						InputPayload:  p.maskPayload(actPayload, bp, step),
						OutputPayload: p.maskPayload(actRes, bp, step),
						DurationMs:    durMs,
						StartedAt:     models.NowUTC(),
						FinishedAt:    models.NowUTC(),
					})
				}
			}
		}
	} else {
		errMsg := actErr.Error()
		state.Error = &errMsg
		defaultCode := 500
		if mwErr, ok := actErr.(*OctopusMiddlewareError); ok {
			defaultCode = mwErr.Code
			state.ErrorType = &mwErr.Name
		}
		state.ErrorCode = &defaultCode
	}

	if len(sagaActions) > 0 {
		if bp.CompensationMode == "async" {
			actionsCopy := append([]SagaAction{}, sagaActions...)
			for i := len(actionsCopy) - 1; i >= 0; i-- {
				action := actionsCopy[i]
				if p.asyncDispatcher != nil {
					p.asyncDispatcher.Dispatch(ctx, action.Compensation, action.Payload, jobID, "saga_"+action.StepID, p.activityExecutor)
				} else {
					go func(act SagaAction) {
						bgCtx := context.Background()
						_, _ = p.activityExecutor.ExecuteActivity(bgCtx, act.Compensation, act.Payload)
					}(action)
				}
			}
		} else {
			p.compensate(ctx, state, sagaActions)
		}
		state.Status = models.StatusRolledBack
	} else {
		state.Status = models.StatusFailed
	}

	now := models.NowUTC()
	state.FinishedAt = &now
	state.DurationMs = float64(time.Since(pipelineStartTime).Microseconds()) / 1000.0
	state.RecordAnswerCode()

	_ = p.save(ctx, state, bp)
	_ = p.stateStore.PublishEvent(ctx, jobID, models.LiveEvent{
		Event: "workflow_failed",
		Data:  p.snapshot(state, bp),
	})
	return state, actErr
}
