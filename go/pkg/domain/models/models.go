package models

import (
	"fmt"
	"strings"
	"time"
)

type ExecutionStatus string

const (
	StatusIdle       ExecutionStatus = "IDLE"
	StatusRunning    ExecutionStatus = "RUNNING"
	StatusCompleted  ExecutionStatus = "COMPLETED"
	StatusFailed     ExecutionStatus = "FAILED"
	StatusRolledBack ExecutionStatus = "ROLLED_BACK"
	StatusCancelled  ExecutionStatus = "CANCELLED"
	// StatusAwaitingSignal: paused at an await_signal step until Signal().
	StatusAwaitingSignal ExecutionStatus = "AWAITING_SIGNAL"
)

type StepType string

const (
	StepTypeActivity     StepType = "activity"
	StepTypeBranch       StepType = "branching_step"
	StepTypeLoop         StepType = "loop"
	StepTypeCompensation StepType = "compensation"
)

type StepStatus string

const (
	StepStatusPending        StepStatus = "PENDING"
	StepStatusRunning        StepStatus = "RUNNING"
	StepStatusCompleted      StepStatus = "COMPLETED"
	StepStatusFailed         StepStatus = "FAILED"
	StepStatusCompensated    StepStatus = "COMPENSATED"
	StepStatusAwaitingSignal StepStatus = "AWAITING_SIGNAL"
	StepStatusAwaitingReview StepStatus = "AWAITING_APPROVAL"
	StepStatusSlaBreach      StepStatus = "SLA_BREACH"
	StepStatusBypassed       StepStatus = "BYPASSED"
	StepStatusRewound        StepStatus = "REWOUND"
)

type StepProgress struct {
	StepID         string                 `json:"step_id"`
	Activity       string                 `json:"activity,omitempty"`
	StepType       StepType               `json:"step_type"`
	Status         StepStatus             `json:"status"`
	StartedAt      time.Time              `json:"started_at"`
	CompletedAt    *time.Time             `json:"completed_at,omitempty"`
	InputPayload   map[string]interface{} `json:"input_payload,omitempty"`
	OutputPayload  map[string]interface{} `json:"output_payload,omitempty"`
	ErrorMessage   string                 `json:"error_message,omitempty"`
	IdempotencyKey string                 `json:"idempotency_key,omitempty"`
	Attempts       int                    `json:"attempts"`
}

type EngineProgress struct {
	WorkflowID    string                 `json:"workflow_id"`
	RunID         string                 `json:"run_id"`
	WorkflowName  string                 `json:"workflow_name"`
	TaskQueue     string                 `json:"task_queue"`
	CurrentStatus StepStatus             `json:"current_status"`
	CurrentStepID string                 `json:"current_step_id,omitempty"`
	CurrentIndex  int                    `json:"current_index"`
	TotalSteps    int                    `json:"total_steps"`
	StartedAt     time.Time              `json:"started_at"`
	FinishedAt    *time.Time             `json:"finished_at,omitempty"`
	JobData       map[string]interface{} `json:"job_data"`
	Steps         []StepProgress         `json:"steps"`
	Compensations []string               `json:"compensations,omitempty"`
	Error         string                 `json:"error,omitempty"`
}

type ConditionClause struct {
	Variable string      `json:"variable,omitempty" yaml:"variable,omitempty"`
	Field    string      `json:"field,omitempty" yaml:"field,omitempty"`
	Operator string      `json:"operator,omitempty" yaml:"operator,omitempty"`
	Value    interface{} `json:"value,omitempty" yaml:"value,omitempty"`
}

type ConditionsGroup struct {
	Match      string            `json:"match,omitempty" yaml:"match,omitempty"`
	Conditions []ConditionClause `json:"conditions,omitempty" yaml:"conditions,omitempty"`
}

type StepCondition struct {
	Rule      string         `json:"rule,omitempty" yaml:"rule,omitempty"`
	Operator  string         `json:"operator,omitempty" yaml:"operator,omitempty"`
	Field     string         `json:"field,omitempty" yaml:"field,omitempty"`
	Variable  string         `json:"variable,omitempty" yaml:"variable,omitempty"`
	Value     interface{}    `json:"value,omitempty" yaml:"value,omitempty"`
	ThenSteps []WorkflowStep `json:"then_steps,omitempty" yaml:"then_steps,omitempty"`
	ElseSteps []WorkflowStep `json:"else_steps,omitempty" yaml:"else_steps,omitempty"`
}

type WorkflowStep struct {
	ID            string `json:"id" yaml:"id"`
	Activity      string `json:"activity,omitempty" yaml:"activity,omitempty"`
	BranchingStep string `json:"branching_step,omitempty" yaml:"branching_step,omitempty"`
	HumanStep     string `json:"human_step,omitempty" yaml:"human_step,omitempty"`
	// AwaitSignal pauses the workflow until a signal with this name arrives
	// (or timeout_seconds passes); human_step is an alias.
	AwaitSignal string `json:"await_signal,omitempty" yaml:"await_signal,omitempty"`
	// SignalWait is the wait's long form (D24), when the blueprint gives
	// await_signal or human_step as a map; Wait() gives the wait whichever
	// form it has.
	SignalWait *SignalWait `json:"signal_wait,omitempty" yaml:"-"`
	// SignalFormError is why the long form can't be read (an unknown key, a
	// webhook without verify, ...), which Validate refuses.
	SignalFormError string  `json:"-" yaml:"-"`
	Description     string  `json:"description,omitempty" yaml:"description,omitempty"`
	TimeoutSeconds  int     `json:"timeout_seconds,omitempty" yaml:"timeout_seconds,omitempty"`
	DelaySeconds    float64 `json:"delay_seconds,omitempty" yaml:"delay_seconds,omitempty"`
	Compensation    string  `json:"compensation,omitempty" yaml:"compensation,omitempty"`
	// Pivot marks the saga's point of no return: after this step runs,
	// completed steps are no longer compensated if a later step fails.
	Pivot               bool                   `json:"pivot,omitempty" yaml:"pivot,omitempty"`
	Condition           *StepCondition         `json:"condition,omitempty" yaml:"condition,omitempty"`
	Conditions          *ConditionsGroup       `json:"conditions,omitempty" yaml:"conditions,omitempty"`
	ThenSteps           []WorkflowStep         `json:"then_steps,omitempty" yaml:"then_steps,omitempty"`
	ElseSteps           []WorkflowStep         `json:"else_steps,omitempty" yaml:"else_steps,omitempty"`
	Then                []WorkflowStep         `json:"then,omitempty" yaml:"then,omitempty"`
	Else                []WorkflowStep         `json:"else,omitempty" yaml:"else,omitempty"`
	Loop                map[string]interface{} `json:"loop,omitempty" yaml:"loop,omitempty"`
	ForEach             map[string]interface{} `json:"for_each,omitempty" yaml:"for_each,omitempty"`
	RetryPolicy         map[string]interface{} `json:"retry_policy,omitempty" yaml:"retry_policy,omitempty"`
	JumpTo              string                 `json:"jump_to,omitempty" yaml:"jump_to,omitempty"`
	JumpToStepIndex     *int                   `json:"jump_to_step_index,omitempty" yaml:"jump_to_step_index,omitempty"`
	RewindToStepIndex   *int                   `json:"rewind_to_step_index,omitempty" yaml:"rewind_to_step_index,omitempty"`
	Async               bool                   `json:"async,omitempty" yaml:"async,omitempty"`
	IsAsync             bool                   `json:"is_async,omitempty" yaml:"is_async,omitempty"`
	Compensate          bool                   `json:"compensate,omitempty" yaml:"compensate,omitempty"`
	Rollback            bool                   `json:"rollback,omitempty" yaml:"rollback,omitempty"`
	TriggerCompensation bool                   `json:"trigger_compensation,omitempty" yaml:"trigger_compensation,omitempty"`
	Terminate           bool                   `json:"terminate,omitempty" yaml:"terminate,omitempty"`
	Settle              bool                   `json:"settle,omitempty" yaml:"settle,omitempty"`
	Reason              string                 `json:"reason,omitempty" yaml:"reason,omitempty"`
	// StatusCode, on a settle or terminate step, is the code a declared
	// route answers when the job settles there: 200-299 (decision D29).
	// Nil: the route's own code.
	StatusCode       *int                        `json:"status_code,omitempty" yaml:"status_code,omitempty"`
	DynamicBranching map[string]interface{}      `json:"dynamic_branching,omitempty" yaml:"dynamic_branching,omitempty"`
	IsOutput         bool                        `json:"is_output,omitempty" yaml:"is_output,omitempty"`
	Output           bool                        `json:"output,omitempty" yaml:"output,omitempty"`
	Exceptions       []MiddlewareExceptionConfig `json:"exceptions,omitempty" yaml:"exceptions,omitempty"`
	MaskFields       []string                    `json:"mask_fields,omitempty" yaml:"mask_fields,omitempty"`
	// Input limits the data an async step receives (and that a durable
	// dispatcher such as Temporal stores) to these keys. Without it, async
	// steps get all data except fields declared sensitive (masking).
	Input   []string       `json:"input,omitempty" yaml:"input,omitempty"`
	Masking *MaskingConfig `json:"masking,omitempty" yaml:"masking,omitempty"`
}

func (s *WorkflowStep) GetThenSteps() []WorkflowStep {
	if len(s.ThenSteps) > 0 {
		return s.ThenSteps
	}
	if len(s.Then) > 0 {
		return s.Then
	}
	if s.Condition != nil && len(s.Condition.ThenSteps) > 0 {
		return s.Condition.ThenSteps
	}
	return nil
}

func (s *WorkflowStep) GetElseSteps() []WorkflowStep {
	if len(s.ElseSteps) > 0 {
		return s.ElseSteps
	}
	if len(s.Else) > 0 {
		return s.Else
	}
	if s.Condition != nil && len(s.Condition.ElseSteps) > 0 {
		return s.Condition.ElseSteps
	}
	return nil
}

type APIEndpointConfig struct {
	Route       string         `json:"route" yaml:"route"`
	Method      string         `json:"method" yaml:"method"`
	InputModel  string         `json:"input_model,omitempty" yaml:"input_model,omitempty"`
	OutputModel string         `json:"output_model,omitempty" yaml:"output_model,omitempty"`
	StatusCode  int            `json:"status_code,omitempty" yaml:"status_code,omitempty"`
	Summary     string         `json:"summary,omitempty" yaml:"summary,omitempty"`
	Description string         `json:"description,omitempty" yaml:"description,omitempty"`
	Tags        []string       `json:"tags,omitempty" yaml:"tags,omitempty"`
	Steps       []WorkflowStep `json:"steps,omitempty" yaml:"steps,omitempty"`
	// RawFiles is `files:` as the blueprint wrote it (D43, D45); Validate
	// reads it into Files, refusing a mistake.
	RawFiles interface{} `json:"files,omitempty" yaml:"files,omitempty"`
	// Files are the files the route takes, as multipart/form-data.
	Files []FileSpec `json:"-" yaml:"-"`
}

type APIEndpoints []APIEndpointConfig

func (a *APIEndpoints) UnmarshalYAML(unmarshal func(interface{}) error) error {
	var list []APIEndpointConfig
	if err := unmarshal(&list); err == nil {
		*a = list
		return nil
	}
	var obj struct {
		ID         string              `yaml:"id"`
		BasePrefix string              `yaml:"base_prefix"`
		BaseURL    string              `yaml:"base_url"`
		Version    string              `yaml:"version"`
		Endpoints  []APIEndpointConfig `yaml:"endpoints"`
		Routes     []APIEndpointConfig `yaml:"routes"`
	}
	if err := unmarshal(&obj); err == nil && (len(obj.Endpoints) > 0 || len(obj.Routes) > 0) {
		if len(obj.Endpoints) > 0 {
			*a = obj.Endpoints
		} else {
			*a = obj.Routes
		}
		return nil
	}
	var single APIEndpointConfig
	if err := unmarshal(&single); err == nil && single.Route != "" {
		*a = []APIEndpointConfig{single}
		return nil
	}
	return nil
}

// APIPrefix is the route prefix for the blueprint's built-in routes, e.g.
// "/api/v1.0.0/orders". Version "1.0.0" and "v1.0.0" give the same prefix.
func (b *WorkflowBlueprint) APIPrefix() string {
	ver := strings.TrimPrefix(strings.Trim(b.Version, "/ "), "v")
	if ver == "" {
		ver = "1.0.0"
	}
	return "/api/v" + ver + "/" + strings.Trim(b.WorkflowName, "/ ")
}

func (b *WorkflowBlueprint) NormalizeEndpoints() {
	if len(b.API) == 0 {
		return
	}
	prefix := b.APIPrefix()

	for i := range b.API {
		r := strings.TrimSpace(b.API[i].Route)
		if r != "" && !strings.HasPrefix(r, "/api/") && !strings.HasPrefix(r, prefix) {
			b.API[i].Route = prefix + "/" + strings.TrimLeft(r, "/")
		}
	}
}

type MiddlewareExceptionConfig struct {
	Exception string            `json:"exception" yaml:"exception"`
	Code      int               `json:"code,omitempty" yaml:"code,omitempty"`
	Message   string            `json:"message,omitempty" yaml:"message,omitempty"`
	Activity  string            `json:"activity,omitempty" yaml:"activity,omitempty"`
	IsAsync   bool              `json:"is_async,omitempty" yaml:"is_async,omitempty"`
	Async     bool              `json:"async,omitempty" yaml:"async,omitempty"`
	Headers   map[string]string `json:"headers,omitempty" yaml:"headers,omitempty"`
}

func (m *MiddlewareExceptionConfig) GetIsAsync() bool {
	if m == nil {
		return false
	}
	return m.IsAsync || m.Async
}

type MiddlewareConfig struct {
	Name       string                      `json:"name" yaml:"name"`
	Type       string                      `json:"type,omitempty" yaml:"type,omitempty"`
	Activity   string                      `json:"activity,omitempty" yaml:"activity,omitempty"`
	IsAsync    bool                        `json:"is_async,omitempty" yaml:"is_async,omitempty"`
	Excludes   []string                    `json:"excludes,omitempty" yaml:"excludes,omitempty"`
	Includes   []string                    `json:"includes,omitempty" yaml:"includes,omitempty"`
	Exceptions []MiddlewareExceptionConfig `json:"exceptions,omitempty" yaml:"exceptions,omitempty"`
	Config     map[string]interface{}      `json:"config,omitempty" yaml:"config,omitempty"`
	// AuthMode is the blueprint's top-level `auth` (D30), set when the
	// middleware is built; not read from the entry.
	AuthMode string `json:"-" yaml:"-"`
}

func (m *MiddlewareConfig) UnmarshalYAML(unmarshal func(interface{}) error) error {
	var raw map[string]interface{}
	if err := unmarshal(&raw); err != nil {
		var strName string
		if errStr := unmarshal(&strName); errStr == nil {
			m.Name = strName
			m.Type = "pre-request"
			return nil
		}
		return err
	}

	m.Type = "pre-request"
	if name, ok := raw["name"].(string); ok {
		m.Name = name
	}
	if t, ok := raw["type"].(string); ok {
		if strings.EqualFold(t, "pre-request") || strings.EqualFold(t, "post-request") {
			m.Type = strings.ToLower(t)
		} else if m.Name == "" {
			m.Name = t
		}
	}

	if act, ok := raw["activity"].(string); ok {
		m.Activity = act
	}
	if isAsync, ok := raw["async"].(bool); ok {
		m.IsAsync = isAsync
	} else if isAsync, ok := raw["is_async"].(bool); ok {
		m.IsAsync = isAsync
	}

	if exc, ok := raw["excludes"]; ok {
		m.Excludes = toStringSlice(exc)
	} else if exc, ok := raw["exclude"]; ok {
		m.Excludes = toStringSlice(exc)
	}

	if inc, ok := raw["includes"]; ok {
		m.Includes = toStringSlice(inc)
	} else if inc, ok := raw["include"]; ok {
		m.Includes = toStringSlice(inc)
	}

	if rawExc, ok := raw["exceptions"]; ok {
		m.Exceptions = parseMiddlewareExceptions(rawExc)
	}

	cfg := make(map[string]interface{})
	if nestedCfg, ok := raw["config"].(map[string]interface{}); ok {
		for k, v := range nestedCfg {
			cfg[k] = v
		}
	}
	reserved := map[string]bool{
		"name": true, "type": true, "excludes": true, "exclude": true,
		"includes": true, "include": true, "exceptions": true, "config": true,
	}
	for k, v := range raw {
		if !reserved[k] {
			cfg[k] = v
		}
	}
	m.Config = cfg
	return nil
}

func toStringSlice(val interface{}) []string {
	if val == nil {
		return nil
	}
	if s, ok := val.(string); ok {
		return []string{s}
	}
	if list, ok := val.([]interface{}); ok {
		res := make([]string, 0, len(list))
		for _, item := range list {
			if s, ok := item.(string); ok {
				res = append(res, s)
			}
		}
		return res
	}
	return nil
}

func parseMiddlewareExceptions(val interface{}) []MiddlewareExceptionConfig {
	var result []MiddlewareExceptionConfig
	if list, ok := val.([]interface{}); ok {
		for _, item := range list {
			if m, ok := item.(map[string]interface{}); ok {
				exc := MiddlewareExceptionConfig{
					Headers: make(map[string]string),
				}
				if e, ok := m["exception"].(string); ok {
					exc.Exception = e
				} else if e, ok := m["name"].(string); ok {
					exc.Exception = e
				}
				if code, ok := m["code"].(int); ok {
					exc.Code = code
				} else if code, ok := m["status_code"].(int); ok {
					exc.Code = code
				}
				if msg, ok := m["message"].(string); ok {
					exc.Message = msg
				} else if msg, ok := m["detail"].(string); ok {
					exc.Message = msg
				}
				if act, ok := m["activity"].(string); ok {
					exc.Activity = act
				} else if act, ok := m["handler_activity"].(string); ok {
					exc.Activity = act
				}
				if asyncVal, ok := m["async"].(bool); ok {
					exc.IsAsync = asyncVal
				} else if asyncVal, ok := m["is_async"].(bool); ok {
					exc.IsAsync = asyncVal
				} else if asyncVal, ok := m["fire_and_forget"].(bool); ok {
					exc.IsAsync = asyncVal
				}
				if hdrs, ok := m["headers"].(map[string]interface{}); ok {
					for hk, hv := range hdrs {
						if hvs, ok := hv.(string); ok {
							exc.Headers[hk] = hvs
						}
					}
				}
				result = append(result, exc)
			}
		}
	}
	return result
}

type MaskingConfig struct {
	Enabled   bool     `json:"enabled" yaml:"enabled"`
	Fields    []string `json:"fields" yaml:"fields"`
	MaskValue string   `json:"mask_value,omitempty" yaml:"mask_value,omitempty"`
}

func (m *MaskingConfig) UnmarshalYAML(unmarshal func(interface{}) error) error {
	var list []string
	if err := unmarshal(&list); err == nil {
		m.Enabled = true
		m.Fields = list
		return nil
	}
	var raw struct {
		Enabled    *bool    `yaml:"enabled"`
		Fields     []string `yaml:"fields"`
		MaskFields []string `yaml:"mask_fields"`
		MaskValue  string   `yaml:"mask_value"`
		MaskVal    string   `yaml:"mask"`
	}
	if err := unmarshal(&raw); err == nil {
		if raw.Enabled != nil {
			m.Enabled = *raw.Enabled
		} else {
			m.Enabled = true
		}
		if len(raw.Fields) > 0 {
			m.Fields = raw.Fields
		} else if len(raw.MaskFields) > 0 {
			m.Fields = raw.MaskFields
		}
		// Left empty when not given, so a block without one (a step's, say)
		// doesn't reset a mask_value set elsewhere to the default; the
		// default is GetMaskConfig's (the tutorial's 17).
		if raw.MaskValue != "" {
			m.MaskValue = raw.MaskValue
		} else if raw.MaskVal != "" {
			m.MaskValue = raw.MaskVal
		}
		return nil
	}
	return nil
}

type TelemetryConfig struct {
	MaskFields []string       `json:"mask_fields,omitempty" yaml:"mask_fields,omitempty"`
	Masking    *MaskingConfig `json:"masking,omitempty" yaml:"masking,omitempty"`
}

func (t *TelemetryConfig) UnmarshalYAML(unmarshal func(interface{}) error) error {
	var raw struct {
		MaskFields []string       `yaml:"mask_fields"`
		Masking    *MaskingConfig `yaml:"masking"`
	}
	if err := unmarshal(&raw); err == nil {
		t.MaskFields = raw.MaskFields
		t.Masking = raw.Masking
		return nil
	}
	return nil
}

type GlobalExceptionHandlerConfig struct {
	Activity          string            `json:"activity,omitempty" yaml:"activity,omitempty"`
	Code              int               `json:"code,omitempty" yaml:"code,omitempty"`
	Message           string            `json:"message,omitempty" yaml:"message,omitempty"`
	IsAsync           bool              `json:"is_async,omitempty" yaml:"is_async,omitempty"`
	Async             bool              `json:"async,omitempty" yaml:"async,omitempty"`
	IncludeStackTrace bool              `json:"include_stack_trace,omitempty" yaml:"include_stack_trace,omitempty"`
	Headers           map[string]string `json:"headers,omitempty" yaml:"headers,omitempty"`
}

func (g *GlobalExceptionHandlerConfig) GetIsAsync() bool {
	if g == nil {
		return false
	}
	return g.IsAsync || g.Async
}

type ErrorHandlingConfig struct {
	GlobalHandler *GlobalExceptionHandlerConfig `json:"global_handler,omitempty" yaml:"global_handler,omitempty"`
}

type WorkflowBlueprint struct {
	WorkflowName           string                        `json:"workflow_name" yaml:"workflow_name"`
	Version                string                        `json:"version" yaml:"version"`
	Namespace              string                        `json:"namespace,omitempty" yaml:"namespace,omitempty"`
	Description            string                        `json:"description,omitempty" yaml:"description,omitempty"`
	Mode                   string                        `json:"mode,omitempty" yaml:"mode,omitempty"`
	CompensationMode       string                        `json:"compensation_mode,omitempty" yaml:"compensation_mode,omitempty"`
	AllowedInitiatorRoles  []string                      `json:"allowed_initiator_roles,omitempty" yaml:"allowed_initiator_roles,omitempty"`
	Auth                   string                        `json:"auth,omitempty" yaml:"auth,omitempty"` // D30: how auth middlewares combine, "all" (default) or "any"
	Middlewares            []MiddlewareConfig            `json:"middlewares,omitempty" yaml:"middlewares,omitempty"`
	Steps                  []WorkflowStep                `json:"steps" yaml:"steps"`
	API                    APIEndpoints                  `json:"api,omitempty" yaml:"api,omitempty"`
	Persistence            map[string]interface{}        `json:"persistence,omitempty" yaml:"persistence,omitempty"`
	Metadata               map[string]interface{}        `json:"metadata,omitempty" yaml:"metadata,omitempty"`
	Masking                *MaskingConfig                `json:"masking,omitempty" yaml:"masking,omitempty"`
	Telemetry              *TelemetryConfig              `json:"telemetry,omitempty" yaml:"telemetry,omitempty"`
	Redaction              *MaskingConfig                `json:"redaction,omitempty" yaml:"redaction,omitempty"`
	ErrorHandling          *ErrorHandlingConfig          `json:"error_handling,omitempty" yaml:"error_handling,omitempty"`
	GlobalExceptionHandler *GlobalExceptionHandlerConfig `json:"global_exception_handler,omitempty" yaml:"global_exception_handler,omitempty"`
}

// AllMaskFields returns every field declared sensitive anywhere in the
// blueprint (top level, telemetry, redaction, and any step or endpoint step).
// It is used for data that outlives a single step: stored state and events.
func (b *WorkflowBlueprint) AllMaskFields() ([]string, string) {
	fields, maskValue := b.GetMaskConfig(nil)
	seen := map[string]bool{}
	for _, f := range fields {
		seen[strings.ToLower(f)] = true
	}
	var walk func(steps []WorkflowStep)
	walk = func(steps []WorkflowStep) {
		for i := range steps {
			stepFields, _ := b.GetMaskConfig(&steps[i])
			for _, f := range stepFields {
				if !seen[strings.ToLower(f)] {
					seen[strings.ToLower(f)] = true
					fields = append(fields, f)
				}
			}
			walk(steps[i].GetThenSteps())
			walk(steps[i].GetElseSteps())
		}
	}
	if b != nil {
		walk(b.Steps)
		for _, ep := range b.API {
			walk(ep.Steps)
		}
	}
	return fields, maskValue
}

// StepMaskConfig is what a step's payloads are masked with: every field
// masked anywhere in the blueprint (a step's fields are hidden in every
// step, not only its own), and the step's own mask_value when its masking
// sets one, else the blueprint's. The live stream, traces and the
// visualizer use it (the tutorial's 16 and 17).
func (b *WorkflowBlueprint) StepMaskConfig(step *WorkflowStep) ([]string, string) {
	fields, maskValue := b.AllMaskFields()
	if step != nil && step.Masking != nil && step.Masking.Enabled && step.Masking.MaskValue != "" {
		maskValue = step.Masking.MaskValue
	}
	return fields, maskValue
}

// MaskValueForStepID is the mask_value a stored trace is masked with: its
// step's own (a "<step>.compensation" trace counts as its step's), found in
// branches and declared routes too, else the blueprint's.
func (b *WorkflowBlueprint) MaskValueForStepID(stepID string) string {
	id := strings.TrimSuffix(stepID, ".compensation")
	var find func(steps []WorkflowStep) *WorkflowStep
	find = func(steps []WorkflowStep) *WorkflowStep {
		for i := range steps {
			if steps[i].ID == id {
				return &steps[i]
			}
			if s := find(steps[i].GetThenSteps()); s != nil {
				return s
			}
			if s := find(steps[i].GetElseSteps()); s != nil {
				return s
			}
		}
		return nil
	}
	step := find(b.Steps)
	for i := 0; step == nil && i < len(b.API); i++ {
		step = find(b.API[i].Steps)
	}
	_, v := b.StepMaskConfig(step)
	return v
}

func (b *WorkflowBlueprint) GetMaskConfig(step *WorkflowStep) ([]string, string) {
	maskValue := "********"
	var fields []string
	seen := make(map[string]bool)

	addFields := func(fList []string) {
		for _, f := range fList {
			trimmed := strings.TrimSpace(f)
			if trimmed != "" && !seen[strings.ToLower(trimmed)] {
				seen[strings.ToLower(trimmed)] = true
				fields = append(fields, trimmed)
			}
		}
	}

	if b != nil {
		// 1. Blueprint Top-Level Masking
		if b.Masking != nil && b.Masking.Enabled {
			if b.Masking.MaskValue != "" {
				maskValue = b.Masking.MaskValue
			}
			addFields(b.Masking.Fields)
		}

		// 2. Blueprint Telemetry Masking / mask_fields
		if b.Telemetry != nil {
			if b.Telemetry.Masking != nil && b.Telemetry.Masking.Enabled {
				if b.Telemetry.Masking.MaskValue != "" {
					maskValue = b.Telemetry.Masking.MaskValue
				}
				addFields(b.Telemetry.Masking.Fields)
			}
			if len(b.Telemetry.MaskFields) > 0 {
				addFields(b.Telemetry.MaskFields)
			}
		}

		// 3. Blueprint Redaction
		if b.Redaction != nil && b.Redaction.Enabled {
			if b.Redaction.MaskValue != "" {
				maskValue = b.Redaction.MaskValue
			}
			addFields(b.Redaction.Fields)
		}
	}

	// 4. Step-level Masking (if provided)
	if step != nil {
		if step.Masking != nil && step.Masking.Enabled {
			if step.Masking.MaskValue != "" {
				maskValue = step.Masking.MaskValue
			}
			addFields(step.Masking.Fields)
		}
		if len(step.MaskFields) > 0 {
			addFields(step.MaskFields)
		}
	}

	return fields, maskValue
}

type StepExecutionTrace struct {
	StepID        string                 `json:"step_id"`
	ActivityName  string                 `json:"activity_name,omitempty"`
	Status        string                 `json:"status"`
	IsAsync       bool                   `json:"is_async,omitempty"`
	InputPayload  map[string]interface{} `json:"input_payload,omitempty"`
	OutputPayload map[string]interface{} `json:"output_payload,omitempty"`
	ErrorMessage  string                 `json:"error_message,omitempty"`
	Attempts      int                    `json:"attempts,omitempty"`
	StartedAt     string                 `json:"started_at"`
	FinishedAt    string                 `json:"finished_at"`
	DurationMs    float64                `json:"duration_ms"`
}

type ExecutionState struct {
	JobID         string                 `json:"job_id"`
	WorkflowName  string                 `json:"workflow_name"`
	Status        ExecutionStatus        `json:"status"`
	Route         string                 `json:"route,omitempty"`
	Method        string                 `json:"method,omitempty"`
	CurrentStepID string                 `json:"current_step_id,omitempty"`
	CurrentIndex  int                    `json:"current_index"`
	TotalSteps    int                    `json:"total_steps"`
	Data          map[string]interface{} `json:"data"`
	OutputData    map[string]interface{} `json:"output_data,omitempty"`
	Traces        []StepExecutionTrace   `json:"traces"`
	StartedAt     string                 `json:"started_at"`
	FinishedAt    *string                `json:"finished_at,omitempty"`
	ClientHost    string                 `json:"client_host,omitempty"`
	DurationMs    float64                `json:"duration_ms,omitempty"`
	Error         *string                `json:"error,omitempty"`
	ErrorCode     *int                   `json:"error_code,omitempty"`
	ErrorType     *string                `json:"error_type,omitempty"`
	// StatusCode is the HTTP code the request that ran the job was answered
	// with (decision D29): a declared route's or its settle step's, the
	// failure's, or 202 for /initiate. Nil until the job is answered, and
	// for a job started from code.
	StatusCode *int `json:"status_code,omitempty"`
	// ErrorHeaders are the headers of the exceptions entry or global handler
	// that mapped the job's failure, which its answer carries (the
	// tutorial's issue 1). Empty when nothing mapped it.
	ErrorHeaders map[string]string `json:"error_headers,omitempty"`

	// RouteStatusCode is the declared route's own code while its request
	// runs the job; never stored.
	RouteStatusCode int `json:"-" yaml:"-"`

	// RouteOutput is the unmasked output a declared api: route responds
	// with. Everything else about a job is masked (decision D5); this is
	// never serialized, stored or published.
	RouteOutput map[string]interface{} `json:"-" yaml:"-"`
}

type LiveEvent struct {
	Event string      `json:"event"`
	Data  interface{} `json:"data"`
}

func NowUTC() string {
	return time.Now().UTC().Format(time.RFC3339Nano)
}

// SignalName is the signal an await step waits for ("" if none).
func (s *WorkflowStep) SignalName() string {
	if s.AwaitSignal != "" {
		return s.AwaitSignal
	}
	if s.HumanStep != "" {
		return s.HumanStep
	}
	if s.SignalWait != nil {
		return s.SignalWait.Name
	}
	return ""
}

// Wait is the step's wait (D24): the long form, or a person's signal for the
// short form; nil for a step that doesn't wait.
func (s *WorkflowStep) Wait() *SignalWait {
	if s.SignalWait != nil {
		w := *s.SignalWait
		return &w
	}
	if name := s.SignalName(); name != "" {
		return NamedWait(name)
	}
	return nil
}

// branchKeys are the condition and branch keys a step has.
func branchKeys(st *WorkflowStep) []string {
	var keys []string
	if st.Condition != nil {
		keys = append(keys, "condition")
	}
	if st.Conditions != nil {
		keys = append(keys, "conditions")
	}
	if st.BranchingStep != "" {
		keys = append(keys, "branching_step")
	}
	if len(st.GetThenSteps()) > 0 {
		keys = append(keys, "then_steps")
	}
	if len(st.GetElseSteps()) > 0 {
		keys = append(keys, "else_steps")
	}
	return keys
}

// AllSteps is every step, branches and declared routes' steps included,
// depth first.
func (b *WorkflowBlueprint) AllSteps() []*WorkflowStep {
	var out []*WorkflowStep
	var walk func(steps []WorkflowStep)
	walk = func(steps []WorkflowStep) {
		for i := range steps {
			st := &steps[i]
			out = append(out, st)
			walk(st.ThenSteps)
			walk(st.ElseSteps)
			walk(st.Then)
			walk(st.Else)
			if st.Condition != nil {
				walk(st.Condition.ThenSteps)
				walk(st.Condition.ElseSteps)
			}
		}
	}
	walk(b.Steps)
	for i := range b.API {
		walk(b.API[i].Steps)
	}
	return out
}

// FindStep is the step with this ID, wherever it is; nil if none.
func (b *WorkflowBlueprint) FindStep(id string) *WorkflowStep {
	for _, st := range b.AllSteps() {
		if st.ID == id {
			return st
		}
	}
	return nil
}

// WebhookStep is the step that waits for the webhook with this name (D24):
// its URL checks that step's wait. Nil if none.
func (b *WorkflowBlueprint) WebhookStep(name string) *WorkflowStep {
	for _, st := range b.AllSteps() {
		if w := st.Wait(); w.IsWebhook() && w.Name == name {
			return st
		}
	}
	return nil
}

// Validate rejects blueprint features this engine does not implement, so
// they fail at load instead of being silently ignored.
func (b *WorkflowBlueprint) Validate() error {
	if len(b.AllowedInitiatorRoles) > 0 {
		return fmt.Errorf("blueprint %q: allowed_initiator_roles is not supported; use an auth middleware", b.WorkflowName)
	}
	if err := b.validateAuthSettings(); err != nil {
		return err
	}
	var check func(steps []WorkflowStep) error
	check = func(steps []WorkflowStep) error {
		for i := range steps {
			st := &steps[i]
			if len(st.DynamicBranching) > 0 {
				return fmt.Errorf("blueprint %q step %q: dynamic_branching is not supported; use condition with then_steps/else_steps", b.WorkflowName, st.ID)
			}
			// D24: a long form the engine can't honour is refused, so a job
			// can't run past a wait it was meant to stop at.
			if st.SignalFormError != "" {
				return fmt.Errorf("blueprint %q step %q: %s", b.WorkflowName, st.ID, st.SignalFormError)
			}
			if st.SignalName() != "" && (st.Async || st.IsAsync) {
				return fmt.Errorf("blueprint %q step %q: await_signal can't be async", b.WorkflowName, st.ID)
			}
			// D24: a wait pauses the job before anything else on the step,
			// and the job resumes at the next step, so a condition or
			// branches on it would never be checked.
			if keys := branchKeys(st); st.SignalName() != "" && len(keys) > 0 {
				return fmt.Errorf("blueprint %q step %q: an await_signal step can't have %s; the job pauses before any condition is checked and resumes at the next step. To wait only sometimes, put the wait in a branch: then_steps: [{id: approve, await_signal: manager_approval}]", b.WorkflowName, st.ID, strings.Join(keys, ", "))
			}
			if err := checkSettle(b.WorkflowName, st); err != nil {
				return err
			}
			if err := check(st.GetThenSteps()); err != nil {
				return err
			}
			if err := check(st.GetElseSteps()); err != nil {
				return err
			}
		}
		return nil
	}
	if err := check(b.Steps); err != nil {
		return err
	}
	for _, ep := range b.API {
		if err := check(ep.Steps); err != nil {
			return err
		}
	}
	// D43, D45: a route's files, refused when they're wrong, never ignored.
	for i := range b.API {
		ep := &b.API[i]
		method := strings.ToUpper(ep.Method)
		if method == "" {
			method = "POST"
		}
		files, err := ParseFiles(ep.RawFiles, fmt.Sprintf("route %s %s", method, ep.Route), method)
		if err != nil {
			return fmt.Errorf("blueprint %q: %s", b.WorkflowName, err)
		}
		ep.Files = files
	}

	// D24: a webhook's URL names its wait, so two waits with one name must
	// be the same wait (the same wait in two branches is fine).
	webhooks := map[string]*SignalWait{}
	for _, st := range b.AllSteps() {
		w := st.Wait()
		if !w.IsWebhook() {
			continue
		}
		if seen, ok := webhooks[w.Name]; ok && !seen.Equal(w) {
			return fmt.Errorf("blueprint %q step %q: another webhook wait is named %q; its URL (webhook/%s) must name one wait", b.WorkflowName, st.ID, w.Name, w.Name)
		}
		webhooks[w.Name] = w
	}
	return nil
}

// CompensationRecord is a completed step's registered undo.
type CompensationRecord struct {
	StepID       string                 `json:"step_id"`
	Compensation string                 `json:"compensation"`
	Payload      map[string]interface{} `json:"payload"`
}

// Suspension is everything needed to resume a workflow paused at an
// await_signal step.
type Suspension struct {
	JobID         string                 `json:"job_id"`
	WorkflowName  string                 `json:"workflow_name"`
	StepID        string                 `json:"step_id"`
	Signal        string                 `json:"signal"`
	Route         string                 `json:"route,omitempty"`
	Method        string                 `json:"method,omitempty"`
	IdemKey       string                 `json:"idem_key,omitempty"`
	StartedAt     string                 `json:"started_at"`
	Deadline      *time.Time             `json:"deadline,omitempty"`
	Steps         []WorkflowStep         `json:"steps"` // to run after resuming
	Data          map[string]interface{} `json:"data"`
	OutputData    map[string]interface{} `json:"output_data,omitempty"`
	Traces        []StepExecutionTrace   `json:"traces"`
	Compensations []CompensationRecord   `json:"compensations,omitempty"`
	// Wait is the wait (D24), for the signal and webhook routes' checks.
	Wait SignalWait `json:"wait"`
	// Correlation is, for a webhook wait with correlate, the job's
	// job_field value when it paused, which the shared URL matches.
	Correlation string `json:"correlation,omitempty"`
	// ExpiresAt is when the wait times out (RFC 3339, UTC), for the paused
	// answer.
	ExpiresAt *string `json:"expires_at,omitempty"`
	// Kept is whether the job store keeps it too (D38), so another engine
	// on the store, or this one after a restart, can take it.
	Kept bool `json:"-"`
}

// SettleActivity is the trace activity of the step that settled a job.
const SettleActivity = "terminate_settle"

// checkSettle refuses what a settle step can't do (decision D29), as the
// core does: a status_code outside 200-299 or on a step that doesn't
// settle, and a condition or branches on a settle step (it settles before
// any condition is checked).
func checkSettle(wf string, st *WorkflowStep) error {
	settles := st.Settle || st.Terminate
	rollsBack := st.Compensate || st.Rollback || st.TriggerCompensation
	if st.StatusCode != nil && rollsBack && !settles {
		// D34: a compensate step's code is its rollback's answer.
		if *st.StatusCode < 400 || *st.StatusCode > 599 {
			return fmt.Errorf("blueprint %q step %q: a compensate step's status_code must be from 400 to 599; a rolled-back job is a failure", wf, st.ID)
		}
	} else if st.StatusCode != nil {
		if !settles {
			return fmt.Errorf("blueprint %q step %q: status_code is only for a settle, terminate or compensate step", wf, st.ID)
		}
		if *st.StatusCode < 200 || *st.StatusCode > 299 {
			return fmt.Errorf("blueprint %q step %q: a settle step's status_code must be from 200 to 299; a settled job is COMPLETED, and a failure takes its code from exceptions", wf, st.ID)
		}
	}
	if !settles {
		return nil
	}
	if keys := branchKeys(st); len(keys) > 0 {
		return fmt.Errorf("blueprint %q step %q: a settle or terminate step can't have %s; it settles before any condition is checked. To settle only sometimes, put the settle step in a branch: then_steps: [{id: stop, settle: true}]", wf, st.ID, strings.Join(keys, ", "))
	}
	return nil
}

// CompensationFailed reports whether a compensation failed while the job
// rolled back (D34): a "<step>.compensation" trace that is FAILED. The
// status stays ROLLED_BACK; this says the undo didn't complete.
func (s *ExecutionState) CompensationFailed() bool {
	for _, t := range s.Traces {
		if t.Status == "FAILED" && strings.HasSuffix(t.StepID, ".compensation") {
			return true
		}
	}
	return false
}

// SettledBy is the trace of the settle (or terminate) step that ended the
// job, when it completed by settling.
func (s *ExecutionState) SettledBy() *StepExecutionTrace {
	if s.Status != StatusCompleted {
		return nil
	}
	for i := len(s.Traces) - 1; i >= 0; i-- {
		if s.Traces[i].ActivityName == SettleActivity {
			return &s.Traces[i]
		}
	}
	return nil
}

// SettleStatusCode is the code the settle step that ended the job set, or 0.
func (s *ExecutionState) SettleStatusCode() int {
	t := s.SettledBy()
	if t == nil {
		return 0
	}
	switch v := t.OutputPayload["status_code"].(type) {
	case int:
		return v
	case int64:
		return int(v)
	case float64:
		return int(v)
	}
	return 0
}

// FailureCode is a failed job's answer: its error code, else 500.
func (s *ExecutionState) FailureCode() int {
	if s.ErrorCode != nil && *s.ErrorCode > 0 {
		return *s.ErrorCode
	}
	return 500
}

// AnswerCode is the code a request that ran the job answers with (decision
// D29): the code the job recorded (a repeated job id answers as the first
// request did), a failure's code, the settle step's code, else routeCode.
func (s *ExecutionState) AnswerCode(routeCode int) int {
	if s.StatusCode != nil && *s.StatusCode > 0 {
		return *s.StatusCode
	}
	if s.Status == StatusFailed || s.Status == StatusRolledBack {
		return s.FailureCode()
	}
	if s.Status == StatusAwaitingSignal {
		return 202 // a job waiting for a signal (D24)
	}
	if code := s.SettleStatusCode(); code > 0 {
		return code
	}
	return routeCode
}

// RecordAnswerCode records the code a declared route's request answers
// with, once, as the job ends or pauses.
func (s *ExecutionState) RecordAnswerCode() {
	if s.StatusCode == nil && s.RouteStatusCode > 0 {
		code := s.AnswerCode(s.RouteStatusCode)
		s.StatusCode = &code
	}
}
