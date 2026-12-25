package models

// A step's wait for a signal (D24): await_signal (or human_step) as a name,
// the short form, or as a map, the long form.
//
//	await_signal: manager_approval            # a person's signal
//
//	await_signal:
//	  name: payment_result
//	  source: webhook
//	  events: [payment.succeeded, payment.failed]
//	  event_field: type
//	  correlate: {body: data.object.metadata.order_id, job_field: order_id}
//	  verify:
//	    hmac_sha256: {header: X-Signature, secret_env: PAYMENT_WEBHOOK_SECRET}

import (
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"reflect"
	"sort"
	"strings"

	"gopkg.in/yaml.v3"
)

// Who sends a signal.
const (
	// SignalSourceHuman: a person, through the signal route (the default).
	SignalSourceHuman = "human"
	// SignalSourceWebhook: another system, through the webhook routes.
	SignalSourceWebhook = "webhook"
)

// How a webhook's request is checked.
const (
	// VerifyHmacSha256: the header holds the hex HMAC-SHA256 of the raw body.
	VerifyHmacSha256 = "hmac_sha256"
	// VerifyAPIKey: the header holds the secret itself.
	VerifyAPIKey = "api_key"
)

// SignalVerify is how a webhook's request is checked: the header to read,
// and the environment variable holding the secret (read on each request).
type SignalVerify struct {
	Kind      string `json:"kind"`
	Header    string `json:"header"`
	SecretEnv string `json:"secret_env"`
}

// SignalCorrelate is how a signal sent to a webhook's shared URL finds its
// job: the value at Body (a dotted path into the request's JSON) must equal
// the job's JobField.
type SignalCorrelate struct {
	Body string `json:"body"`
	// JobField is job_id unless the blueprint names another field.
	JobField string `json:"job_field"`
}

// SignalWait is a step's wait, whichever form the blueprint gave it in.
type SignalWait struct {
	Name   string `json:"name"`
	Source string `json:"source,omitempty"` // "" or human: a person
	// Roles (human): one of these must be in the caller's verified roles to
	// send the signal; empty: the engine API key is needed instead.
	Roles []string `json:"roles,omitempty"`
	// AllowSelf (human) lets the caller who started the job send the signal.
	AllowSelf bool `json:"allow_self,omitempty"`
	// Events (webhook) end the wait; [Name] when not given.
	Events []string `json:"events,omitempty"`
	// EventField (webhook) is where the event's name is in the body; empty:
	// the event is the wait's name.
	EventField string           `json:"event_field,omitempty"`
	Correlate  *SignalCorrelate `json:"correlate,omitempty"`
	// Verify (webhook) is required.
	Verify *SignalVerify `json:"verify,omitempty"`
	// Fields (human) are what a signal's data must have (D37): checked
	// before the wait is taken, so a signal that doesn't fit answers 422 and
	// the job keeps waiting. Empty: any data.
	Fields []SignalField `json:"fields,omitempty"`
}

// SignalField is a field of a person's signal (D37).
type SignalField struct {
	Name string `json:"name"`
	// Kind is string, number, integer, boolean, object, array or any.
	Kind     string `json:"kind"`
	Required bool   `json:"required"`
	// Values it may take, each as JSON ("approved", 3); empty: any.
	Values []string `json:"values,omitempty"`
}

var fieldKinds = []string{"string", "number", "integer", "boolean", "object", "array", "any"}

// NamedWait is the short form: a person's signal with this name.
func NamedWait(name string) *SignalWait { return &SignalWait{Name: name} }

// IsWebhook reports whether another system sends the signal.
func (w *SignalWait) IsWebhook() bool { return w != nil && w.Source == SignalSourceWebhook }

// AcceptedEvents are the events that end a webhook's wait.
func (w *SignalWait) AcceptedEvents() []string {
	if len(w.Events) == 0 {
		return []string{w.Name}
	}
	return w.Events
}

// Equal reports whether two waits are the same wait.
func (w *SignalWait) Equal(o *SignalWait) bool { return reflect.DeepEqual(w, o) }

// SignalRetentionSecs is how long an early signal, or the record of one
// already taken, is kept: the wait's timeout, else an hour (D24, settled
// question 3).
func SignalRetentionSecs(timeoutSeconds int) int {
	if timeoutSeconds > 0 {
		return timeoutSeconds
	}
	return 3600
}

var signalKeys = []string{"name", "source", "roles", "allow_self", "events", "event_field", "correlate", "verify", "fields"}

// ParseSignalWait reads the long form, refused as D2 refuses unknown keys: an
// unknown key, a key of the other kind of wait, a webhook without verify, or
// a value of the wrong type. The error names the key; the caller adds where.
func ParseSignalWait(v interface{}) (*SignalWait, error) {
	m, ok := v.(map[string]interface{})
	if !ok {
		return nil, fmt.Errorf("takes a signal name, or a map with name (and source, roles, events, verify, ...)")
	}
	if k := unknownKey(m, signalKeys); k != "" {
		return nil, fmt.Errorf("unknown key %q (known: %s)", k, strings.Join(signalKeys, ", "))
	}
	w := &SignalWait{}
	name, ok := m["name"].(string)
	if !ok || strings.TrimSpace(name) == "" {
		return nil, fmt.Errorf("needs a name (name: manager_approval)")
	}
	w.Name = strings.TrimSpace(name)
	switch s := m["source"].(type) {
	case nil:
		w.Source = SignalSourceHuman
	case string:
		if s != SignalSourceHuman && s != SignalSourceWebhook {
			return nil, fmt.Errorf("source must be human or webhook, not %s", s)
		}
		w.Source = s
	default:
		return nil, fmt.Errorf("source must be human or webhook, not %v", s)
	}
	var err error
	if w.Roles, err = stringList(m["roles"], "roles"); err != nil {
		return nil, err
	}
	switch b := m["allow_self"].(type) {
	case nil:
	case bool:
		w.AllowSelf = b
	default:
		return nil, fmt.Errorf("allow_self must be true or false")
	}
	if w.Events, err = stringList(m["events"], "events"); err != nil {
		return nil, err
	}
	switch f := m["event_field"].(type) {
	case nil:
	case string:
		if strings.TrimSpace(f) == "" {
			return nil, fmt.Errorf("event_field must be a body path (event_field: type)")
		}
		w.EventField = strings.TrimSpace(f)
	default:
		return nil, fmt.Errorf("event_field must be a body path (event_field: type)")
	}
	if c, present := m["correlate"]; present && c != nil {
		if w.Correlate, err = parseCorrelate(c); err != nil {
			return nil, err
		}
	}
	if c, present := m["verify"]; present && c != nil {
		if w.Verify, err = parseVerify(c); err != nil {
			return nil, err
		}
	}
	if f, present := m["fields"]; present && f != nil {
		if w.Fields, err = parseFields(f); err != nil {
			return nil, err
		}
	}

	present := func(k string) bool { v, ok := m[k]; return ok && v != nil }
	var wrongKind []string
	kind, other := "webhook", "webhook"
	if w.IsWebhook() {
		kind, other = "person's", "human"
		for _, k := range []string{"roles", "allow_self", "fields"} {
			if present(k) {
				wrongKind = append(wrongKind, k)
			}
		}
	} else {
		for _, k := range []string{"events", "event_field", "correlate", "verify"} {
			if present(k) {
				wrongKind = append(wrongKind, k)
			}
		}
	}
	if len(wrongKind) > 0 {
		verb := "is"
		if len(wrongKind) > 1 {
			verb = "are"
		}
		return nil, fmt.Errorf("%s %s only for a %s wait (source: %s)", strings.Join(wrongKind, ", "), verb, kind, other)
	}
	if w.IsWebhook() && w.Verify == nil {
		return nil, fmt.Errorf("a webhook wait needs verify (hmac_sha256 or api_key, with header and secret_env), so nobody else can end it")
	}
	return w, nil
}

// CheckData reports whether a signal's data fits the wait's Fields (D37):
// each required field is there, each field has its type (and one of its
// values), and no other field is sent. "signal" (the name, when the body
// carries it) is not data. The error lists every problem.
func (w *SignalWait) CheckData(data map[string]interface{}) error {
	if w == nil || len(w.Fields) == 0 {
		return nil
	}
	var problems, names []string
	for _, f := range w.Fields {
		names = append(names, f.Name)
		v, ok := data[f.Name]
		switch {
		case !ok || v == nil:
			if f.Required {
				problems = append(problems, f.Name+" is missing")
			}
		case !kindFits(f.Kind, v):
			problems = append(problems, f.Name+" must be "+aKind(f.Kind))
		case len(f.Values) > 0 && !oneOf(f.Values, v):
			problems = append(problems, f.Name+" must be one of "+strings.Join(f.Values, ", "))
		}
	}
	keys := make([]string, 0, len(data))
	for k := range data {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	for _, k := range keys {
		known := k == "signal"
		for _, f := range w.Fields {
			known = known || f.Name == k
		}
		if !known {
			problems = append(problems, fmt.Sprintf("%s is not a field of this signal (fields: %s)", k, strings.Join(names, ", ")))
		}
	}
	if len(problems) > 0 {
		return errors.New(strings.Join(problems, "; "))
	}
	return nil
}

// parseFields reads fields: {approved: boolean, note: string?}, or the long
// form {approved: {type: boolean, required: true, enum: [...]}}. A type
// ending in ? is optional; every other field is required.
func parseFields(v interface{}) ([]SignalField, error) {
	m, ok := v.(map[string]interface{})
	if !ok {
		return nil, fmt.Errorf("fields must be a map of field names to types (fields: {approved: boolean})")
	}
	if len(m) == 0 {
		return nil, fmt.Errorf("fields needs at least one field")
	}
	kindOf := func(name, t string) (string, bool, error) {
		t = strings.TrimSpace(t)
		optional := strings.HasSuffix(t, "?")
		t = strings.ToLower(strings.TrimSpace(strings.TrimSuffix(t, "?")))
		for _, k := range fieldKinds {
			if k == t {
				return t, !optional, nil
			}
		}
		return "", false, fmt.Errorf("fields.%s: unknown type %q (known: %s)", name, t, strings.Join(fieldKinds, ", "))
	}
	names := make([]string, 0, len(m))
	for k := range m {
		names = append(names, k)
	}
	sort.Strings(names)
	var fields []SignalField
	for _, name := range names {
		f := SignalField{Name: name}
		var err error
		switch spec := m[name].(type) {
		case string:
			if f.Kind, f.Required, err = kindOf(name, spec); err != nil {
				return nil, err
			}
		case map[string]interface{}:
			if k := unknownKey(spec, []string{"type", "required", "enum"}); k != "" {
				return nil, fmt.Errorf("fields.%s: unknown key %q (known: type, required, enum)", name, k)
			}
			switch t := spec["type"].(type) {
			case nil:
				f.Kind, f.Required = "any", true
			case string:
				if f.Kind, f.Required, err = kindOf(name, t); err != nil {
					return nil, err
				}
			default:
				return nil, fmt.Errorf("fields.%s: type must be a name", name)
			}
			switch r := spec["required"].(type) {
			case nil:
			case bool:
				f.Required = r
			default:
				return nil, fmt.Errorf("fields.%s: required must be true or false", name)
			}
			switch e := spec["enum"].(type) {
			case nil:
			case []interface{}:
				if len(e) == 0 {
					return nil, fmt.Errorf("fields.%s: enum must be a list of values", name)
				}
				for _, item := range e {
					if !kindFits(f.Kind, item) {
						b, _ := json.Marshal(item)
						return nil, fmt.Errorf("fields.%s: enum value %s isn't %s", name, b, aKind(f.Kind))
					}
					b, _ := json.Marshal(item)
					f.Values = append(f.Values, string(b))
				}
			default:
				return nil, fmt.Errorf("fields.%s: enum must be a list of values", name)
			}
		default:
			return nil, fmt.Errorf("fields.%s: give a type (boolean, string?, ...) or a map with type", name)
		}
		fields = append(fields, f)
	}
	return fields, nil
}

func asNumber(v interface{}) (float64, bool) {
	switch n := v.(type) {
	case int:
		return float64(n), true
	case int64:
		return float64(n), true
	case float64:
		return n, true
	case float32:
		return float64(n), true
	case json.Number:
		f, err := n.Float64()
		return f, err == nil
	}
	return 0, false
}

func kindFits(kind string, v interface{}) bool {
	switch kind {
	case "string":
		_, ok := v.(string)
		return ok
	case "number":
		_, ok := asNumber(v)
		return ok
	case "integer":
		n, ok := asNumber(v)
		return ok && n == math.Trunc(n)
	case "boolean":
		_, ok := v.(bool)
		return ok
	case "object":
		_, ok := v.(map[string]interface{})
		return ok
	case "array":
		_, ok := v.([]interface{})
		return ok
	}
	return true
}

func aKind(kind string) string {
	switch kind {
	case "integer", "object", "array", "any":
		return "an " + kind
	}
	return "a " + kind
}

// oneOf: an enum value (as JSON) and a sent value, numbers by value, the
// rest by their JSON.
func oneOf(values []string, v interface{}) bool {
	n, isNum := asNumber(v)
	b, _ := json.Marshal(v)
	for _, x := range values {
		if isNum {
			var y interface{}
			if json.Unmarshal([]byte(x), &y) == nil {
				if m, ok := asNumber(y); ok && m == n {
					return true
				}
			}
			continue
		}
		if x == string(b) {
			return true
		}
	}
	return false
}

// unknownKey is the first key of m (in sorted order) not in known, or "".
func unknownKey(m map[string]interface{}, known []string) string {
	keys := make([]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	for _, k := range keys {
		found := false
		for _, kk := range known {
			found = found || k == kk
		}
		if !found {
			return k
		}
	}
	return ""
}

func stringList(v interface{}, key string) ([]string, error) {
	if v == nil {
		return nil, nil
	}
	items, ok := v.([]interface{})
	if !ok || len(items) == 0 {
		return nil, fmt.Errorf("%s must be a list of names (%s: [a, b])", key, key)
	}
	out := make([]string, 0, len(items))
	for _, i := range items {
		s, ok := i.(string)
		if !ok || strings.TrimSpace(s) == "" {
			return nil, fmt.Errorf("%s must be a list of names", key)
		}
		out = append(out, strings.TrimSpace(s))
	}
	return out, nil
}

func nonEmptyStr(m map[string]interface{}, key, what string) (string, error) {
	s, ok := m[key].(string)
	if !ok || strings.TrimSpace(s) == "" {
		return "", fmt.Errorf("%s needs %s", what, key)
	}
	return strings.TrimSpace(s), nil
}

func parseCorrelate(v interface{}) (*SignalCorrelate, error) {
	m, ok := v.(map[string]interface{})
	if !ok {
		return nil, fmt.Errorf("correlate must be a map: {body: <body path>, job_field: <job data field>}")
	}
	if k := unknownKey(m, []string{"body", "job_field"}); k != "" {
		return nil, fmt.Errorf("unknown key %q in correlate (known: body, job_field)", k)
	}
	body, err := nonEmptyStr(m, "body", "correlate")
	if err != nil {
		return nil, err
	}
	field := "job_id"
	if m["job_field"] != nil {
		if field, err = nonEmptyStr(m, "job_field", "correlate"); err != nil {
			return nil, err
		}
	}
	return &SignalCorrelate{Body: body, JobField: field}, nil
}

func parseVerify(v interface{}) (*SignalVerify, error) {
	m, ok := v.(map[string]interface{})
	if !ok {
		return nil, fmt.Errorf("verify must be a map: {hmac_sha256: {header, secret_env}} or {api_key: {header, secret_env}}")
	}
	if len(m) != 1 {
		return nil, fmt.Errorf("verify takes one of hmac_sha256 or api_key")
	}
	for kind, raw := range m {
		spec, ok := raw.(map[string]interface{})
		if !ok {
			return nil, fmt.Errorf("verify.%s must be a map: {header, secret_env}", kind)
		}
		if k := unknownKey(spec, []string{"header", "secret_env"}); k != "" {
			return nil, fmt.Errorf("unknown key %q in verify.%s (known: header, secret_env)", k, kind)
		}
		what := "verify." + kind
		header, err := nonEmptyStr(spec, "header", what)
		if err != nil {
			return nil, err
		}
		secretEnv, err := nonEmptyStr(spec, "secret_env", what)
		if err != nil {
			return nil, err
		}
		if kind != VerifyHmacSha256 && kind != VerifyAPIKey {
			return nil, fmt.Errorf("unknown key %q in verify (known: hmac_sha256, api_key)", kind)
		}
		return &SignalVerify{Kind: kind, Header: header, SecretEnv: secretEnv}, nil
	}
	return nil, fmt.Errorf("verify takes one of hmac_sha256 or api_key")
}

// UnmarshalYAML reads a step, and await_signal or human_step in either form:
// a name, or the long form (a map), which ParseSignalWait reads into
// SignalWait; what it can't read is kept in SignalFormError for Validate to
// refuse.
func (s *WorkflowStep) UnmarshalYAML(n *yaml.Node) error {
	type plain WorkflowStep
	if n.Kind != yaml.MappingNode {
		var p plain
		if err := n.Decode(&p); err != nil {
			return err
		}
		*s = WorkflowStep(p)
		return nil
	}
	rest := *n
	rest.Content = nil
	var longKey string
	var long *yaml.Node
	for i := 0; i+1 < len(n.Content); i += 2 {
		k, v := n.Content[i], n.Content[i+1]
		if (k.Value == "await_signal" || k.Value == "human_step") && v.Kind != yaml.ScalarNode {
			if long == nil {
				longKey, long = k.Value, v
			}
			continue
		}
		rest.Content = append(rest.Content, k, v)
	}
	var p plain
	if err := rest.Decode(&p); err != nil {
		return err
	}
	*s = WorkflowStep(p)
	if long == nil {
		return nil
	}
	var raw interface{}
	if err := long.Decode(&raw); err != nil {
		return err
	}
	if name, ok := raw.(string); ok { // an alias to a name
		if longKey == "await_signal" {
			s.AwaitSignal = name
		} else {
			s.HumanStep = name
		}
		return nil
	}
	w, err := ParseSignalWait(raw)
	if err != nil {
		s.SignalFormError = longKey + ": " + err.Error()
		return nil
	}
	s.SignalWait = w
	return nil
}

// WebhookDelivery is a webhook's signal, verified and read by the route
// (D24), for the engine to deliver.
type WebhookDelivery struct {
	WorkflowName string
	// StepID is the step that waits, and Wait its wait.
	StepID string
	Wait   SignalWait
	// TimeoutSeconds is the wait step's timeout_seconds, for how long an
	// early signal is kept.
	TimeoutSeconds int
	// JobID: the job's own URL names the job.
	JobID string
	// Correlation: the shared URL's correlate value.
	Correlation string
	// Event becomes the signal's name.
	Event string
	// Data, the parsed body, is the signal's data.
	Data map[string]interface{}
}

// WebhookOutcome is what became of a webhook's signal.
type WebhookOutcome int

const (
	// WebhookAccepted: it took the job's wait; the job resumes in the
	// background.
	WebhookAccepted WebhookOutcome = iota
	// WebhookKept: no job waits for it yet, so it is kept until one does
	// (an early signal).
	WebhookKept
	// WebhookAlreadyReceived: the wait it is for was already taken, or
	// timed out.
	WebhookAlreadyReceived
)
