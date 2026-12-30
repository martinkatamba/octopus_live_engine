package inbound

import (
	"context"
	"crypto/subtle"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"reflect"
	"regexp"
	"strconv"
	"strings"
	"time"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/ports"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/services"
)

type EndpointExecutor interface {
	ExecuteEndpointSync(ctx context.Context, workflowName string, endpoint *models.APIEndpointConfig, route string, method string, payload map[string]interface{}) (*models.ExecutionState, error)
}

// ToolingAuthorizer decides whether a request may use the tooling routes
// (visualizer, execution history, live streams, diagrams, API docs).
type ToolingAuthorizer func(c *gin.Context) bool

// RouteConfig configures RegisterLiveRoutesWithConfig.
type RouteConfig struct {
	APIKey            string
	Options           models.EngineOptions
	ToolingAuthorizer ToolingAuthorizer
}

// RegisterLiveRoutes mounts the engine's routes with secure default options.
func RegisterLiveRoutes(
	router *gin.Engine,
	workflowUseCase ports.ILiveWorkflowUseCase,
	visualizerUseCase ports.IVisualizerUseCase,
	apiKey string,
	registeredModels ...map[string]interface{},
) {
	RegisterLiveRoutesWithConfig(router, workflowUseCase, visualizerUseCase, RouteConfig{APIKey: apiKey}, registeredModels...)
}

// clientJobIDPattern limits client-chosen job ids (when allowed) to safe characters.
var clientJobIDPattern = regexp.MustCompile(`^[A-Za-z0-9._:-]{1,128}$`)

func RegisterLiveRoutesWithConfig(
	router *gin.Engine,
	workflowUseCase ports.ILiveWorkflowUseCase,
	visualizerUseCase ports.IVisualizerUseCase,
	cfg RouteConfig,
	registeredModels ...map[string]interface{},
) {
	apiKey, opts := cfg.APIKey, cfg.Options

	// checkAuth requires the engine API key, if one is configured. Keys are
	// only read from the X-API-Key header unless AllowAPIKeyInQuery is set.
	keyMatches := func(c *gin.Context) bool {
		reqKey := c.GetHeader("X-API-Key")
		if reqKey == "" && opts.AllowAPIKeyInQuery {
			reqKey = c.Query("api_key")
		}
		return subtle.ConstantTimeCompare([]byte(reqKey), []byte(apiKey)) == 1
	}
	checkAuth := func(c *gin.Context) bool {
		if apiKey == "" {
			return true
		}
		if !keyMatches(c) {
			c.AbortWithStatusJSON(http.StatusUnauthorized, gin.H{"error": "Unauthorized API Key"})
			return false
		}
		return true
	}

	// tooling guards the visualizer, history, streams, diagrams and docs.
	tooling := func(c *gin.Context) {
		deny := func(detail string) {
			c.AbortWithStatusJSON(http.StatusForbidden, gin.H{"error": "ToolingAccessDenied", "detail": detail})
		}
		switch {
		case opts.Tooling == models.ToolingDisabled:
			c.AbortWithStatus(http.StatusNotFound)
			return
		case cfg.ToolingAuthorizer != nil:
			if !cfg.ToolingAuthorizer(c) {
				if !c.IsAborted() {
					deny("Not allowed to use the engine tooling.")
				}
				return
			}
		case opts.Tooling == models.ToolingOpen:
		case opts.Tooling == models.ToolingAPIKey || apiKey != "":
			if apiKey == "" {
				deny("Tooling requires an API key, but none is configured.")
				return
			}
			if !checkAuth(c) {
				return
			}
		default: // local only
			if ip := net.ParseIP(c.ClientIP()); ip == nil || !ip.IsLoopback() {
				deny("The visualizer and execution history are only available from this machine. Configure an API key, a ToolingAuthorizer or EngineOptions.Tooling to allow remote access.")
				return
			}
		}
		c.Next()
	}

	// letsInTooling is whether the tooling routes would let the request in,
	// without answering it: a declared route answers ?raw=1 only then (D47).
	letsInTooling := func(c *gin.Context) bool {
		switch {
		case opts.Tooling == models.ToolingDisabled:
			return false
		case cfg.ToolingAuthorizer != nil:
			return cfg.ToolingAuthorizer(c)
		case opts.Tooling == models.ToolingOpen:
			return true
		case opts.Tooling == models.ToolingAPIKey || apiKey != "":
			return apiKey != "" && keyMatches(c)
		default: // local only
			ip := net.ParseIP(c.ClientIP())
			return ip != nil && ip.IsLoopback()
		}
	}

	// callerOf is who calls a lookup or signal route (D24). The engine API
	// key counts when the engine has one; without one, the request counts as
	// the tooling routes would let it in (from this machine, or the
	// ToolingAuthorizer), as the signal route did before D24.
	callerOf := func(c *gin.Context) signalCaller {
		trusted := false
		switch {
		case apiKey != "":
			trusted = keyMatches(c)
		case opts.Tooling == models.ToolingDisabled:
		case cfg.ToolingAuthorizer != nil:
			trusted = cfg.ToolingAuthorizer(c)
		case opts.Tooling == models.ToolingOpen:
			trusted = true
		case opts.Tooling == models.ToolingAPIKey:
		default:
			ip := net.ParseIP(c.ClientIP())
			trusted = ip != nil && ip.IsLoopback()
		}
		return newSignalCaller(c, trusted)
	}
	unauthorized := func(c *gin.Context) {
		c.JSON(http.StatusUnauthorized, gin.H{"error": "Unauthorized API Key"})
	}
	errorAnswer := func(c *gin.Context, status int, errType, detail string) {
		c.JSON(status, gin.H{"error": errType, "detail": detail})
	}

	// The client's job ID, with AllowClientJobIDs (D32): X-Job-ID, then the
	// body's job_id. Never a tracing header (X-Request-ID, X-Correlation-ID)
	// or ?job_id=, so body is the JSON body alone, before query or path
	// parameters are merged in.
	extractOrCreateJobID := func(c *gin.Context, body map[string]interface{}) string {
		if opts.AllowClientJobIDs {
			candidates := []string{c.GetHeader("X-Job-ID")}
			if j, ok := body["job_id"].(string); ok {
				candidates = append(candidates, j)
			}
			for _, id := range candidates {
				if id != "" && clientJobIDPattern.MatchString(id) {
					return id
				}
			}
		}
		return services.NewJobID()
	}

	// extractInjections merges values set by trusted middlewares (e.g. the
	// authenticated user). They always win over request parameters, and
	// reserved keys can't be supplied by the client.
	extractInjections := func(c *gin.Context, payload map[string]interface{}) {
		for k := range payload {
			// _uploads lists the files the engine took for this request (D44).
			if strings.HasPrefix(k, "_injected_") || k == "_auth_claims" || k == services.Uploads {
				delete(payload, k)
			}
		}
		// As _injected_<key> only (D33): a name the body can send stays what
		// the client sent.
		if injVal, exists := c.Get("workflow_injections"); exists {
			if injMap, ok := injVal.(map[string]interface{}); ok {
				for k, v := range injMap {
					payload["_injected_"+k] = v
				}
			}
		}
		if claimsVal, exists := c.Get("auth_claims"); exists {
			if claimsMap, ok := claimsVal.(map[string]interface{}); ok {
				payload["_auth_claims"] = claimsMap
			}
		}
		// The caller an auth middleware recorded (D30, D33), and its roles
		// (D31), never under the bare names, so a client_id the request sends
		// is left alone.
		for _, key := range []string{services.CallerAuth, services.CallerClientID, services.CallerUserID, services.CallerRoles} {
			if v, exists := c.Get(key); exists && v != nil {
				payload["_injected_"+key] = v
			}
		}
	}

	// bindJSON reads a JSON body; an empty body is fine, malformed JSON is a 400.
	bindJSON := func(c *gin.Context, payload *map[string]interface{}) bool {
		err := c.ShouldBindJSON(payload)
		if err == nil || errors.Is(err, io.EOF) {
			if *payload == nil {
				*payload = make(map[string]interface{})
			}
			return true
		}
		if !strings.Contains(c.ContentType(), "json") {
			*payload = make(map[string]interface{})
			return true // non-JSON bodies are left to middlewares/injections
		}
		c.AbortWithStatusJSON(http.StatusBadRequest, gin.H{
			"error": "MalformedJsonException", "detail": "Malformed JSON syntax in request body.", "status_code": http.StatusBadRequest,
		})
		return false
	}

	// fail answers a failed execution. Errors the workflow mapped on purpose
	// (exceptions, OctopusMiddlewareError) keep their message; unexpected
	// errors get a generic message unless ExposeErrorDetails is set.
	fail := func(c *gin.Context, state *models.ExecutionState, err error) {
		code, errType, jobID := http.StatusInternalServerError, "WorkflowExecutionError", ""
		var status interface{}
		intentional := false
		if state != nil {
			jobID = state.JobID
			// A refused job ID (D32) answers no status: no job ran.
			if !services.IsJobIDRefusal(state) {
				status = state.Status
			}
			if state.ErrorCode != nil && *state.ErrorCode > 0 {
				code = *state.ErrorCode
			}
			if state.ErrorType != nil && *state.ErrorType != "" {
				errType, intentional = *state.ErrorType, true
			}
		}
		msg := "An internal error occurred."
		if jobID != "" {
			msg = fmt.Sprintf("An internal error occurred (reference %s).", jobID)
		}
		switch {
		case (intentional || opts.ExposeErrorDetails) && state != nil && state.Error != nil && *state.Error != "":
			msg = *state.Error
		case opts.ExposeErrorDetails && err != nil:
			msg = err.Error()
		}
		// The headers of the exceptions entry or global handler that mapped
		// the failure (the tutorial's 1), under the job's own.
		if state != nil {
			for k, v := range state.ErrorHeaders {
				if c.Writer.Header().Get(k) == "" {
					c.Header(k, v)
				}
			}
		}
		body := gin.H{"error": errType, "detail": msg, "status_code": code, "job_id": jobID, "status": status}
		// D34: a compensation failed while the job rolled back.
		if state != nil && state.CompensationFailed() {
			body["compensation_failed"] = true
		}
		c.JSON(code, body)
	}

	// publicData is what /execute returns: masked, without injected values
	// or the job's own webhook URLs (D24).
	publicData := func(bp models.WorkflowBlueprint, data map[string]interface{}) map[string]interface{} {
		fields, maskValue := bp.AllMaskFields()
		out := services.MaskPayload(data, fields, maskValue)
		for k := range out {
			if strings.HasPrefix(k, "_injected_") || k == "_auth_claims" || k == services.SignalPaths || k == services.JobOrigin {
				delete(out, k)
			}
		}
		return out
	}

	// publicTraces is what ?raw=1 returns as the steps: each trace's input and
	// output through publicData, so the injected values and the auth claims
	// stay out of the answer (D27). The job's own traces are untouched.
	publicTraces := func(bp models.WorkflowBlueprint, traces []models.StepExecutionTrace) []models.StepExecutionTrace {
		out := make([]models.StepExecutionTrace, len(traces))
		for i, t := range traces {
			t.InputPayload = publicData(bp, t.InputPayload)
			t.OutputPayload = publicData(bp, t.OutputPayload)
			out[i] = t
		}
		return out
	}

	// 1. System Health
	router.GET("/health", func(c *gin.Context) {
		c.JSON(http.StatusOK, gin.H{
			"status":  "UP",
			"engine":  "OCTOPUS Live In-Memory Engine (Go)",
			"mode":    "sync",
			"version": "1.0.0",
		})
	})

	// 2. Swagger UI & OpenAPI Spec
	router.GET("/openapi.json", tooling, func(c *gin.Context) {
		blueprints, _ := visualizerUseCase.ListBlueprints(c.Request.Context())
		paths := make(map[string]map[string]interface{})

		allModels := make(map[string]interface{})
		for _, m := range registeredModels {
			for k, v := range m {
				allModels[k] = v
			}
		}

		schemas := make(map[string]interface{})
		for name, m := range allModels {
			var t reflect.Type
			if rt, ok := m.(reflect.Type); ok {
				t = rt
			} else if m != nil {
				t = reflect.TypeOf(m)
			}
			if t != nil {
				schemas[name] = generateOpenAPISchemaFromGoType(t, schemas)
			}
		}

		securitySchemes := make(map[string]interface{})
		var bearerExcludes []string
		var bearerIncludes []string
		hasBearer := false

		for _, bp := range blueprints {
			for _, mw := range bp.Middlewares {
				if strings.Contains(mw.Name, "Bearer") {
					hasBearer = true
					bearerExcludes = append(bearerExcludes, mw.Excludes...)
					bearerIncludes = append(bearerIncludes, mw.Includes...)
				}
			}
		}

		if hasBearer {
			securitySchemes["HTTPBearer"] = gin.H{
				"type":         "http",
				"scheme":       "bearer",
				"bearerFormat": "JWT",
				"description":  "Enter your Bearer / JWT token (e.g. obtained via /auth/login)",
			}
		}
		if apiKey != "" {
			securitySchemes["ApiKeyAuth"] = gin.H{
				"type":        "apiKey",
				"in":          "header",
				"name":        "X-API-Key",
				"description": "API Key header authentication",
			}
		}

		routeMatcher := &services.RouteMatcher{}
		for _, bp := range blueprints {
			for _, ep := range bp.API {
				methodLower := strings.ToLower(ep.Method)
				if paths[ep.Route] == nil {
					paths[ep.Route] = make(map[string]interface{})
				}

				// 1. Path & Header Parameters
				endpointParams := extractOpenAPIPathParams(ep.Route)
				endpointParams = append(endpointParams, gin.H{
					"name":        "X-Job-ID",
					"in":          "header",
					"required":    false,
					"description": "Optional custom Job ID for idempotency and live tracing",
					"schema":      gin.H{"type": "string"},
				})

				op := gin.H{
					"summary":     ep.Summary,
					"description": ep.Description,
					"tags":        ep.Tags,
					"parameters":  endpointParams,
				}

				// 2. Request Body: a route with files takes a form (D45).
				if len(ep.Files) > 0 {
					op["requestBody"] = models.OpenAPIRequestBody(ep.Files)
				} else if methodLower == "post" || methodLower == "put" || methodLower == "patch" {
					if ep.InputModel != "" {
						if _, ok := schemas[ep.InputModel]; !ok {
							schemas[ep.InputModel] = gin.H{
								"type":        "object",
								"description": fmt.Sprintf("Auto-declared schema for %s", ep.InputModel),
							}
						}
						op["requestBody"] = gin.H{
							"required":    true,
							"description": fmt.Sprintf("Request payload for %s", ep.InputModel),
							"content": gin.H{
								"application/json": gin.H{
									"schema": gin.H{
										"$ref": fmt.Sprintf("#/components/schemas/%s", ep.InputModel),
									},
								},
							},
						}
					}
				}

				// 3. Responses
				statusCode := ep.StatusCode
				if statusCode == 0 {
					statusCode = 200
				}
				respObj := gin.H{
					"description": "Successful operation",
				}
				if ep.OutputModel != "" {
					if _, ok := schemas[ep.OutputModel]; !ok {
						schemas[ep.OutputModel] = gin.H{
							"type":        "object",
							"description": fmt.Sprintf("Auto-declared schema for %s", ep.OutputModel),
						}
					}
					respObj["content"] = gin.H{
						"application/json": gin.H{
							"schema": gin.H{
								"$ref": fmt.Sprintf("#/components/schemas/%s", ep.OutputModel),
							},
						},
					}
				}
				op["responses"] = gin.H{
					fmt.Sprintf("%d", statusCode): respObj,
				}

				// 4. Security Requirements
				if hasBearer {
					if !routeMatcher.ShouldSkip(ep.Route, bearerExcludes, bearerIncludes) {
						op["security"] = []gin.H{
							{"HTTPBearer": []string{}},
						}
					} else {
						op["security"] = []gin.H{}
					}
				} else if apiKey != "" {
					op["security"] = []gin.H{
						{"ApiKeyAuth": []string{}},
					}
				}

				paths[ep.Route][methodLower] = op
			}
		}

		components := gin.H{
			"schemas": schemas,
		}
		if len(securitySchemes) > 0 {
			components["securitySchemes"] = securitySchemes
		}

		c.JSON(http.StatusOK, gin.H{
			"openapi": "3.0.0",
			"info": gin.H{
				"title":       "OCTOPUS Live Engine API",
				"version":     "1.0.0",
				"description": "Declarative Model-Driven In-Memory Synchronous API Framework",
			},
			"paths":      paths,
			"components": components,
		})
	})

	router.GET("/docs", tooling, func(c *gin.Context) {
		html := `<!DOCTYPE html>
<html>
<head>
    <title>OCTOPUS Live Engine API Docs</title>
    <link rel="stylesheet" type="text/css" href="https://unpkg.com/swagger-ui-dist@5/swagger-ui.css">
</head>
<body>
    <div id="swagger-ui"></div>
    <script src="https://unpkg.com/swagger-ui-dist@5/swagger-ui-bundle.js"></script>
    <script>
        window.onload = () => {
            window.ui = SwaggerUIBundle({
                url: '/openapi.json',
                dom_id: '#swagger-ui',
            });
        };
    </script>
</body>
</html>`
		c.Data(http.StatusOK, "text/html; charset=utf-8", []byte(html))
	})

	// 3. Visualizer UI
	router.GET("/visualizer", tooling, func(c *gin.Context) {
		blueprints, _ := visualizerUseCase.ListBlueprints(c.Request.Context())
		selectedDomain := c.Query("domain")
		if selectedDomain == "" && len(blueprints) > 0 {
			selectedDomain = blueprints[0].WorkflowName
		}
		prefix := (&models.WorkflowBlueprint{WorkflowName: selectedDomain}).APIPrefix()
		for i := range blueprints {
			if blueprints[i].WorkflowName == selectedDomain {
				prefix = blueprints[i].APIPrefix()
			}
		}
		c.Data(http.StatusOK, "text/html; charset=utf-8", []byte(RenderVisualizerHTML(selectedDomain, prefix)))
	})

	router.GET("/api/visualizer/domains", tooling, func(c *gin.Context) {
		blueprints, _ := visualizerUseCase.ListBlueprints(c.Request.Context())
		res := make([]gin.H, 0, len(blueprints))
		for _, bp := range blueprints {
			endpointsList := make([]gin.H, 0, len(bp.API))
			for _, ep := range bp.API {
				endpointsList = append(endpointsList, gin.H{
					"route":        ep.Route,
					"method":       ep.Method,
					"input_model":  ep.InputModel,
					"output_model": ep.OutputModel,
					"status_code":  ep.StatusCode,
					"summary":      ep.Summary,
					"tags":         ep.Tags,
				})
			}

			res = append(res, gin.H{
				"domain":        bp.WorkflowName,
				"namespace":     bp.Namespace,
				"prefix":        bp.APIPrefix(),
				"workflow_name": bp.WorkflowName,
				"version":       bp.Version,
				"mode":          bp.Mode,
				"description":   bp.Description,
				"endpoints":     endpointsList,
			})
		}
		c.JSON(http.StatusOK, res)
	})

	formatJobItem := func(s *models.ExecutionState) gin.H {
		statusStr := string(s.Status)
		isCompleted := s.Status == models.StatusCompleted
		isFailed := s.Status == models.StatusFailed || s.Status == models.StatusRolledBack
		statusCode := 200
		if s.StatusCode != nil && *s.StatusCode > 0 {
			// The code the job was answered with (decision D29).
			statusCode = *s.StatusCode
		} else if isFailed {
			// A job stored before D29 keeps the old rule.
			statusCode = s.FailureCode()
		} else if !isCompleted {
			statusCode = 0
		}
		var settledBy interface{}
		if t := s.SettledBy(); t != nil {
			settledBy = t.StepID
		}
		clientHost := s.ClientHost
		if clientHost == "" {
			if ch, ok := s.Data["client_host"].(string); ok && ch != "" {
				clientHost = ch
			} else if ci, ok := s.Data["client_ip"].(string); ok && ci != "" {
				clientHost = ci
			} else {
				clientHost = "127.0.0.1"
			}
		}
		method := s.Method
		if method == "" {
			method = "POST"
		}
		route := s.Route
		if route == "" {
			route = "-"
		}
		return gin.H{
			"job_id":        s.JobID,
			"workflow_name": s.WorkflowName,
			"workflow":      s.WorkflowName,
			"status":        statusStr,
			"status_code":   statusCode,
			"settled_by":    settledBy,
			"route":         route,
			"method":        strings.ToUpper(method),
			"source_ip":     clientHost,
			"client_host":   clientHost,
			"duration_ms":   s.DurationMs,
			"started_at":    s.StartedAt,
			"finished_at":   s.FinishedAt,
			"error":         s.Error,
			"error_type":    s.ErrorType,
			// D34: a compensation failed while the job rolled back.
			"compensation_failed": s.CompensationFailed(),
		}
	}

	router.GET("/api/visualizer/jobs", tooling, func(c *gin.Context) {
		wf := c.Query("workflow")
		limit := 100
		if lStr := c.Query("limit"); lStr != "" {
			if parsed, err := strconv.Atoi(lStr); err == nil && parsed > 0 {
				limit = parsed
			}
		}
		states, err := workflowUseCase.ListExecutionStates(c.Request.Context(), wf, limit)
		if err != nil {
			c.JSON(http.StatusInternalServerError, gin.H{"error": err.Error()})
			return
		}
		res := make([]gin.H, 0, len(states))
		for _, s := range states {
			res = append(res, formatJobItem(s))
		}
		c.JSON(http.StatusOK, res)
	})

	router.GET("/api/jobs", tooling, func(c *gin.Context) {
		wf := c.Query("workflow")
		limit := 100
		if lStr := c.Query("limit"); lStr != "" {
			if parsed, err := strconv.Atoi(lStr); err == nil && parsed > 0 {
				limit = parsed
			}
		}
		states, err := workflowUseCase.ListExecutionStates(c.Request.Context(), wf, limit)
		if err != nil {
			c.JSON(http.StatusInternalServerError, gin.H{"error": err.Error()})
			return
		}
		res := make([]gin.H, 0, len(states))
		for _, s := range states {
			res = append(res, formatJobItem(s))
		}
		c.JSON(http.StatusOK, res)
	})

	prefixFor := func(workflow string) string {
		blueprints, _ := visualizerUseCase.ListBlueprints(context.Background())
		for i := range blueprints {
			if blueprints[i].WorkflowName == workflow {
				return blueprints[i].APIPrefix()
			}
		}
		return (&models.WorkflowBlueprint{WorkflowName: workflow}).APIPrefix()
	}

	router.GET("/api/visualizer/resolve-job", tooling, func(c *gin.Context) {
		jobID := c.Query("job_id")
		state, err := workflowUseCase.GetExecutionState(c.Request.Context(), jobID)
		if err != nil || state == nil {
			c.JSON(http.StatusOK, gin.H{"exists": false, "job_id": jobID})
			return
		}
		c.JSON(http.StatusOK, gin.H{
			"exists":             true,
			"job_id":             jobID,
			"domain":             state.WorkflowName,
			"status":             state.Status,
			"route":              state.Route,
			"method":             state.Method,
			"prefix":             prefixFor(state.WorkflowName),
			"belongs_to_service": true,
		})
	})

	// 4. Register dynamic RPC endpoints & declared custom routes
	blueprints, _ := visualizerUseCase.ListBlueprints(context.Background())
	for _, bp := range blueprints {
		wfName := bp.WorkflowName
		prefix := bp.APIPrefix()
		blueprintObj := bp

		// Execute Sync (Standard RPC)
		router.POST(fmt.Sprintf("%s/execute", prefix), func(wName string, bpObj models.WorkflowBlueprint) gin.HandlerFunc {
			return func(c *gin.Context) {
				if !checkAuth(c) {
					return
				}

				var payload map[string]interface{}
				if !bindJSON(c, &payload) {
					return
				}
				jobID := extractOrCreateJobID(c, payload)
				payload["job_id"] = jobID
				clientIP := c.ClientIP()
				if clientIP == "" {
					clientIP = "127.0.0.1"
				}
				payload["client_host"] = clientIP
				payload["client_ip"] = clientIP
				extractInjections(c, payload)

				startT := time.Now()
				state, err := workflowUseCase.ExecuteSync(c.Request.Context(), wName, payload)
				durationMs := float64(time.Since(startT).Microseconds()) / 1000.0

				if state != nil {
					c.Header("X-Job-ID", state.JobID)
					if !services.IsJobIDRefusal(state) {
						c.Header("X-Execution-Status", string(state.Status))
					}
					c.Header("X-Execution-Duration-Ms", fmt.Sprintf("%.2f", durationMs))
				}

				if err != nil || (state != nil && (state.Status == models.StatusFailed || state.Status == models.StatusRolledBack)) {
					fail(c, state, err)
					return
				}

				// A job waiting for a signal answers 202 (D24).
				if state.Status == models.StatusAwaitingSignal {
					var output map[string]interface{}
					if state.OutputData != nil {
						output = publicData(bpObj, state.OutputData)
					}
					writePaused(c, &bpObj, state, output)
					return
				}

				if c.Query("raw") == "true" || c.Query("raw") == "1" {
					c.JSON(http.StatusOK, gin.H{
						"job_id":        state.JobID,
						"workflow_name": state.WorkflowName,
						"status":        state.Status,
						"data":          publicData(bpObj, state.Data),
						"traces":        publicTraces(bpObj, state.Traces),
					})
					return
				}

				c.JSON(http.StatusOK, publicData(bpObj, state.Data))
			}
		}(wfName, blueprintObj))

		// D24: a person's signal. The job resumes inside the request, which
		// answers 200 with {job_id, status, output}. A wait with roles takes
		// the signal only from a caller holding one of them; otherwise the
		// engine API key is needed. Whoever started the job can't send it
		// (403) unless the wait has allow_self. 409 for a wrong name, 404
		// when no wait is open. Body = signal data (untrusted, under
		// signal.data); signal.by is the caller's verified claims.
		router.POST(fmt.Sprintf("%s/signal/:job_id", prefix), func(c *gin.Context) {
			signaller, ok := workflowUseCase.(ports.ISignalUseCase)
			if !ok {
				c.JSON(http.StatusNotImplemented, gin.H{"error": "SignalsNotSupported"})
				return
			}
			var body map[string]interface{}
			if !bindJSON(c, &body) {
				return
			}
			name := c.Query("signal")
			if n, ok := body["signal"].(string); ok && name == "" {
				name = n
			}
			who := callerOf(c)
			if c.IsAborted() {
				return
			}
			jobID := c.Param("job_id")
			var wait *models.SignalWait
			state, err := workflowUseCase.GetExecutionState(c.Request.Context(), jobID)
			if err != nil || state == nil || state.WorkflowName != blueprintObj.WorkflowName {
				state = nil
			} else {
				wait = currentWait(&blueprintObj, state)
			}
			if wait != nil && len(wait.Roles) > 0 {
				if !who.holdsAny(wait.Roles) {
					errorAnswer(c, http.StatusForbidden, "Forbidden", fmt.Sprintf("The signal %q needs one of the roles %s.", wait.Name, strings.Join(wait.Roles, ", ")))
					return
				}
			} else if !who.apiKeyOK {
				unauthorized(c)
				return
			}
			if wait != nil && !wait.AllowSelf && who.sub() != "" && who.sub() == startedBy(state) {
				errorAnswer(c, http.StatusForbidden, "Forbidden", "Whoever started the job can't send its signal (allow_self: true allows it).")
				return
			}
			by := who.claims
			if by == nil {
				by = map[string]interface{}{}
			}
			resumed, err := signaller.Signal(c.Request.Context(), jobID, name, body, by)
			switch {
			case errors.Is(err, services.ErrNoSuspension):
				errorAnswer(c, http.StatusNotFound, "NoSuspension", err.Error())
				return
			case errors.Is(err, services.ErrSignalMismatch):
				errorAnswer(c, http.StatusConflict, "SignalMismatch", err.Error())
				return
			case errors.Is(err, services.ErrSignalData):
				// The job still waits (D37): the answer says so, with its ID.
				detail := strings.TrimSpace(strings.TrimPrefix(strings.TrimPrefix(err.Error(), services.ErrSignalData.Error()), ":"))
				c.Header("X-Job-ID", jobID)
				c.JSON(http.StatusUnprocessableEntity, gin.H{
					"error":       services.ErrSignalData.Error(),
					"detail":      "The signal's data doesn't fit the wait: " + detail + ".",
					"status_code": http.StatusUnprocessableEntity,
					"job_id":      jobID,
					"status":      string(models.StatusAwaitingSignal),
				})
				return
			case err != nil || (resumed != nil && (resumed.Status == models.StatusFailed || resumed.Status == models.StatusRolledBack)):
				fail(c, resumed, err)
				return
			}
			c.Header("X-Job-ID", resumed.JobID)
			c.Header("X-Execution-Status", string(resumed.Status))
			output := map[string]interface{}{}
			if resumed.OutputData != nil {
				output = publicData(blueprintObj, resumed.OutputData)
			}
			c.JSON(http.StatusOK, gin.H{"job_id": resumed.JobID, "status": resumed.Status, "output": output})
		})

		// D24: where a job is looked up. 202 with the paused body while the
		// job waits (or runs), 200 with what the request that started it
		// would have answered once it completed, the failure once it failed,
		// and 404 for a job this workflow doesn't have. Masked fields stay
		// masked. Who may look: whoever started the job (by its verified
		// sub), a caller with the wait's roles, or the engine API key.
		router.GET(fmt.Sprintf("%s/result/:job_id", prefix), func(c *gin.Context) {
			who := callerOf(c)
			if c.IsAborted() {
				return
			}
			if !who.apiKeyOK && who.claims == nil {
				unauthorized(c)
				return
			}
			jobID := c.Param("job_id")
			state, err := workflowUseCase.GetExecutionState(c.Request.Context(), jobID)
			if err != nil || state == nil || state.WorkflowName != blueprintObj.WorkflowName {
				errorAnswer(c, http.StatusNotFound, "NotFound", fmt.Sprintf("Job '%s' not found", jobID))
				return
			}
			wait := currentWait(&blueprintObj, state)
			allowed := who.apiKeyOK || (who.sub() != "" && who.sub() == startedBy(state)) ||
				(wait != nil && len(wait.Roles) > 0 && who.holdsAny(wait.Roles))
			if !allowed {
				errorAnswer(c, http.StatusForbidden, "Forbidden", "Only whoever started the job, a caller with the wait's roles, or the engine API key can look it up.")
				return
			}
			c.Header("X-Job-ID", state.JobID)
			c.Header("X-Execution-Status", string(state.Status))
			switch state.Status {
			case models.StatusAwaitingSignal:
				var output map[string]interface{}
				if state.OutputData != nil {
					output = publicData(blueprintObj, state.OutputData)
				}
				writePaused(c, &blueprintObj, state, output)
			case models.StatusFailed, models.StatusRolledBack:
				fail(c, state, nil)
			case models.StatusCompleted, models.StatusCancelled:
				// /execute answers with the data; a declared route (or
				// /initiate's job) with its output when it has one.
				out := publicData(blueprintObj, state.Data)
				if state.Route != "" && len(state.OutputData) > 0 {
					out = publicData(blueprintObj, state.OutputData)
				}
				c.JSON(http.StatusOK, out)
			default:
				url := statusURL(&blueprintObj, state.JobID)
				c.Header("Location", url)
				c.JSON(http.StatusAccepted, gin.H{
					"job_id": state.JobID, "status": state.Status,
					"waiting_for": nil, "expires_at": nil, "status_url": url,
				})
			}
		})

		// D24: a webhook's signal, on the shared URL (which finds the job by
		// correlate) or the job's own. No API key: the wait's verify checks
		// the raw body. In order: the body is verified (401, nothing kept);
		// an event not in events answers 200 {"ignored": true}; the job's
		// wait is taken and the job resumes in the background (202
		// {"job_id", "status": "accepted"}); a second delivery answers 200
		// {"status": "already_received"}; a signal for a wait not reached yet
		// is kept (202).
		webhook := func(c *gin.Context) {
			name, jobID := c.Param("name"), c.Param("job_id")
			step := blueprintObj.WebhookStep(name)
			if step == nil {
				errorAnswer(c, http.StatusNotFound, "NotFound", fmt.Sprintf("No webhook wait is named %q.", name))
				return
			}
			wait := step.Wait()
			if wait.Verify == nil {
				errorAnswer(c, http.StatusNotFound, "NotFound", "The wait has no verify.")
				return
			}
			raw, err := io.ReadAll(c.Request.Body)
			if err != nil {
				errorAnswer(c, http.StatusBadRequest, "MalformedJsonException", "The webhook's body couldn't be read.")
				return
			}
			if !webhookVerified(wait.Verify, c, raw) {
				errorAnswer(c, http.StatusUnauthorized, "Unauthorized", "The webhook's signature or key is wrong.")
				return
			}
			body := map[string]interface{}{}
			if strings.TrimSpace(string(raw)) != "" {
				var parsed interface{}
				err := json.Unmarshal(raw, &parsed)
				m, ok := parsed.(map[string]interface{})
				if err != nil || !ok {
					errorAnswer(c, http.StatusBadRequest, "MalformedJsonException", "A webhook's body must be a JSON object.")
					return
				}
				body = m
			}
			event := wait.Name
			if wait.EventField != "" {
				v, _ := atPath(body, wait.EventField)
				event, _ = v.(string)
			}
			accepted := false
			for _, e := range wait.AcceptedEvents() {
				accepted = accepted || e == event
			}
			if !accepted {
				c.JSON(http.StatusOK, gin.H{"ignored": true})
				return
			}
			correlation := ""
			if jobID == "" {
				if wait.Correlate == nil {
					errorAnswer(c, http.StatusNotFound, "NotFound", fmt.Sprintf("The wait %q has no correlate, so only each job's own URL (%s/webhook/%s/<job_id>) works.", name, blueprintObj.APIPrefix(), name))
					return
				}
				v, _ := atPath(body, wait.Correlate.Body)
				if correlation = services.CorrelationText(v); correlation == "" {
					errorAnswer(c, http.StatusBadRequest, "CorrelationMissing", fmt.Sprintf("The body has no value at %q to find the job by.", wait.Correlate.Body))
					return
				}
			}
			deliverer, ok := workflowUseCase.(ports.IWebhookUseCase)
			if !ok {
				c.JSON(http.StatusNotImplemented, gin.H{"error": "SignalsNotSupported"})
				return
			}
			outcome, acceptedID, err := deliverer.DeliverWebhook(c.Request.Context(), models.WebhookDelivery{
				WorkflowName: blueprintObj.WorkflowName, StepID: step.ID, Wait: *wait,
				TimeoutSeconds: step.TimeoutSeconds, JobID: jobID, Correlation: correlation,
				Event: event, Data: body,
			})
			switch {
			case err != nil:
				errorAnswer(c, http.StatusNotFound, "NotFound", err.Error())
			case outcome == models.WebhookAlreadyReceived:
				c.JSON(http.StatusOK, gin.H{"status": "already_received"})
			case outcome == models.WebhookKept && jobID == "":
				c.JSON(http.StatusAccepted, gin.H{"status": "accepted"})
			case outcome == models.WebhookAccepted:
				c.JSON(http.StatusAccepted, gin.H{"job_id": acceptedID, "status": "accepted"})
			default: // kept for the job its own URL names
				c.JSON(http.StatusAccepted, gin.H{"job_id": jobID, "status": "accepted"})
			}
		}
		router.POST(fmt.Sprintf("%s/webhook/:name", prefix), webhook)
		router.POST(fmt.Sprintf("%s/webhook/:name/:job_id", prefix), webhook)

		// Initiate Async (Standard RPC)
		router.POST(fmt.Sprintf("%s/initiate", prefix), func(wName string) gin.HandlerFunc {
			return func(c *gin.Context) {
				if !checkAuth(c) {
					return
				}
				var payload map[string]interface{}
				if !bindJSON(c, &payload) {
					return
				}
				jobID := extractOrCreateJobID(c, payload)
				payload["job_id"] = jobID
				clientIP := c.ClientIP()
				if clientIP == "" {
					clientIP = "127.0.0.1"
				}
				payload["client_host"] = clientIP
				payload["client_ip"] = clientIP
				// Middleware values win over the body, as on /execute.
				extractInjections(c, payload)

				// The job records where it came from, as a declared route's does.
				var state *models.ExecutionState
				var err error
				if from, ok := workflowUseCase.(ports.IInitiateFromUseCase); ok {
					state, err = from.InitiateAsyncFrom(c.Request.Context(), wName, c.Request.URL.Path, c.Request.Method, payload)
				} else {
					state, err = workflowUseCase.InitiateAsync(c.Request.Context(), wName, payload)
				}
				if refusal := services.AsJobIDRefusal(err); refusal != nil {
					// A repeated job ID refused (D32): nothing of the job.
					c.Header("X-Job-ID", jobID)
					c.JSON(refusal.Code, gin.H{"error": refusal.Type, "detail": refusal.Detail(),
						"status_code": refusal.Code, "job_id": jobID, "status": nil})
					return
				}
				if err != nil {
					c.JSON(http.StatusInternalServerError, gin.H{"error": err.Error()})
					return
				}
				c.Header("X-Job-ID", state.JobID)
				// Accepted: the job runs on after the answer (decision D29).
				c.JSON(http.StatusAccepted, gin.H{
					"status":        "INITIATED",
					"job_id":        state.JobID,
					"workflow_name": state.WorkflowName,
				})
			}
		}(wfName))

		// Status
		router.GET(fmt.Sprintf("%s/status/:job_id", prefix), tooling, func(c *gin.Context) {
			jobID := c.Param("job_id")
			state, err := workflowUseCase.GetExecutionState(c.Request.Context(), jobID)
			if err != nil {
				c.JSON(http.StatusNotFound, gin.H{"error": fmt.Sprintf("Job '%s' not found", jobID)})
				return
			}
			c.JSON(http.StatusOK, gin.H{
				"job_id":          state.JobID,
				"workflow_name":   state.WorkflowName,
				"lifecycle_state": state.Status,
				"status":          state.Status,
				"route":           state.Route,
				"method":          state.Method,
				"current_step_id": state.CurrentStepID,
				"current_index":   state.CurrentIndex,
				"total_steps":     state.TotalSteps,
				"started_at":      state.StartedAt,
				"finished_at":     state.FinishedAt,
			})
		})

		// Timeline
		router.GET(fmt.Sprintf("%s/timeline/:job_id", prefix), tooling, func(c *gin.Context) {
			jobID := c.Param("job_id")
			state, err := workflowUseCase.GetExecutionState(c.Request.Context(), jobID)
			if err != nil {
				c.JSON(http.StatusNotFound, gin.H{"error": fmt.Sprintf("Job '%s' not found", jobID)})
				return
			}
			c.JSON(http.StatusOK, gin.H{
				"job_id":        state.JobID,
				"workflow_name": state.WorkflowName,
				"status":        state.Status,
				"route":         state.Route,
				"method":        state.Method,
				"data":          state.Data,
				"steps":         state.Traces,
			})
		})

		// SSE Stream
		router.GET(fmt.Sprintf("%s/stream/:job_id", prefix), tooling, func(c *gin.Context) {
			jobID := c.Param("job_id")
			ch, err := workflowUseCase.StreamEvents(c.Request.Context(), jobID)
			if err != nil {
				c.JSON(http.StatusInternalServerError, gin.H{"error": err.Error()})
				return
			}

			c.Stream(func(w io.Writer) bool {
				event, ok := <-ch
				if !ok {
					return false
				}
				dataBytes, _ := json.Marshal(event.Data)
				c.SSEvent(event.Event, string(dataBytes))
				return true
			})
		})

		// Diagram X6
		router.GET(fmt.Sprintf("%s/diagram/x6", prefix), tooling, func(wName string) gin.HandlerFunc {
			return func(c *gin.Context) {
				jobID := c.Query("job_id")
				var jobIDPtr *string
				if jobID != "" {
					jobIDPtr = &jobID
				}
				route := c.Query("route")
				var routePtr *string
				if route != "" {
					routePtr = &route
				}
				method := c.Query("method")
				var methodPtr *string
				if method != "" {
					methodPtr = &method
				}
				diagram, err := visualizerUseCase.CompileX6Diagram(c.Request.Context(), wName, jobIDPtr, routePtr, methodPtr)
				if err != nil {
					c.JSON(http.StatusInternalServerError, gin.H{"error": err.Error()})
					return
				}
				c.JSON(http.StatusOK, diagram)
			}
		}(wfName))

		// Jobs endpoint per workflow
		router.GET(fmt.Sprintf("%s/jobs", prefix), tooling, func(wName string) gin.HandlerFunc {
			return func(c *gin.Context) {
				limit := 100
				if lStr := c.Query("limit"); lStr != "" {
					if parsed, err := strconv.Atoi(lStr); err == nil && parsed > 0 {
						limit = parsed
					}
				}
				states, err := workflowUseCase.ListExecutionStates(c.Request.Context(), wName, limit)
				if err != nil {
					c.JSON(http.StatusInternalServerError, gin.H{"error": err.Error()})
					return
				}
				res := make([]gin.H, 0, len(states))
				for _, s := range states {
					res = append(res, formatJobItem(s))
				}
				c.JSON(http.StatusOK, res)
			}
		}(wfName))

		// 4B. Mount Custom Declared API Endpoints
		for _, ep := range bp.API {
			epCopy := ep
			epMethod := strings.ToUpper(epCopy.Method)
			if epMethod == "" {
				epMethod = "POST"
			}
			epRoute := epCopy.Route
			if !strings.HasPrefix(epRoute, "/") {
				epRoute = "/" + epRoute
			}
			ginRoute := convertOpenApiRouteToGin(epRoute)
			statusCode := epCopy.StatusCode
			if statusCode == 0 {
				statusCode = 200
			}

			router.Handle(epMethod, ginRoute, func(wName string, endpoint models.APIEndpointConfig, sc int, methodStr string, routeStr string) gin.HandlerFunc {
				return func(c *gin.Context) {
					if !checkAuth(c) {
						return
					}

					payload := make(map[string]interface{})
					// A route with files takes multipart/form-data (D43, D45):
					// what it can't take is answered before a job starts.
					var upload *services.Upload
					if len(endpoint.Files) > 0 {
						up, refusal := takeUpload(c, endpoint.Files)
						if refusal != nil {
							c.AbortWithStatusJSON(refusal.Status, gin.H{
								"error": refusal.Error, "detail": refusal.Detail, "status_code": refusal.Status,
							})
							return
						}
						upload = up
						for k, v := range up.Fields {
							payload[k] = v
						}
					} else if methodStr == "POST" || methodStr == "PUT" || methodStr == "PATCH" {
						if !bindJSON(c, &payload) {
							return
						}
					}
					// The body's own job_id, before the query can set one (D32):
					// for a route with files, the form's.
					jobID := extractOrCreateJobID(c, payload)

					// Ingest query params
					for k, v := range c.Request.URL.Query() {
						if len(v) > 0 {
							payload[k] = v[0]
						}
					}
					// Ingest path params
					for _, p := range c.Params {
						payload[p.Key] = p.Value
					}
					// The files' descriptors, over any field, query or path
					// value of the same name.
					if upload != nil {
						for k, v := range upload.Files {
							payload[k] = v
						}
					}

					payload["job_id"] = jobID
					clientIP := c.ClientIP()
					if clientIP == "" {
						clientIP = "127.0.0.1"
					}
					payload["client_host"] = clientIP
					payload["client_ip"] = clientIP
					extractInjections(c, payload)
					if upload != nil {
						payload[services.Uploads] = services.UploadIDs(upload.Descriptors)
					}

					startT := time.Now()
					var state *models.ExecutionState
					var err error

					if epExec, ok := workflowUseCase.(EndpointExecutor); ok {
						state, err = epExec.ExecuteEndpointSync(c.Request.Context(), wName, &endpoint, routeStr, methodStr, payload)
					} else {
						state, err = workflowUseCase.ExecuteSync(c.Request.Context(), wName, payload)
					}
					// The files stay only when this request's job lists them
					// (D44): a repeat or a refusal lets go of them now.
					if upload != nil {
						services.DiscardUnkept(state, upload.Descriptors)
					}

					durationMs := float64(time.Since(startT).Microseconds()) / 1000.0

					if state != nil {
						c.Header("X-Job-ID", state.JobID)
						if !services.IsJobIDRefusal(state) {
							c.Header("X-Execution-Status", string(state.Status))
						}
						c.Header("X-Execution-Duration-Ms", fmt.Sprintf("%.2f", durationMs))
					}

					if err != nil || (state != nil && (state.Status == models.StatusFailed || state.Status == models.StatusRolledBack)) {
						fail(c, state, err)
						return
					}

					// A job waiting for a signal answers 202, with the real
					// output so far (D24, D5).
					if state.Status == models.StatusAwaitingSignal {
						writePaused(c, &blueprintObj, state, state.RouteOutput)
						return
					}

					// The job's code: a settle step's own (decision D29), else
					// the route's; a repeated job id answers as the first did.
					code := state.AnswerCode(sc)
					if code == http.StatusNoContent {
						c.Status(code) // no body, raw or not
						return
					}

					// ?raw=1 only for a caller the tooling rule lets in (D47);
					// anyone else gets the normal answer.
					if (c.Query("raw") == "true" || c.Query("raw") == "1") && letsInTooling(c) {
						c.JSON(code, gin.H{
							"job_id":        state.JobID,
							"workflow_name": state.WorkflowName,
							"route":         routeStr,
							"method":        methodStr,
							"status":        state.Status,
							"data":          publicData(blueprintObj, state.Data),
							"traces":        publicTraces(blueprintObj, state.Traces),
						})
						return
					}

					// A declared route responds with the real output; the
					// state itself is masked (decision D5).
					outPayload := state.RouteOutput
					if outPayload == nil {
						outPayload = publicData(blueprintObj, state.Data)
					}
					c.JSON(code, outPayload)
				}
			}(wfName, epCopy, statusCode, epMethod, epRoute))
		}
	}
}

// takeUpload reads a route's multipart body, up to what its files allow,
// and takes its files. A body that says in Content-Length it's too large
// isn't read.
func takeUpload(c *gin.Context, files []models.FileSpec) (*services.Upload, *services.UploadRefusal) {
	limit := models.BodyCap(files)
	if c.Request.ContentLength > limit {
		return nil, services.TooLargeBody(limit)
	}
	body, err := io.ReadAll(io.LimitReader(c.Request.Body, limit+1))
	if err != nil {
		return nil, &services.UploadRefusal{Status: http.StatusBadRequest, Error: "BadRequestException", Detail: "Malformed multipart/form-data body."}
	}
	if int64(len(body)) > limit {
		return nil, services.TooLargeBody(limit)
	}
	return services.TakeUpload(files, c.GetHeader("Content-Type"), body)
}

func convertOpenApiRouteToGin(route string) string {
	var b strings.Builder
	inParam := false
	for i := 0; i < len(route); i++ {
		if route[i] == '{' {
			b.WriteByte(':')
			inParam = true
		} else if route[i] == '}' {
			inParam = false
		} else {
			b.WriteByte(route[i])
		}
	}
	_ = inParam
	return b.String()
}

func extractOpenAPIPathParams(route string) []gin.H {
	params := make([]gin.H, 0)
	parts := strings.Split(route, "/")
	for _, p := range parts {
		if strings.HasPrefix(p, "{") && strings.HasSuffix(p, "}") {
			name := strings.Trim(p, "{}")
			params = append(params, gin.H{
				"name":        name,
				"in":          "path",
				"required":    true,
				"description": fmt.Sprintf("Path parameter: %s", name),
				"schema":      gin.H{"type": "string"},
			})
		} else if strings.HasPrefix(p, ":") {
			name := strings.TrimPrefix(p, ":")
			params = append(params, gin.H{
				"name":        name,
				"in":          "path",
				"required":    true,
				"description": fmt.Sprintf("Path parameter: %s", name),
				"schema":      gin.H{"type": "string"},
			})
		}
	}
	return params
}

func generateOpenAPISchemaFromGoType(t reflect.Type, registeredSchemas map[string]interface{}) map[string]interface{} {
	if t == nil {
		return map[string]interface{}{"type": "object"}
	}
	for t.Kind() == reflect.Ptr {
		t = t.Elem()
	}

	switch t.Kind() {
	case reflect.Struct:
		props := make(map[string]interface{})
		required := make([]string, 0)

		for i := 0; i < t.NumField(); i++ {
			field := t.Field(i)
			if field.PkgPath != "" { // unexported
				continue
			}
			jsonTag := field.Tag.Get("json")
			if jsonTag == "-" {
				continue
			}
			fieldName := field.Name
			omitempty := false
			if jsonTag != "" {
				parts := strings.Split(jsonTag, ",")
				if parts[0] != "" {
					fieldName = parts[0]
				}
				for _, p := range parts[1:] {
					if p == "omitempty" {
						omitempty = true
					}
				}
			}

			fieldType := field.Type
			for fieldType.Kind() == reflect.Ptr {
				fieldType = fieldType.Elem()
			}

			var fieldSchema map[string]interface{}
			if fieldType.Kind() == reflect.Struct && fieldType.Name() != "" && fieldType.Name() != "Time" {
				if _, exists := registeredSchemas[fieldType.Name()]; !exists {
					registeredSchemas[fieldType.Name()] = generateOpenAPISchemaFromGoType(fieldType, registeredSchemas)
				}
				fieldSchema = map[string]interface{}{
					"$ref": fmt.Sprintf("#/components/schemas/%s", fieldType.Name()),
				}
			} else if fieldType.Kind() == reflect.Slice && fieldType.Elem().Kind() == reflect.Struct && fieldType.Elem().Name() != "" {
				elemType := fieldType.Elem()
				if _, exists := registeredSchemas[elemType.Name()]; !exists {
					registeredSchemas[elemType.Name()] = generateOpenAPISchemaFromGoType(elemType, registeredSchemas)
				}
				fieldSchema = map[string]interface{}{
					"type": "array",
					"items": map[string]interface{}{
						"$ref": fmt.Sprintf("#/components/schemas/%s", elemType.Name()),
					},
				}
			} else {
				fieldSchema = generateOpenAPISchemaFromGoType(fieldType, registeredSchemas)
			}

			if desc := field.Tag.Get("description"); desc != "" {
				fieldSchema["description"] = desc
			}
			if doc := field.Tag.Get("doc"); doc != "" {
				fieldSchema["description"] = doc
			}

			props[fieldName] = fieldSchema
			if !omitempty && field.Type.Kind() != reflect.Ptr && field.Type.Kind() != reflect.Slice && field.Type.Kind() != reflect.Map {
				required = append(required, fieldName)
			}
		}

		schema := map[string]interface{}{
			"type":       "object",
			"properties": props,
		}
		if len(required) > 0 {
			schema["required"] = required
		}
		return schema

	case reflect.Slice, reflect.Array:
		return map[string]interface{}{
			"type":  "array",
			"items": generateOpenAPISchemaFromGoType(t.Elem(), registeredSchemas),
		}

	case reflect.String:
		return map[string]interface{}{"type": "string"}

	case reflect.Int, reflect.Int8, reflect.Int16, reflect.Int32, reflect.Int64,
		reflect.Uint, reflect.Uint8, reflect.Uint16, reflect.Uint32, reflect.Uint64:
		return map[string]interface{}{"type": "integer"}

	case reflect.Float32, reflect.Float64:
		return map[string]interface{}{"type": "number"}

	case reflect.Bool:
		return map[string]interface{}{"type": "boolean"}

	case reflect.Map:
		return map[string]interface{}{"type": "object"}

	default:
		return map[string]interface{}{"type": "string"}
	}
}
