// Runs the conformance cases on the Go live engine and prints the results as JSON.
package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/gin-gonic/gin"
	octopus "github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/ports"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/services"
)

type entry struct {
	DelayMs    int                    `json:"delay_ms"`
	Fail       *string                `json:"fail"`
	ErrorType  string                 `json:"error_type"`
	ErrorBases []string               `json:"error_bases"`
	Echo       map[string]string      `json:"echo"`
	ReadFile   map[string]string      `json:"read_file"`
	Return     map[string]interface{} `json:"return"`
}

type caseFile struct {
	Workflow     string `json:"workflow"`
	SharedEngine bool   `json:"shared_engine"`
	APIKey       string `json:"api_key"`
	Options      struct {
		AllowClientJobIDs bool `json:"allow_client_job_ids"`
	} `json:"options"`
	Env        map[string]string  `json:"env"`
	Activities map[string][]entry `json:"activities"`
	Runs       []struct {
		Input     map[string]interface{} `json:"input"`
		Request   map[string]interface{} `json:"request"`
		WaitAsync bool                   `json:"wait_async"`
		Events    bool                   `json:"events"`
		Diagram   bool                   `json:"diagram"`
		Before    []action               `json:"before"`
		Then      []action               `json:"then"`
	} `json:"runs"`
}

// action is one of a run's `before` or `then` actions (README: "Signals,
// time and HTTP").
type action struct {
	Signal *struct {
		Name string                 `json:"name"`
		Data map[string]interface{} `json:"data"`
		By   map[string]interface{} `json:"by"`
	} `json:"signal"`
	AdvanceClockS *float64               `json:"advance_clock_s"`
	Request       map[string]interface{} `json:"request"`
	// Settle: after a request, the stored job is read once it no longer
	// waits (a webhook resumes it in the background).
	Settle bool `json:"settle"`
	// Restart: a new engine on the same state store, as after a process
	// restart (no replay cache, no claims); call counts carry on.
	Restart bool `json:"restart"`
}

// live is the run's engine and routes, which a restart replaces.
type live struct {
	engine *octopus.OctopusLiveEngine
	router *gin.Engine
	start  func(store ports.IStateStore) (*octopus.OctopusLiveEngine, error)
}

// serve makes the engine's own routes, served in process.
func (l *live) serve(engine *octopus.OctopusLiveEngine) {
	l.engine = engine
	l.router = gin.New()
	engine.MountRoutes(l.router)
}

// withJobID is v with {job_id} replaced in every string.
func withJobID(v interface{}, jobID string) interface{} {
	switch x := v.(type) {
	case string:
		return strings.ReplaceAll(x, "{job_id}", jobID)
	case map[string]interface{}:
		out := map[string]interface{}{}
		for k, item := range x {
			out[k] = withJobID(item, jobID)
		}
		return out
	case []interface{}:
		out := make([]interface{}, len(x))
		for i, item := range x {
			out[i] = withJobID(item, jobID)
		}
		return out
	}
	return v
}

// send sends a case's request through the engine's routes, as a client on
// this machine would, and records {status, headers, body}.
func send(router http.Handler, request map[string]interface{}, jobID string) map[string]interface{} {
	req, _ := withJobID(request, jobID).(map[string]interface{})
	method, _ := req["method"].(string)
	path, _ := req["path"].(string)
	if q, ok := req["query"].(map[string]interface{}); ok && len(q) > 0 {
		values := url.Values{}
		for k, v := range q {
			values.Set(k, fmt.Sprint(v))
		}
		path += "?" + values.Encode()
	}
	var body []byte
	if raw, ok := req["raw_body"].(string); ok {
		body = []byte(raw)
	} else if b, ok := req["body"]; ok {
		body, _ = json.Marshal(b)
	}
	r := httptest.NewRequest(method, path, bytes.NewReader(body))
	r.RemoteAddr = "127.0.0.1:40000"
	if len(body) > 0 {
		r.Header.Set("Content-Type", "application/json")
	}
	if h, ok := req["headers"].(map[string]interface{}); ok {
		for k, v := range h {
			r.Header.Set(k, fmt.Sprint(v))
		}
	}
	w := httptest.NewRecorder()
	router.ServeHTTP(w, r)
	headers := map[string]interface{}{}
	for k := range w.Header() {
		headers[k] = w.Header().Get(k)
	}
	var parsed interface{}
	if w.Body.Len() > 0 && json.Unmarshal(w.Body.Bytes(), &parsed) != nil {
		parsed = w.Body.String()
	}
	return map[string]interface{}{"status": w.Code, "headers": headers, "body": parsed}
}

// answeredJob is the X-Job-ID an answer carries.
func answeredJob(answer map[string]interface{}) string {
	h, _ := answer["headers"].(map[string]interface{})
	for k, v := range h {
		if strings.EqualFold(k, "X-Job-ID") {
			s, _ := v.(string)
			return s
		}
	}
	return ""
}

const asyncWait = 5 * time.Second

// storedState is the job as the state store holds it; with waitAsync, once
// no step is still ASYNC_DISPATCHED.
func storedState(engine *octopus.OctopusLiveEngine, jobID string, waitAsync bool) interface{} {
	deadline := time.Now().Add(asyncWait)
	for {
		st, err := engine.GetExecutionState(context.Background(), jobID)
		if err != nil || st == nil {
			return nil
		}
		pending := false
		for _, t := range st.Traces {
			pending = pending || t.Status == "ASYNC_DISPATCHED"
		}
		if !waitAsync || !pending || time.Now().After(deadline) {
			return st
		}
		time.Sleep(20 * time.Millisecond)
	}
}

// settledState is the stored job once it is no longer AWAITING_SIGNAL (up
// to 5 s).
func settledState(engine *octopus.OctopusLiveEngine, jobID string) interface{} {
	deadline := time.Now().Add(asyncWait)
	for {
		st, err := engine.GetExecutionState(context.Background(), jobID)
		if err != nil || st == nil {
			return nil
		}
		if st.Status != models.StatusAwaitingSignal || time.Now().After(deadline) {
			return st
		}
		time.Sleep(20 * time.Millisecond)
	}
}

// act runs one action on the run's job.
func act(l *live, a action, jobID string, tally func() (map[string]int, []string)) map[string]interface{} {
	res := map[string]interface{}{}
	if a.Restart {
		engine, err := l.start(l.engine.StateStore)
		if err != nil {
			return map[string]interface{}{"load_error": err.Error()}
		}
		l.serve(engine)
		res["state"], res["stored"] = nil, nil
		if jobID != "" {
			res["stored"] = storedState(engine, jobID, false)
		}
		res["calls"], res["sequence"] = tally()
		return res
	}
	engine, router := l.engine, l.router
	switch {
	case a.Signal != nil:
		data, by := a.Signal.Data, a.Signal.By
		if data == nil {
			data = map[string]interface{}{}
		}
		if by == nil {
			by = map[string]interface{}{}
		}
		st, err := engine.Signal(context.Background(), jobID, a.Signal.Name, data, by)
		res["state"] = st
		if err != nil {
			res["error"] = err.Error()
		}
		res["stored"] = storedState(engine, jobID, false)
	case a.AdvanceClockS != nil:
		// The engine's clock can't be moved: let the time pass.
		time.Sleep(time.Duration(*a.AdvanceClockS * float64(time.Second)))
		st := settledState(engine, jobID)
		res["state"], res["stored"] = st, st
	case a.Request != nil:
		res["http"] = send(router, a.Request, jobID)
		res["state"] = nil
		switch {
		case jobID == "":
			res["stored"] = nil
		case a.Settle:
			res["stored"] = settledState(engine, jobID)
		default:
			res["stored"] = storedState(engine, jobID, false)
		}
	default:
		return map[string]interface{}{"unsupported": "this action"}
	}
	res["calls"], res["sequence"] = tally()
	return res
}

func newEngine(dir string, c *caseFile, mu *sync.Mutex, calls map[string]int, sequence *[]string, store ports.IStateStore) (*octopus.OctopusLiveEngine, error) {
	engine := octopus.NewOctopusLiveEngine(c.APIKey)
	if err := engine.LoadBlueprintsFromDirectory(dir); err != nil {
		return nil, err
	}
	if store != nil {
		engine.SetStateStore(store)
	}
	if c.Options.AllowClientJobIDs {
		opts := engine.Options()
		opts.AllowClientJobIDs = true
		engine.SetOptions(opts)
	}
	for name, script := range c.Activities {
		name, script := name, script
		engine.RegisterActivity(name, func(_ context.Context, input map[string]interface{}) (map[string]interface{}, error) {
			mu.Lock()
			n := calls[name]
			calls[name] = n + 1
			*sequence = append(*sequence, name)
			mu.Unlock()
			e := script[min(n, len(script)-1)]
			if e.DelayMs > 0 {
				time.Sleep(time.Duration(e.DelayMs) * time.Millisecond)
			}
			if e.Fail != nil {
				return nil, typedError(e)
			}
			out := map[string]interface{}{}
			for k, src := range e.Echo {
				out[k] = input[src]
			}
			// D43, D45: the bytes of the file whose descriptor is in src, as text.
			for k, src := range e.ReadFile {
				data, err := services.FileBytes(input[src])
				if err != nil {
					return nil, err
				}
				out[k] = string(data)
			}
			for k, v := range e.Return {
				out[k] = v
			}
			return out, nil
		})
	}
	return engine, nil
}

// typedError is the script's failure. With error_type, it is an
// OctopusMiddlewareError whose Cause chain holds the error_bases (D14).
func typedError(e entry) error {
	if e.ErrorType == "" {
		return errors.New(*e.Fail)
	}
	var cause error
	for i := len(e.ErrorBases) - 1; i >= 0; i-- {
		cause = &services.OctopusMiddlewareError{Name: e.ErrorBases[i], Message: *e.Fail, Cause: cause}
	}
	return &services.OctopusMiddlewareError{Name: e.ErrorType, Message: *e.Fail, Cause: cause}
}

// diagram is the visualizer graph with nothing named: {"nodes": [node ids]}.
func diagram(engine *octopus.OctopusLiveEngine, workflow string) map[string]interface{} {
	ids := []interface{}{}
	d, err := engine.VisualizerService.CompileX6Diagram(context.Background(), workflow, nil, nil, nil)
	if err == nil {
		raw, _ := json.Marshal(d["nodes"])
		var nodes []map[string]interface{}
		_ = json.Unmarshal(raw, &nodes)
		for _, n := range nodes {
			ids = append(ids, n["id"])
		}
	}
	return map[string]interface{}{"nodes": ids}
}

func runCase(dir string) ([]map[string]interface{}, error) {
	raw, err := os.ReadFile(filepath.Join(dir, "case.json"))
	if err != nil {
		return nil, err
	}
	var c caseFile
	if err := json.Unmarshal(raw, &c); err != nil {
		return nil, err
	}
	for k, v := range c.Env {
		os.Setenv(k, v)
	}
	var runs []map[string]interface{}
	var engine *octopus.OctopusLiveEngine
	var router *gin.Engine
	var l *live
	var mu sync.Mutex
	calls := map[string]int{}
	sequence := []string{}
	for _, run := range c.Runs {
		if engine == nil || !c.SharedEngine {
			calls = map[string]int{}
			sequence = []string{}
			calls, sequence := calls, &sequence
			l = &live{start: func(store ports.IStateStore) (*octopus.OctopusLiveEngine, error) {
				return newEngine(dir, &c, &mu, calls, sequence, store)
			}}
			engine, err = l.start(nil)
			if err != nil {
				runs = append(runs, map[string]interface{}{"load_error": err.Error()})
				engine = nil
				continue
			}
			l.serve(engine)
		}
		engine, router = l.engine, l.router
		if run.Diagram {
			runs = append(runs, map[string]interface{}{"diagram": diagram(engine, c.Workflow)})
			continue
		}
		tally := func() (map[string]int, []string) {
			mu.Lock()
			defer mu.Unlock()
			snapshot := map[string]int{}
			for k, v := range calls {
				snapshot[k] = v
			}
			return snapshot, append([]string{}, sequence...)
		}
		if run.Request != nil {
			// The job starts through the routes, as a client would start it.
			var before []interface{}
			for _, a := range run.Before {
				before = append(before, act(l, a, "", tally))
			}
			answer := send(router, run.Request, "")
			job := answeredJob(answer)
			res := map[string]interface{}{"http": answer, "state": nil, "stored": nil, "error": nil}
			if job != "" {
				res["stored"] = storedState(engine, job, false)
			}
			res["calls"], res["sequence"] = tally()
			if run.Before != nil {
				res["before"] = before
			}
			if run.Then != nil {
				then := []interface{}{}
				for _, a := range run.Then {
					then = append(then, act(l, a, job, tally))
				}
				res["then"] = then
			}
			runs = append(runs, res)
			continue
		}
		input := map[string]interface{}{}
		for k, v := range run.Input {
			input[k] = v
		}
		jobID, _ := input["job_id"].(string)
		var before []interface{}
		for _, a := range run.Before {
			before = append(before, act(l, a, jobID, tally))
		}
		var events <-chan models.LiveEvent
		if run.Events {
			jobID, _ := input["job_id"].(string)
			ch, unsubscribe, err := engine.StateStore.SubscribeEvents(context.Background(), jobID)
			if err == nil {
				events = ch
				defer unsubscribe()
			}
		}
		st, err := engine.ExecuteSync(context.Background(), c.Workflow, input)
		res := map[string]interface{}{"state": st}
		if events != nil {
			got := []interface{}{}
		drain:
			for {
				select {
				case ev := <-events:
					got = append(got, map[string]interface{}{"event": ev.Event, "data": ev.Data})
				default:
					break drain
				}
			}
			res["events"] = got
		}
		if err != nil {
			res["error"] = err.Error()
		}
		if st != nil && st.JobID != "" {
			res["stored"] = storedState(engine, st.JobID, run.WaitAsync)
		}
		res["calls"], res["sequence"] = tally()
		if st != nil && st.JobID != "" {
			jobID = st.JobID
		}
		if run.Before != nil {
			res["before"] = before
		}
		if run.Then != nil {
			then := []interface{}{}
			for _, a := range run.Then {
				then = append(then, act(l, a, jobID, tally))
			}
			res["then"] = then
		}
		runs = append(runs, res)
	}
	return runs, nil
}

func main() {
	gin.SetMode(gin.ReleaseMode)
	dir := filepath.Join("..", "..", "cases")
	if len(os.Args) > 1 {
		dir = os.Args[1]
	}
	entries, err := os.ReadDir(dir)
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	var names []string
	for _, e := range entries {
		if _, err := os.Stat(filepath.Join(dir, e.Name(), "case.json")); err == nil {
			names = append(names, e.Name())
		}
	}
	sort.Strings(names)
	cases := map[string]interface{}{}
	for _, name := range names {
		runs, err := runCase(filepath.Join(dir, name))
		if err != nil {
			runs = []map[string]interface{}{{"load_error": err.Error()}}
		}
		cases[name] = runs
	}
	out, _ := json.Marshal(map[string]interface{}{"engine": "go", "cases": cases})
	fmt.Println(string(out))
}
