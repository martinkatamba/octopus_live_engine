using System.Diagnostics;
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.AspNetCore.Http.Features;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Routing;
using Microsoft.Extensions.DependencyInjection;
using Octopus.LiveEngine.Core;
using Octopus.LiveEngine.Domain.Models;
using Octopus.LiveEngine.Domain.Ports;
using Octopus.LiveEngine.Domain.Services;

namespace Octopus.LiveEngine.Adapters.Inbound;

public static class LiveEndpointRouteExtensions
{
    // The engine-owned list of a request's uploaded files (D44), and where a request
    // keeps what it took (D45).
    private const string UploadsKey = "_uploads";
    private const string UploadsItem = "octopus_uploads";

    /// <summary>D8: an <c>exceptions</c> entry matches an error by its type name, or by a
    /// case-insensitive substring of its message.</summary>
    internal static bool MatchesError(MiddlewareExceptionConfig entry, string errorName, string? message) =>
        !string.IsNullOrEmpty(entry.Exception)
        && (string.Equals(entry.Exception, errorName, StringComparison.OrdinalIgnoreCase)
            || (message?.Contains(entry.Exception, StringComparison.OrdinalIgnoreCase) ?? false));

    private static IEndpointRouteBuilder MapOctopusLiveEndpoints(
        IEndpointRouteBuilder endpoints,
        OctopusLiveEngine engine
    )
    {
        var workflowUseCase = engine.Workflows;
        var options = engine.Options;
        // The core decides access and derives the client IP (D11, D12).
        var corePipeline = engine.Core;

        // With an engine API key set, a request must carry exactly that key in X-API-Key
        // (or ?api_key=, with EngineOptions.AllowApiKeyInQuery; the core decides). There
        // are no built-in keys, and a request with no key is refused.
        // The visualizer page sends its key in the header.
        bool CheckAuth(HttpContext context) =>
            corePipeline.Core.ApiKeyAllows(
                context.Request.Headers["X-API-Key"].FirstOrDefault(),
                context.Request.Query["api_key"].FirstOrDefault());

        // The job ID a client sent (D32): X-Job-ID, then the body's job_id; null for none.
        // Never a tracing header (X-Request-ID, X-Correlation-ID) or ?job_id=, so `body` is
        // the JSON body alone, before query or route values are merged in.
        static string? ClientJobId(HttpContext context, Dictionary<string, object>? body)
        {
            var jobId = context.Request.Headers["X-Job-ID"].FirstOrDefault();
            if (string.IsNullOrEmpty(jobId) && body != null && body.TryGetValue("job_id", out var jVal) && jVal != null)
            {
                jobId = jVal.ToString();
            }
            return string.IsNullOrEmpty(jobId) ? null : jobId;
        }

        // A repeat of a stored job (D32): the core replays it or refuses the request, and
        // the route must not save over it. Only a client's own job ID can repeat one.
        async Task<bool> IsRepeat(string? clientJobId) =>
            clientJobId != null && await workflowUseCase.GetExecutionStateAsync(clientJobId) != null;

        // A request's files stay only when its job lists them (D44, D45): a repeat replays
        // the first job, and a refused or unsaved one keeps nothing, so their files go now.
        async Task DiscardUnkept(HttpContext ctx)
        {
            if (!ctx.Items.TryGetValue(UploadsItem, out var item) || item is not ValueTuple<string, List<JsonNode?>, List<object>> taken) return;
            var (jobId, descriptors, ids) = taken;
            ExecutionState? stored = null;
            try
            {
                stored = await workflowUseCase.GetExecutionStateAsync(jobId);
            }
            catch (Exception)
            {
                // No job to check: the files go.
            }
            if (stored?.Data is { } data && data.TryGetValue(UploadsKey, out var listed) && SameIds(listed, ids)) return;
            foreach (var d in descriptors)
            {
                if (d != null) UploadedFiles.Discard(d);
            }
        }

        // The core's answer for a route with files: the form, or the refusal to send. A body
        // over the route's cap is refused unread.
        async Task<(JsonNode? Form, IResult? Refused)> TakeUpload(HttpContext ctx, string workflow, string method, string route, long cap)
        {
            if (ctx.Request.ContentLength is long declared && declared > cap)
            {
                return (null, CoreResult(ctx, CoreEngine.UploadTooLarge(cap)));
            }
            if (ctx.Features.Get<IHttpMaxRequestBodySizeFeature>() is { IsReadOnly: false } limit)
            {
                limit.MaxRequestBodySize = cap + 1;
            }
            byte[] body;
            try
            {
                using var buffer = new MemoryStream();
                var chunk = new byte[81920];
                int read;
                while ((read = await ctx.Request.Body.ReadAsync(chunk, ctx.RequestAborted)) > 0)
                {
                    buffer.Write(chunk, 0, read);
                    if (buffer.Length > cap) return (null, CoreResult(ctx, CoreEngine.UploadTooLarge(cap)));
                }
                body = buffer.ToArray();
            }
            catch (BadHttpRequestException)
            {
                // Kestrel's own limit: the body was over the cap.
                return (null, CoreResult(ctx, CoreEngine.UploadTooLarge(cap)));
            }
            var taken = corePipeline.Core.UploadTake(workflow, method, route, ctx.Request.ContentType, body);
            if (taken["refused"] is { } refused)
            {
                return (null, CoreResult(ctx, CoreAnswer.Parse(refused.ToJsonString())));
            }
            return (taken["form"], null);
        }

        // A repeated job ID the core refused (D32): 409 or 422, nothing of the job and no
        // execution status. Nothing is saved. A run's refusal comes with its unsaved
        // state; /initiate's is an error whose message starts "<type>: ".
        static IResult? JobIdRefusal(HttpContext context, Exception ex, string jobId)
        {
            if (ex is not OctopusCoreException core) return null;
            static int RefusalCode(string? kind) => kind switch
            {
                "JobIdInUse" or "JobInProgress" => StatusCodes.Status409Conflict,
                "JobIdReused" => StatusCodes.Status422UnprocessableEntity,
                _ => 0,
            };
            string kind, detail;
            if (core.State != null)
            {
                if (RefusalCode(core.Kind) == 0 || core.State.ErrorCode != RefusalCode(core.Kind)) return null;
                (kind, detail) = (core.Kind, core.Message);
            }
            else
            {
                var sep = core.Message.IndexOf(": ", StringComparison.Ordinal);
                if (sep <= 0 || RefusalCode(core.Message[..sep]) == 0) return null;
                (kind, detail) = (core.Message[..sep], core.Message[(sep + 2)..]);
            }
            var code = RefusalCode(kind);
            context.Response.Headers["X-Job-ID"] = jobId;
            return Results.Json(new
            {
                error = kind,
                detail,
                status_code = code,
                job_id = jobId,
                status = (string?)null
            }, statusCode: code);
        }

        // Who may use the tooling routes (the visualizer, history, streams, diagrams and
        // docs): null to serve the request, else the answer that refuses it.
        IResult? ToolingDenied(HttpContext context)
        {
            var hasAuthorizer = options.ToolingAuthorizer != null;
            var (decision, detail) = corePipeline.Core.ToolingDecision(hasAuthorizer, AccessRules.IsLoopback(corePipeline.ClientIp(context)));
            switch (decision)
            {
                case "allow":
                    return null;
                case "not_found":
                    return Results.NotFound();
                case "ask_authorizer":
                    return options.ToolingAuthorizer!(context)
                        ? null
                        : Results.Json(new { error = "ToolingAccessDenied", detail = "Not allowed to use the engine tooling." }, statusCode: 403);
                case "require_api_key":
                    return CheckAuth(context) ? null : Results.Json(new { error = "Unauthorized API Key" }, statusCode: 401);
                default:
                    return Results.Json(new { error = "ToolingAccessDenied", detail }, statusCode: 403);
            }
        }

        string ExtractClientIp(HttpContext context) => corePipeline.ClientIp(context);

        // Keys only trusted middleware sets; a client can't send them.
        static bool SameIds(object? listed, List<object> ids)
        {
            var seen = listed switch
            {
                IEnumerable<object> items => items.Select(i => i?.ToString() ?? "").ToList(),
                JsonElement { ValueKind: JsonValueKind.Array } e => e.EnumerateArray().Select(i => i.ToString()).ToList(),
                _ => null,
            };
            return seen != null && seen.SequenceEqual(ids.Select(i => i.ToString() ?? ""));
        }
        static bool IsInjectedKey(string k) => k.StartsWith("_injected_", StringComparison.Ordinal) || k == "_auth_claims";

        // Job data as clients may see it: without what middleware injected, or a job's
        // webhook URLs (D24), as the core's public_data.
        static Dictionary<string, object> PublicData(Dictionary<string, object> data) =>
            data.Where(kv => !IsInjectedKey(kv.Key) && kv.Key != "_signal_paths").ToDictionary(kv => kv.Key, kv => kv.Value);

        // Who calls a lookup or signal route (D24), for the core: whether the request is
        // let in on the engine's key (it carries the key; or the engine has none and the
        // tooling rule lets the caller in), and what auth middleware recorded.
        string CallerJson(HttpContext ctx)
        {
            bool trusted;
            if (!corePipeline.Core.ApiKeyAllows(null, null))
            {
                trusted = CheckAuth(ctx);
            }
            else
            {
                var hasAuthorizer = options.ToolingAuthorizer != null;
                var (decision, _) = corePipeline.Core.ToolingDecision(hasAuthorizer, AccessRules.IsLoopback(corePipeline.ClientIp(ctx)));
                trusted = decision == "allow" || (decision == "ask_authorizer" && options.ToolingAuthorizer!(ctx));
            }
            var caller = new Dictionary<string, object> { ["api_key_ok"] = trusted };
            if (ctx.Items.TryGetValue("auth_claims", out var claims) && claims != null) caller["auth_claims"] = claims;
            if (ctx.Items.TryGetValue("roles", out var roles) && roles != null) caller["roles"] = roles;
            return CoreJson.Write(caller);
        }

        // An answer the core built: its headers, status and body (none for a 204).
        static IResult CoreResult(HttpContext ctx, CoreAnswer answer)
        {
            foreach (var (k, v) in answer.Headers) ctx.Response.Headers[k] = v;
            return answer.Status == StatusCodes.Status204NoContent || answer.BodyJson == null
                ? Results.StatusCode(answer.Status)
                : Results.Content(answer.BodyJson, "application/json", statusCode: answer.Status);
        }

        // A request's JSON object body as text ("{}" when empty), or the 400 that refuses it.
        static async Task<(string? Json, IResult? Refused)> ReadObjectBody(HttpContext ctx)
        {
            using var reader = new StreamReader(ctx.Request.Body);
            var text = await reader.ReadToEndAsync();
            if (string.IsNullOrWhiteSpace(text)) return ("{}", null);
            try
            {
                using var doc = JsonDocument.Parse(text);
                if (doc.RootElement.ValueKind == JsonValueKind.Object) return (text, null);
                if (doc.RootElement.ValueKind == JsonValueKind.Null) return ("{}", null);
            }
            catch (JsonException)
            {
            }
            return (null, Results.Json(new
            {
                error = "MalformedJsonException",
                detail = "Malformed JSON syntax in request body.",
                status_code = 400,
            }, statusCode: StatusCodes.Status400BadRequest));
        }

        // The API docs' `info` (the tutorial's D19), from EngineOptions.ApiDocs.
        static Dictionary<string, object> DocsInfo(ApiDocsInfo docs)
        {
            var info = new Dictionary<string, object>
            {
                ["title"] = docs.Title,
                ["version"] = docs.Version,
            };
            if (!string.IsNullOrEmpty(docs.Description)) info["description"] = docs.Description;
            var contact = new Dictionary<string, object>();
            if (!string.IsNullOrEmpty(docs.ContactName)) contact["name"] = docs.ContactName;
            if (!string.IsNullOrEmpty(docs.ContactEmail)) contact["email"] = docs.ContactEmail;
            if (!string.IsNullOrEmpty(docs.ContactUrl)) contact["url"] = docs.ContactUrl;
            if (contact.Count > 0) info["contact"] = contact;
            return info;
        }

        // The job routes of a workflow whose routes can wait (the tutorial's D20): its
        // result, its signal and its webhooks, under the workflow's prefix.
        static void AddJobRoutes(Dictionary<string, Dictionary<string, object>> paths, WorkflowBlueprint bp)
        {
            var prefix = $"/api/v{bp.Version}/{bp.WorkflowName}";
            var jobId = new Dictionary<string, object>
            {
                ["name"] = "job_id", ["in"] = "path", ["required"] = true,
                ["schema"] = new Dictionary<string, object> { ["type"] = "string" },
            };
            var waitName = new Dictionary<string, object>
            {
                ["name"] = "name", ["in"] = "path", ["required"] = true,
                ["description"] = "The wait's signal name",
                ["schema"] = new Dictionary<string, object> { ["type"] = "string" },
            };
            Dictionary<string, object> Op(string summary, string description, List<object> parameters, Dictionary<string, object> responses, bool body)
            {
                var op = new Dictionary<string, object>
                {
                    ["summary"] = summary,
                    ["description"] = description,
                    ["tags"] = new List<string> { bp.WorkflowName },
                    ["parameters"] = parameters,
                    ["responses"] = responses,
                };
                if (body)
                {
                    op["requestBody"] = new Dictionary<string, object>
                    {
                        ["required"] = false,
                        ["content"] = new Dictionary<string, object>
                        {
                            ["application/json"] = new Dictionary<string, object> { ["schema"] = new Dictionary<string, object> { ["type"] = "object" } }
                        }
                    };
                }
                return op;
            }
            Dictionary<string, object> Answer(string description) => new() { ["description"] = description };
            paths[$"{prefix}/result/{{job_id}}"] = new Dictionary<string, object>
            {
                ["get"] = Op("A job's result", "The route's answer once the job has finished; 202 with the paused body while it waits.",
                    new List<object> { jobId },
                    new Dictionary<string, object>
                    {
                        ["200"] = Answer("The job finished: the route's answer"),
                        ["202"] = new Dictionary<string, object>
                        {
                            ["description"] = "The job still waits",
                            ["content"] = new Dictionary<string, object>
                            {
                                ["application/json"] = new Dictionary<string, object> { ["schema"] = new Dictionary<string, object> { ["$ref"] = "#/components/schemas/PausedJob" } }
                            }
                        },
                        ["403"] = Answer("Only whoever started the job, a caller with the wait's roles, or the engine API key can look it up"),
                        ["404"] = Answer("No such job"),
                    }, false),
            };
            paths[$"{prefix}/signal/{{job_id}}"] = new Dictionary<string, object>
            {
                ["post"] = Op("Signal a waiting job", "Sends the job the signal it waits for (`?signal=` or the body's `signal`), with the body as its data, and resumes it.",
                    new List<object> { jobId },
                    new Dictionary<string, object>
                    {
                        ["200"] = Answer("The job resumed and finished: `{job_id, status, output}`"),
                        ["202"] = Answer("The job resumed and waits again, or runs on in the background"),
                        ["403"] = Answer("The caller may not send this signal"),
                        ["404"] = Answer("No such job, or it isn't waiting"),
                        ["409"] = Answer("The job waits for another signal"),
                        ["422"] = Answer("The signal's data doesn't fit the wait's `fields`"),
                    }, true),
            };
            var webhookResponses = new Dictionary<string, object>
            {
                ["200"] = Answer("Taken, or ignored as an event the wait doesn't accept"),
                ["202"] = Answer("Taken: the job resumes in the background"),
                ["400"] = Answer("The body isn't a JSON object, or has no value to find the job by"),
                ["401"] = Answer("The webhook's signature or key is wrong"),
                ["404"] = Answer("No wait by that name, or no job waiting for it"),
            };
            paths[$"{prefix}/webhook/{{name}}"] = new Dictionary<string, object>
            {
                ["post"] = Op("A webhook's signal", "Another system's signal; the wait's `correlate` finds the job, and its `verify` checks the body.",
                    new List<object> { waitName }, webhookResponses, true),
            };
            paths[$"{prefix}/webhook/{{name}}/{{job_id}}"] = new Dictionary<string, object>
            {
                ["post"] = Op("A webhook's signal for one job", "Another system's signal for this job; the wait's `verify` checks the body.",
                    new List<object> { waitName, jobId }, webhookResponses, true),
            };
        }

        // Whether a blueprint has a global exception handler, under either key.
        static bool HasGlobalHandler(WorkflowBlueprint bp) =>
            bp.GlobalExceptionHandler != null || bp.ErrorHandling?.GlobalHandler != null;

        // A declared route's body as fields: a JSON object, or none when the body is
        // empty, `null`, or of a content type that isn't JSON; anything else is the
        // 400 that refuses it.
        static async Task<(Dictionary<string, object>? Fields, IResult? Refused)> ReadRouteBody(HttpContext ctx)
        {
            using var reader = new StreamReader(ctx.Request.Body);
            var text = await reader.ReadToEndAsync();
            var fields = new Dictionary<string, object>();
            if (string.IsNullOrWhiteSpace(text)) return (fields, null);
            var contentType = ctx.Request.ContentType ?? "";
            try
            {
                using var doc = JsonDocument.Parse(text);
                if (doc.RootElement.ValueKind == JsonValueKind.Null) return (fields, null);
                if (doc.RootElement.ValueKind == JsonValueKind.Object)
                {
                    foreach (var p in doc.RootElement.EnumerateObject()) fields[p.Name] = p.Value.Clone();
                    return (fields, null);
                }
            }
            catch (JsonException)
            {
            }
            if (contentType.Length > 0 && !contentType.Contains("json", StringComparison.OrdinalIgnoreCase))
            {
                return (fields, null);
            }
            return (null, Results.Json(new
            {
                error = "MalformedJsonException",
                detail = "Malformed JSON syntax in request body.",
                status_code = 400,
            }, statusCode: StatusCodes.Status400BadRequest));
        }

        // The signal a request names: ?signal=, else the body's "signal".
        static string? SignalName(HttpContext ctx, string bodyJson)
        {
            var name = ctx.Request.Query["signal"].FirstOrDefault();
            if (!string.IsNullOrEmpty(name)) return name;
            using var doc = JsonDocument.Parse(bodyJson);
            return doc.RootElement.TryGetProperty("signal", out var s) && s.ValueKind == JsonValueKind.String
                ? s.GetString()
                : null;
        }

        // The steps' traces as clients may see them, for ?raw=1: each step's input and
        // output without what middleware injected. Copies: the job's own traces are kept.
        static List<StepExecutionTrace> PublicTraces(List<StepExecutionTrace>? traces) =>
            (traces ?? new()).Select(t => new StepExecutionTrace
            {
                StepId = t.StepId,
                ActivityName = t.ActivityName,
                Status = t.Status,
                IsAsync = t.IsAsync,
                Attempts = t.Attempts,
                InputPayload = PublicData(t.InputPayload ?? new()),
                OutputPayload = PublicData(t.OutputPayload ?? new()),
                ErrorMessage = t.ErrorMessage,
                StartedAt = t.StartedAt,
                FinishedAt = t.FinishedAt,
                DurationMs = t.DurationMs,
            }).ToList();

        // What trusted middleware set wins over the request, as in the core's apply_injections.
        void InjectAuthContext(HttpContext ctx, Dictionary<string, object> payload)
        {
            foreach (var k in payload.Keys.Where(IsInjectedKey).ToList())
            {
                payload.Remove(k);
            }
            // The files this request uploaded are the engine's to list (D44, D45).
            payload.Remove(UploadsKey);
            // As _injected_<key> only (D33): a name the body can send stays what the
            // client sent.
            if (ctx.Items.TryGetValue("workflow_injections", out var injObj) && injObj is Dictionary<string, object> injections)
            {
                foreach (var (k, v) in injections)
                {
                    payload["_injected_" + k] = v;
                }
            }
            if (ctx.Items.TryGetValue("auth_claims", out var rawClaims) && rawClaims is Dictionary<string, object> authClaims)
            {
                payload["_auth_claims"] = authClaims;
            }
            // The caller auth middleware recorded (D30, D33), and its roles (D31), as
            // _injected_* only: a client_id the request sends is left alone (the core's
            // apply_caller).
            if (ctx.Items.TryGetValue("auth", out var auth) && auth != null) payload["_injected_auth"] = auth;
            if (ctx.Items.TryGetValue("client_id", out var client) && client != null) payload["_injected_client_id"] = client;
            if (ctx.Items.TryGetValue("user_id", out var user) && user != null) payload["_injected_user_id"] = user;
            if (ctx.Items.TryGetValue("roles", out var callerRoles) && callerRoles != null) payload["_injected_roles"] = callerRoles;
        }

        // 1. Health
        var healthObj = new
        {
            status = "UP",
            engine = "OCTOPUS Live In-Memory Engine (.NET)",
            // The Rust engine core, as the Python SDK reports it.
            backend = "core",
            mode = "sync",
            version = "1.0.0"
        };
        endpoints.MapGet("/health", () => Results.Ok(healthObj)).WithTags("System");
        endpoints.MapGet("/api/v1.0.0/health", () => Results.Ok(healthObj)).WithTags("System");

        // 2. OpenAPI Spec & Swagger Docs
        endpoints.MapGet("/openapi.json", async (HttpContext context) =>
        {
            if (ToolingDenied(context) is { } denied) return denied;
            var blueprints = await engine.BlueprintRepo.ListBlueprintsAsync();
            var paths = new Dictionary<string, Dictionary<string, object>>();
            var schemas = new Dictionary<string, object>();

            // ErrorResponse schema
            schemas["ErrorResponse"] = new Dictionary<string, object>
            {
                ["type"] = "object",
                ["properties"] = new Dictionary<string, object>
                {
                    ["error"] = new Dictionary<string, object> { ["type"] = "string", ["example"] = "UserNotAuthenticated" },
                    ["code"] = new Dictionary<string, object> { ["type"] = "integer", ["example"] = 401 },
                    ["message"] = new Dictionary<string, object> { ["type"] = "string", ["example"] = "Authentication required. Please provide a valid Bearer token via the Authorization header." }
                }
            };

            var modelRegistry = engine.GetModelRegistry();
            if (modelRegistry != null)
            {
                foreach (var (k, t) in modelRegistry)
                {
                    if (!schemas.ContainsKey(k))
                    {
                        schemas[k] = GenerateOpenApiSchemaFromType(t, schemas, modelRegistry, engine.JsonOptions.PropertyNamingPolicy);
                    }
                }
            }

            var securitySchemes = new Dictionary<string, object>();
            var bearerExcludes = new List<string>();
            var bearerIncludes = new List<string>();
            var hasBearer = false;
            var hasApiKey = !string.IsNullOrEmpty(engine.ApiKey);

            foreach (var bp in blueprints)
            {
                if (bp.Middlewares != null)
                {
                    foreach (var mw in bp.Middlewares)
                    {
                        if (mw.Name != null && (mw.Name.Contains("Bearer", StringComparison.OrdinalIgnoreCase) || mw.Name.Contains("Auth", StringComparison.OrdinalIgnoreCase) || mw.Name.Contains("Jwt", StringComparison.OrdinalIgnoreCase)))
                        {
                            hasBearer = true;
                            if (mw.Excludes != null) bearerExcludes.AddRange(mw.Excludes);
                            if (mw.Includes != null) bearerIncludes.AddRange(mw.Includes);
                        }
                        if (mw.Name != null && mw.Name.Contains("ApiKey", StringComparison.OrdinalIgnoreCase))
                        {
                            hasApiKey = true;
                        }
                    }
                }
            }

            if (hasBearer)
            {
                securitySchemes["HTTPBearer"] = new Dictionary<string, object>
                {
                    ["type"] = "http",
                    ["scheme"] = "bearer",
                    ["bearerFormat"] = "JWT",
                    ["description"] = "Enter your Bearer JWT token (e.g. obtained via /auth/login)"
                };
            }
            if (hasApiKey)
            {
                securitySchemes["ApiKeyAuth"] = new Dictionary<string, object>
                {
                    ["type"] = "apiKey",
                    ["in"] = "header",
                    ["name"] = "X-API-Key",
                    ["description"] = "The API key this server requires"
                };
            }

            var anyWait = false;
            var anyChecked = false;
            var anyUpload = false;
            foreach (var bp in blueprints)
            {
                if (bp.Api == null) continue;
                // Which routes can pause for a signal and answer 202 (the tutorial's D20).
                var waits = corePipeline.RoutesThatWait(bp);
                var epIndex = 0;
                foreach (var ep in bp.Api)
                {
                    var canWait = epIndex < waits.Count && waits[epIndex];
                    var checksBody = false;
                    epIndex++;
                    var r = ep.Route;
                    var m = (ep.Method ?? "POST").ToLowerInvariant();
                    if (!paths.TryGetValue(r, out var methodsMap))
                    {
                        methodsMap = new Dictionary<string, object>();
                        paths[r] = methodsMap;
                    }

                    var op = new Dictionary<string, object>
                    {
                        ["summary"] = ep.Summary,
                        ["description"] = ep.Description,
                        ["tags"] = ep.Tags
                    };

                    // Parameters
                    var pList = new List<object>
                    {
                        new Dictionary<string, object>
                        {
                            ["name"] = "X-Job-ID",
                            ["in"] = "header",
                            ["required"] = false,
                            ["description"] = "Optional custom Job ID for idempotency and live tracing",
                            ["schema"] = new Dictionary<string, object> { ["type"] = "string" }
                        }
                    };
                    op["parameters"] = pList;

                    // Request Body: a route with files takes multipart/form-data, as the
                    // core describes it (D45).
                    var takesFiles = false;
                    if (corePipeline.RouteFiles(bp, m.ToUpperInvariant(), r)?["request_body"] is { } formBody)
                    {
                        takesFiles = true;
                        var form = formBody.DeepClone();
                        // The input_model's fields are the form's text fields, which it checks
                        // (the tutorial's D28), listed before the files.
                        if (!string.IsNullOrEmpty(ep.InputModel) && engine.GetModel(ep.InputModel) is { } formModel
                            && form["content"]?["multipart/form-data"]?["schema"] is JsonObject formSchema)
                        {
                            checksBody = true;
                            var modelSchema = JsonSerializer.SerializeToNode(
                                GenerateOpenApiSchemaFromType(formModel, schemas, modelRegistry, engine.JsonOptions.PropertyNamingPolicy));
                            var merged = new JsonObject();
                            foreach (var (k, v) in modelSchema?["properties"]?.AsObject() ?? new JsonObject()) merged[k] = v?.DeepClone();
                            foreach (var (k, v) in formSchema["properties"]?.AsObject() ?? new JsonObject()) merged[k] = v?.DeepClone();
                            formSchema["properties"] = merged;
                            var required = new JsonArray();
                            foreach (var n in (modelSchema?["required"]?.AsArray() ?? new JsonArray())
                                .Concat(formSchema["required"]?.AsArray() ?? new JsonArray()))
                            {
                                if (n != null && !required.Any(x => (string?)x == (string?)n)) required.Add(n.DeepClone());
                            }
                            if (required.Count > 0) formSchema["required"] = required;
                        }
                        op["requestBody"] = form;
                    }
                    else if ((m == "post" || m == "put" || m == "patch") && !string.IsNullOrEmpty(ep.InputModel))
                    {
                        checksBody = true;
                        var modelName = ep.InputModel;
                        if (!schemas.ContainsKey(modelName))
                        {
                            var modelCls = engine.GetModel(modelName);
                            if (modelCls != null)
                            {
                                schemas[modelName] = GenerateOpenApiSchemaFromType(modelCls, schemas, modelRegistry, engine.JsonOptions.PropertyNamingPolicy);
                            }
                            else
                            {
                                schemas[modelName] = new Dictionary<string, object>
                                {
                                    ["type"] = "object",
                                    ["description"] = $"Auto-declared schema for {modelName}"
                                };
                            }
                        }

                        op["requestBody"] = new Dictionary<string, object>
                        {
                            ["required"] = true,
                            ["description"] = $"Request payload for {modelName}",
                            ["content"] = new Dictionary<string, object>
                            {
                                ["application/json"] = new Dictionary<string, object>
                                {
                                    ["schema"] = new Dictionary<string, object> { ["$ref"] = $"#/components/schemas/{modelName}" }
                                }
                            }
                        };
                    }

                    // Responses
                    var statusCode = ep.StatusCode > 0 ? ep.StatusCode : 200;
                    var responses = new Dictionary<string, object>();
                    var successResp = new Dictionary<string, object>
                    {
                        ["description"] = "Successful operation"
                    };

                    if (!string.IsNullOrEmpty(ep.OutputModel))
                    {
                        var modelName = ep.OutputModel;
                        if (!schemas.ContainsKey(modelName))
                        {
                            var modelCls = engine.GetModel(modelName);
                            if (modelCls != null)
                            {
                                schemas[modelName] = GenerateOpenApiSchemaFromType(modelCls, schemas, modelRegistry, engine.JsonOptions.PropertyNamingPolicy);
                            }
                            else
                            {
                                schemas[modelName] = new Dictionary<string, object>
                                {
                                    ["type"] = "object",
                                    ["description"] = $"Auto-declared schema for {modelName}"
                                };
                            }
                        }

                        successResp["content"] = new Dictionary<string, object>
                        {
                            ["application/json"] = new Dictionary<string, object>
                            {
                                ["schema"] = new Dictionary<string, object> { ["$ref"] = $"#/components/schemas/{modelName}" }
                            }
                        };
                    }
                    responses[statusCode.ToString()] = successResp;
                    if (checksBody)
                    {
                        // A body that doesn't fit the input_model (the tutorial's D23), as
                        // FastAPI lists it.
                        anyChecked = true;
                        responses["422"] = new Dictionary<string, object>
                        {
                            ["description"] = "Validation Error",
                            ["content"] = new Dictionary<string, object>
                            {
                                ["application/json"] = new Dictionary<string, object>
                                {
                                    ["schema"] = new Dictionary<string, object> { ["$ref"] = "#/components/schemas/HTTPValidationError" }
                                }
                            }
                        };
                    }
                    if (takesFiles)
                    {
                        // What the route refuses before any job, with no X-Job-ID, its files
                        // not kept (the tutorial's D30).
                        anyUpload = true;
                        static Dictionary<string, object> Refusal(string description) => new()
                        {
                            ["description"] = description,
                            ["content"] = new Dictionary<string, object>
                            {
                                ["application/json"] = new Dictionary<string, object>
                                {
                                    ["schema"] = new Dictionary<string, object> { ["$ref"] = "#/components/schemas/UploadRefused" }
                                }
                            }
                        };
                        responses["400"] = Refusal("A required file is missing (`MissingFileException`), or the form is wrong: a file the route doesn't name, text in a file's field, too many files, or a body that doesn't parse (`BadRequestException`)");
                        responses["413"] = Refusal("A file is over its `max_size`, or the body is over what the route's files allow together (`PayloadTooLargeException`)");
                        responses["415"] = Refusal("The body isn't `multipart/form-data`, or a file's type isn't one the route takes (`UnsupportedMediaTypeException`)");
                    }
                    if (canWait)
                    {
                        anyWait = true;
                        responses["202"] = new Dictionary<string, object>
                        {
                            ["description"] = "The job waits for a signal: look it up at `status_url` (also the `Location` header)",
                            ["content"] = new Dictionary<string, object>
                            {
                                ["application/json"] = new Dictionary<string, object>
                                {
                                    ["schema"] = new Dictionary<string, object> { ["$ref"] = "#/components/schemas/PausedJob" }
                                }
                            }
                        };
                    }

                    var isExcluded = RouteMatcher.ShouldSkipStatic(r, bearerExcludes, bearerIncludes);
                    if (hasBearer && !isExcluded)
                    {
                        responses["401"] = new Dictionary<string, object>
                        {
                            ["description"] = "Unauthorized - Missing or invalid Bearer JWT token",
                            ["content"] = new Dictionary<string, object>
                            {
                                ["application/json"] = new Dictionary<string, object>
                                {
                                    ["schema"] = new Dictionary<string, object> { ["$ref"] = "#/components/schemas/ErrorResponse" }
                                }
                            }
                        };
                        responses["403"] = new Dictionary<string, object>
                        {
                            ["description"] = "Forbidden - Insufficient permissions or IP blocked",
                            ["content"] = new Dictionary<string, object>
                            {
                                ["application/json"] = new Dictionary<string, object>
                                {
                                    ["schema"] = new Dictionary<string, object> { ["$ref"] = "#/components/schemas/ErrorResponse" }
                                }
                            }
                        };
                        responses["429"] = new Dictionary<string, object>
                        {
                            ["description"] = "Too Many Requests - Rate limit exceeded",
                            ["content"] = new Dictionary<string, object>
                            {
                                ["application/json"] = new Dictionary<string, object>
                                {
                                    ["schema"] = new Dictionary<string, object> { ["$ref"] = "#/components/schemas/ErrorResponse" }
                                }
                            }
                        };
                    }
                    op["responses"] = responses;

                    // Security
                    if (hasBearer)
                    {
                        if (!isExcluded)
                        {
                            op["security"] = new List<object> { new Dictionary<string, object> { ["HTTPBearer"] = Array.Empty<string>() } };
                        }
                        else
                        {
                            op["security"] = Array.Empty<object>();
                        }
                    }
                    else if (hasApiKey)
                    {
                        op["security"] = new List<object> { new Dictionary<string, object> { ["ApiKeyAuth"] = Array.Empty<string>() } };
                    }

                    methodsMap[m] = op;
                }
                if (waits.Any(w => w)) AddJobRoutes(paths, bp);
            }
            if (anyUpload)
            {
                // What a route with files answers when it can't take the upload (D45).
                schemas["UploadRefused"] = new Dictionary<string, object>
                {
                    ["type"] = "object",
                    ["required"] = new List<string> { "error", "detail", "status_code" },
                    ["properties"] = new Dictionary<string, object>
                    {
                        ["error"] = new Dictionary<string, object> { ["type"] = "string", ["example"] = "PayloadTooLargeException" },
                        ["detail"] = new Dictionary<string, object> { ["type"] = "string", ["example"] = "File 'photo' is larger than 2 MB." },
                        ["status_code"] = new Dictionary<string, object> { ["type"] = "integer", ["example"] = 413 },
                    }
                };
            }
            if (anyChecked)
            {
                // FastAPI's names and shapes, so a client generated from either SDK's docs
                // reads the 422 the same way.
                schemas["ValidationError"] = new Dictionary<string, object>
                {
                    ["title"] = "ValidationError",
                    ["type"] = "object",
                    ["required"] = new List<string> { "loc", "msg", "type" },
                    ["properties"] = new Dictionary<string, object>
                    {
                        ["loc"] = new Dictionary<string, object>
                        {
                            ["title"] = "Location",
                            ["type"] = "array",
                            ["items"] = new Dictionary<string, object>
                            {
                                ["anyOf"] = new List<object>
                                {
                                    new Dictionary<string, object> { ["type"] = "string" },
                                    new Dictionary<string, object> { ["type"] = "integer" },
                                }
                            }
                        },
                        ["msg"] = new Dictionary<string, object> { ["title"] = "Message", ["type"] = "string" },
                        ["type"] = new Dictionary<string, object> { ["title"] = "Error Type", ["type"] = "string" },
                        ["input"] = new Dictionary<string, object> { ["title"] = "Input" },
                    }
                };
                schemas["HTTPValidationError"] = new Dictionary<string, object>
                {
                    ["title"] = "HTTPValidationError",
                    ["type"] = "object",
                    ["properties"] = new Dictionary<string, object>
                    {
                        ["detail"] = new Dictionary<string, object>
                        {
                            ["title"] = "Detail",
                            ["type"] = "array",
                            ["items"] = new Dictionary<string, object> { ["$ref"] = "#/components/schemas/ValidationError" }
                        }
                    }
                };
            }
            if (anyWait)
            {
                schemas["PausedJob"] = new Dictionary<string, object>
                {
                    ["type"] = "object",
                    ["properties"] = new Dictionary<string, object>
                    {
                        ["job_id"] = new Dictionary<string, object> { ["type"] = "string" },
                        ["status"] = new Dictionary<string, object> { ["type"] = "string", ["example"] = "AWAITING_SIGNAL" },
                        ["waiting_for"] = new Dictionary<string, object> { ["type"] = "string", ["description"] = "The signal the job waits for" },
                        ["expires_at"] = new Dictionary<string, object> { ["type"] = "string", ["nullable"] = true, ["description"] = "When the wait times out" },
                        ["status_url"] = new Dictionary<string, object> { ["type"] = "string", ["description"] = "Where to look the job up: its result route" },
                        ["output"] = new Dictionary<string, object> { ["type"] = "object", ["description"] = "What the route returned before the wait, if anything" },
                    }
                };
            }

            var components = new Dictionary<string, object>
            {
                ["schemas"] = schemas
            };
            if (securitySchemes.Count > 0)
            {
                components["securitySchemes"] = securitySchemes;
            }

            var openApi = new Dictionary<string, object>
            {
                ["openapi"] = "3.0.0",
                ["info"] = DocsInfo(engine.Options.ApiDocs),
                ["paths"] = paths,
                ["components"] = components
            };

            return Results.Ok(openApi);
        }).WithTags("Documentation");

        endpoints.MapGet("/docs", (HttpContext context) =>
        {
            if (ToolingDenied(context) is { } denied) return denied;
            var html = @"<!DOCTYPE html>
<html>
<head>
    <title>" + System.Net.WebUtility.HtmlEncode(engine.Options.ApiDocs.Title) + @"</title>
    <link rel=""stylesheet"" type=""text/css"" href=""https://unpkg.com/swagger-ui-dist@5/swagger-ui.css"">
</head>
<body>
    <div id=""swagger-ui""></div>
    <script src=""https://unpkg.com/swagger-ui-dist@5/swagger-ui-bundle.js""></script>
    <script>
        window.onload = () => {
            window.ui = SwaggerUIBundle({
                url: '/openapi.json',
                dom_id: '#swagger-ui',
                persistAuthorization: true,
                displayRequestDuration: true,
                filter: true,
                deepLinking: true
            });
        };
    </script>
</body>
</html>";
            return Results.Content(html, "text/html");
        }).WithTags("Documentation");

        // 3. Visualizer UI
        endpoints.MapGet("/visualizer", async (HttpContext context) =>
        {
            if (ToolingDenied(context) is { } denied) return denied;
            var blueprints = await engine.BlueprintRepo.ListBlueprintsAsync();
            // Only a registered workflow's name reaches the page, which writes it into its script.
            var asked = context.Request.Query["domain"].FirstOrDefault();
            var bp = blueprints.FirstOrDefault(b => b.WorkflowName == asked) ?? blueprints.FirstOrDefault();
            var domain = bp?.WorkflowName ?? "default";
            var prefix = bp != null ? $"/api/v{bp.Version}/{domain}" : $"/api/v1.0.0/{domain}";
            var html = Octopus.LiveEngine.Core.CoreEngine.VisualizerPage(prefix, domain);
            return Results.Content(html, "text/html");
        }).WithTags("Visualizer");

        endpoints.MapGet("/api/visualizer/domains", async (HttpContext context) =>
        {
            if (ToolingDenied(context) is { } denied) return denied;
            var blueprints = await engine.BlueprintRepo.ListBlueprintsAsync();
            var result = blueprints.Select(bp => new
            {
                domain = bp.WorkflowName,
                @namespace = bp.Namespace,
                prefix = $"/api/v{bp.Version}/{bp.WorkflowName}",
                workflow_name = bp.WorkflowName,
                version = bp.Version,
                mode = bp.Mode,
                description = bp.Description,
                endpoints = bp.Api.Select(ep => new
                {
                    route = ep.Route,
                    method = ep.Method,
                    input_model = ep.InputModel,
                    output_model = ep.OutputModel,
                    status_code = ep.StatusCode,
                    summary = ep.Summary,
                    tags = ep.Tags
                })
            });
            return Results.Ok(result);
        }).WithTags("Visualizer");

        endpoints.MapGet("/api/visualizer/resolve-job", async (HttpContext context) =>
        {
            if (ToolingDenied(context) is { } denied) return denied;
            var jobId = context.Request.Query["job_id"].FirstOrDefault();
            if (string.IsNullOrWhiteSpace(jobId))
            {
                return Results.Ok(new { exists = false, job_id = "" });
            }
            var state = await workflowUseCase.GetExecutionStateAsync(jobId);
            if (state == null)
            {
                return Results.Ok(new { exists = false, job_id = jobId });
            }
            return Results.Ok(new
            {
                exists = true,
                job_id = state.JobId,
                domain = state.WorkflowName,
                workflow_name = state.WorkflowName,
                status = state.Status.ToString(),
                route = state.Route,
                method = state.Method,
                overall_status = state.Status.ToString(),
                prefix = $"/api/v1.0.0/{state.WorkflowName}",
                belongs_to_service = true
            });
        }).WithTags("Visualizer");

        endpoints.MapGet("/api/visualizer/jobs", async (HttpContext context) =>
        {
            if (ToolingDenied(context) is { } denied) return denied;
            var wf = context.Request.Query["workflow"].FirstOrDefault()
                ?? context.Request.Query["workflow_name"].FirstOrDefault()
                ?? context.Request.Query["domain"].FirstOrDefault();
            var limitStr = context.Request.Query["limit"].FirstOrDefault();
            int limit = int.TryParse(limitStr, out var lim) ? lim : 100;

            // The core's items: the code each job was answered with, and the step
            // that settled it (D29).
            var jobs = await corePipeline.ListJobsAsync(wf, limit);
            return Results.Content(jobs, "application/json");
        }).WithTags("Visualizer");

        endpoints.MapGet("/api/jobs", async (HttpContext context) =>
        {
            if (ToolingDenied(context) is { } denied) return denied;
            var wf = context.Request.Query["workflow"].FirstOrDefault()
                ?? context.Request.Query["workflow_name"].FirstOrDefault()
                ?? context.Request.Query["domain"].FirstOrDefault();
            var limitStr = context.Request.Query["limit"].FirstOrDefault();
            int limit = int.TryParse(limitStr, out var lim) ? lim : 100;

            // The core's items: the code each job was answered with, and the step
            // that settled it (D29).
            var jobs = await corePipeline.ListJobsAsync(wf, limit);
            return Results.Content(jobs, "application/json");
        }).WithTags("Jobs");

        // 3. Dynamic routes per blueprint
        var allBlueprints = engine.BlueprintRepo.ListBlueprintsAsync().GetAwaiter().GetResult();
        foreach (var bp in allBlueprints)
        {
            var wfName = bp.WorkflowName;
            var prefix = $"/api/v{bp.Version}/{wfName}";
            // Every blueprint's middleware, on every route (D46).
            var pipeline = new EngineMiddlewareRunner(engine);

            // Standard Execute POST
            endpoints.MapPost($"{prefix}/execute", async (HttpContext ctx, Dictionary<string, object> payload) =>
            {
                if (pipeline != null)
                {
                    var canContinue = await pipeline.ExecutePipelineAsync(ctx);
                    if (!canContinue) return Results.Empty;
                }

                if (!CheckAuth(ctx)) return Results.Unauthorized();
                var clientJobId = ClientJobId(ctx, payload);
                var jobId = clientJobId ?? JobIds.NewJobId();
                var repeat = await IsRepeat(clientJobId);
                payload["job_id"] = jobId;
                var clientIp = ExtractClientIp(ctx);
                payload["client_ip"] = clientIp;
                payload["client_host"] = clientIp;
                InjectAuthContext(ctx, payload);

                var sw = Stopwatch.StartNew();
                try
                {
                    // The core records the route and method itself, so a repeat after a
                    // restart, read from the store, is matched against the same place (D32).
                    var state = await workflowUseCase.ExecuteEndpointSyncAsync(
                        wfName, null, $"{prefix}/execute", "POST", payload, ctx.RequestAborted);
                    sw.Stop();

                    // A replay leaves the stored job as it was (D32).
                    if (!repeat)
                    {
                        state.ClientHost = clientIp;
                        state.Route = $"{prefix}/execute";
                        state.Method = "POST";
                        state.DurationMs = sw.Elapsed.TotalMilliseconds;
                        if (engine.StateStore != null)
                        {
                            await engine.StateStore.SaveStateAsync(state);
                        }
                    }

                    ctx.Response.Headers["X-Job-ID"] = state.JobId;
                    ctx.Response.Headers["X-Execution-Status"] = state.Status.ToString();
                    ctx.Response.Headers["X-Execution-Duration-Ms"] = sw.Elapsed.TotalMilliseconds.ToString("F2");

                    // Waiting for a signal (D24): 202, and where to look it up.
                    if (state.Status == ExecutionStatus.AWAITING_SIGNAL
                        && await corePipeline.PausedAnswerAsync(bp, state.JobId, state.OutputData == null ? null : PublicData(state.OutputData)) is { } paused)
                    {
                        return CoreResult(ctx, paused);
                    }

                    if (ctx.Request.Query["raw"] == "true" || ctx.Request.Query["raw"] == "1")
                    {
                        return Results.Ok(new
                        {
                            job_id = state.JobId,
                            workflow_name = state.WorkflowName,
                            status = state.Status.ToString(),
                            data = PublicData(state.Data),
                            traces = PublicTraces(state.Traces)
                        });
                    }
                    return Results.Ok(PublicData(state.Data));
                }
                catch (Exception ex)
                {
                    sw.Stop();
                    if (JobIdRefusal(ctx, ex, jobId) is { } refused) return refused;
                    // The engine stored the failed run, with its traces and the blueprint's
                    // mapped code: add what the route knows rather than replace the job.
                    // A replayed failure leaves it as it was (D32).
                    var job = await workflowUseCase.GetExecutionStateAsync(jobId);
                    if (job != null)
                    {
                        if (!repeat)
                        {
                            job.Route = $"{prefix}/execute";
                            job.Method = "POST";
                            job.ClientHost = clientIp;
                            job.DurationMs = sw.Elapsed.TotalMilliseconds;
                        }
                    }
                    else
                    {
                        job = new ExecutionState
                        {
                            JobId = jobId,
                            WorkflowName = wfName,
                            Status = ExecutionStatus.FAILED,
                            Route = $"{prefix}/execute",
                            Method = "POST",
                            ClientHost = clientIp,
                            DurationMs = sw.Elapsed.TotalMilliseconds,
                            Error = ex.Message,
                            ErrorType = ex.GetType().Name,
                            ErrorCode = 500,
                            StartedAt = DateTime.UtcNow.ToString("o"),
                            FinishedAt = DateTime.UtcNow.ToString("o"),
                            Data = new Dictionary<string, object>(payload)
                        };
                    }
                    if (engine.StateStore != null && !repeat)
                    {
                        await engine.StateStore.SaveStateAsync(job);
                    }
                    var statusCode = job.ErrorCode is int code and >= 400 and < 600 ? code : 500;
                    ctx.Response.Headers["X-Job-ID"] = jobId;
                    ctx.Response.Headers["X-Execution-Status"] = "FAILED";
                    return Results.Problem(detail: job.Error ?? ex.Message, statusCode: statusCode);
                }
            }).WithTags(wfName);

            // Per-workflow Jobs GET
            endpoints.MapGet($"{prefix}/jobs", async (HttpContext ctx) =>
            {
                if (pipeline != null)
                {
                    var canContinue = await pipeline.ExecutePipelineAsync(ctx);
                    if (!canContinue) return Results.Empty;
                }

                if (ToolingDenied(ctx) is { } denied) return denied;
                var limitStr = ctx.Request.Query["limit"].FirstOrDefault();
                int limit = int.TryParse(limitStr, out var lim) ? lim : 100;

                // The core's items: the code each job was answered with, and the step
                // that settled it (D29).
                var jobs = await corePipeline.ListJobsAsync(wfName, limit);
                return Results.Content(jobs, "application/json");
            }).WithTags(wfName);

            // Standard Initiate POST
            endpoints.MapPost($"{prefix}/initiate", async (HttpContext ctx, Dictionary<string, object> payload) =>
            {
                if (pipeline != null)
                {
                    var canContinue = await pipeline.ExecutePipelineAsync(ctx);
                    if (!canContinue) return Results.Empty;
                }

                if (!CheckAuth(ctx)) return Results.Unauthorized();
                var jobId = ClientJobId(ctx, payload) ?? JobIds.NewJobId();
                payload["job_id"] = jobId;
                var clientIp = ExtractClientIp(ctx);
                payload["client_ip"] = clientIp;
                payload["client_host"] = clientIp;
                InjectAuthContext(ctx, payload);

                // The job records where it came from, as a declared route's does.
                ExecutionState state;
                try
                {
                    state = await workflowUseCase.InitiateFromAsync(
                        wfName, ctx.Request.Path.Value, ctx.Request.Method, payload, ctx.RequestAborted);
                }
                catch (Exception ex) when (JobIdRefusal(ctx, ex, jobId) is { } refused)
                {
                    return refused;
                }
                ctx.Response.Headers["X-Job-ID"] = state.JobId;
                // Accepted: the job runs on after the answer (D29).
                return Results.Json(new
                {
                    status = "INITIATED",
                    job_id = state.JobId,
                    workflow_name = state.WorkflowName
                }, statusCode: StatusCodes.Status202Accepted);
            }).WithTags(wfName);

            // D24: a person's signal resumes the job inside the request. A wait with `roles`
            // takes it from a caller holding one; otherwise the engine API key is needed.
            endpoints.MapPost($"{prefix}/signal/{{job_id}}", async (HttpContext ctx, string job_id) =>
            {
                if (pipeline != null)
                {
                    var canContinue = await pipeline.ExecutePipelineAsync(ctx);
                    if (!canContinue) return Results.Empty;
                }

                var (data, refused) = await ReadObjectBody(ctx);
                if (refused != null) return refused;
                var answer = await corePipeline.SignalRouteAsync(bp, job_id, SignalName(ctx, data!), data!, CallerJson(ctx));
                return CoreResult(ctx, answer);
            }).WithTags(wfName);

            // D24: where a job is looked up: 202 while it waits, then its answer.
            endpoints.MapGet($"{prefix}/result/{{job_id}}", async (HttpContext ctx, string job_id) =>
            {
                if (pipeline != null)
                {
                    var canContinue = await pipeline.ExecutePipelineAsync(ctx);
                    if (!canContinue) return Results.Empty;
                }

                var answer = await corePipeline.ResultAsync(bp, job_id, CallerJson(ctx));
                return CoreResult(ctx, answer);
            }).WithTags(wfName);

            // D24: a webhook's signal, on the shared URL (found by `correlate`) or the job's
            // own. No API key: the wait's `verify` checks the raw body.
            Func<HttpContext, string, string?, Task<IResult>> webhook = async (ctx, name, jobId) =>
            {
                if (pipeline != null)
                {
                    var canContinue = await pipeline.ExecutePipelineAsync(ctx);
                    if (!canContinue) return Results.Empty;
                }

                using var body = new MemoryStream();
                await ctx.Request.Body.CopyToAsync(body, ctx.RequestAborted);
                var headers = new Dictionary<string, object>();
                foreach (var (k, v) in ctx.Request.Headers) headers[k] = v.ToString();
                var answer = await corePipeline.WebhookAsync(bp, name, jobId, CoreJson.Write(headers), body.ToArray());
                return CoreResult(ctx, answer);
            };
            endpoints.MapPost($"{prefix}/webhook/{{name}}", (HttpContext ctx, string name) => webhook(ctx, name, null))
                .WithTags(wfName);
            endpoints.MapPost($"{prefix}/webhook/{{name}}/{{job_id}}", (HttpContext ctx, string name, string job_id) => webhook(ctx, name, job_id))
                .WithTags(wfName);

            // Status
            endpoints.MapGet($"{prefix}/status/{{job_id}}", async (HttpContext ctx, string job_id) =>
            {
                if (pipeline != null)
                {
                    var canContinue = await pipeline.ExecutePipelineAsync(ctx);
                    if (!canContinue) return Results.Empty;
                }

                if (ToolingDenied(ctx) is { } denied) return denied;
                var state = await workflowUseCase.GetExecutionStateAsync(job_id, ctx.RequestAborted);
                if (state == null) return Results.NotFound(new { error = $"Job '{job_id}' not found" });

                return Results.Ok(new
                {
                    job_id = state.JobId,
                    workflow_name = state.WorkflowName,
                    lifecycle_state = state.Status.ToString(),
                    status = state.Status.ToString(),
                    route = state.Route,
                    method = state.Method,
                    current_step_id = state.CurrentStepId,
                    current_index = state.CurrentIndex,
                    total_steps = state.TotalSteps,
                    started_at = state.StartedAt,
                    finished_at = state.FinishedAt
                });
            }).WithTags(wfName);

            // Timeline
            endpoints.MapGet($"{prefix}/timeline/{{job_id}}", async (HttpContext ctx, string job_id) =>
            {
                if (pipeline != null)
                {
                    var canContinue = await pipeline.ExecutePipelineAsync(ctx);
                    if (!canContinue) return Results.Empty;
                }

                if (ToolingDenied(ctx) is { } denied) return denied;
                var state = await workflowUseCase.GetExecutionStateAsync(job_id, ctx.RequestAborted);
                if (state == null) return Results.NotFound(new { error = $"Job '{job_id}' not found" });

                return Results.Ok(new
                {
                    job_id = state.JobId,
                    workflow_name = state.WorkflowName,
                    status = state.Status.ToString(),
                    route = state.Route,
                    method = state.Method,
                    data = state.Data,
                    // Each step under Python's names (the tutorial's D3), so timeline
                    // code works on both SDKs.
                    steps = (state.Traces ?? new()).Select(t => new
                    {
                        step_id = t.StepId,
                        activity = t.ActivityName,
                        status = t.Status,
                        duration_ms = t.DurationMs,
                        attempts = t.Attempts,
                        input = t.InputPayload,
                        output = t.OutputPayload,
                        error = t.ErrorMessage,
                        started_at = t.StartedAt,
                        finished_at = t.FinishedAt,
                    }).ToList()
                });
            }).WithTags(wfName);

            // Stream SSE
            endpoints.MapGet($"{prefix}/stream/{{job_id}}", async (HttpContext ctx, string job_id) =>
            {
                if (pipeline != null)
                {
                    var canContinue = await pipeline.ExecutePipelineAsync(ctx);
                    if (!canContinue) return;
                }

                if (ToolingDenied(ctx) is { } denied)
                {
                    await denied.ExecuteAsync(ctx);
                    return;
                }

                ctx.Response.Headers.ContentType = "text/event-stream";
                ctx.Response.Headers.CacheControl = "no-cache";

                await ctx.Response.WriteAsync($"event: connected\ndata: {{\"job_id\":\"{job_id}\",\"status\":\"LISTENING\"}}\n\n");
                await ctx.Response.Body.FlushAsync();

                await foreach (var ev in workflowUseCase.StreamEventsAsync(job_id, ctx.RequestAborted))
                {
                    var json = JsonSerializer.Serialize(ev.Data);
                    await ctx.Response.WriteAsync($"event: {ev.Event}\ndata: {json}\n\n");
                    await ctx.Response.Body.FlushAsync();
                }
            }).WithTags(wfName);

            // Diagram X6
            endpoints.MapGet($"{prefix}/diagram/x6", async (HttpContext ctx) =>
            {
                if (pipeline != null)
                {
                    var canContinue = await pipeline.ExecutePipelineAsync(ctx);
                    if (!canContinue) return Results.Empty;
                }

                if (ToolingDenied(ctx) is { } denied) return denied;
                var jobId = ctx.Request.Query["job_id"].FirstOrDefault();
                var route = ctx.Request.Query["route"].FirstOrDefault();
                var method = ctx.Request.Query["method"].FirstOrDefault();
                var graph = await corePipeline.DiagramAsync(wfName, jobId, route, method);
                return graph == null
                    ? Results.NotFound(new { error = $"Workflow '{wfName}' not found" })
                    : Results.Content(graph, "application/json");
            }).WithTags(wfName);

            // 4. Map Declared Custom API Endpoints (from YAML `api:` section)
            foreach (var ep in bp.Api)
            {
                var epRoute = ep.Route.StartsWith("/") ? ep.Route : "/" + ep.Route;
                var epMethod = (ep.Method ?? "POST").ToUpperInvariant();
                var epStatus = ep.StatusCode > 0 ? ep.StatusCode : 200;
                var epTags = ep.Tags.Count > 0 ? ep.Tags.ToArray() : new[] { wfName };
                // What the route takes as files (D45): null without `files:`.
                var fileRoute = corePipeline.RouteFiles(bp, epMethod, ep.Route);
                var bodyCap = fileRoute?["body_cap"]?.GetValue<long>() ?? 0;

                Func<HttpContext, Task<IResult>> handler = async (HttpContext ctx) =>
                {
                    if (engine.StateStore != null)
                    {
                        ctx.Items["octopus_state_store"] = engine.StateStore;
                    }

                    if (fileRoute != null)
                    {
                        // A route with files reads its body itself, after the middlewares
                        // have decided, and no further than its cap: the cap is set before
                        // anything can read (the tutorial's D29).
                        ctx.Items[CoreMiddleware.FilesRouteKey] = true;
                        if (ctx.Features.Get<IHttpMaxRequestBodySizeFeature>() is { IsReadOnly: false } limit)
                        {
                            limit.MaxRequestBodySize = bodyCap + 1;
                        }
                    }

                    if (pipeline != null)
                    {
                        var canContinue = await pipeline.ExecutePipelineAsync(ctx);
                        if (!canContinue) return Results.Empty;
                    }

                    if (!CheckAuth(ctx)) return Results.Unauthorized();

                    var payload = new Dictionary<string, object>(StringComparer.OrdinalIgnoreCase);
                    // A route with files (D45): the core takes the multipart body, keeps
                    // the files and answers what it refuses, before any job.
                    List<JsonNode?>? uploads = null;
                    Dictionary<string, object>? uploadedFiles = null;
                    if (fileRoute != null)
                    {
                        var (form, refused) = await TakeUpload(ctx, wfName, epMethod, ep.Route, bodyCap);
                        if (refused != null) return refused;
                        var fields = form!["fields"]!.AsObject();
                        // The form's text fields fit the route's input_model, or the route
                        // answers 422 naming them before any job, as a JSON body's do, and the
                        // files it took go (the tutorial's D28). The steps get the checked
                        // model's fields, as Python's model_dump().
                        if (!string.IsNullOrEmpty(ep.InputModel) && engine.GetModel(ep.InputModel) is { } formModel)
                        {
                            var errors = ModelValidation.Check(formModel, ModelValidation.FormFields(formModel, fields, engine.JsonOptions), engine.JsonOptions, "body", out var checkedForm);
                            if (errors.Count > 0)
                            {
                                foreach (var d in form["descriptors"]!.AsArray())
                                {
                                    if (d != null) UploadedFiles.Discard(d);
                                }
                                return errors.Any(e => (string?)e["type"] == ModelValidation.ModelError)
                                    ? Results.Json(new Dictionary<string, object> { ["detail"] = "Internal Server Error" }, statusCode: StatusCodes.Status500InternalServerError)
                                    : Results.Json(new Dictionary<string, object> { ["detail"] = errors }, statusCode: StatusCodes.Status422UnprocessableEntity);
                            }
                            fields = JsonSerializer.SerializeToNode(checkedForm, formModel, engine.JsonOptions)!.AsObject();
                        }
                        foreach (var (k, v) in fields)
                        {
                            payload[k] = v == null ? null! : UnwrapJsonElement(JsonSerializer.Deserialize<JsonElement>(v.ToJsonString()))!;
                        }
                        uploadedFiles = new Dictionary<string, object>();
                        foreach (var (k, v) in form["files"]!.AsObject())
                        {
                            uploadedFiles[k] = UnwrapJsonElement(JsonSerializer.Deserialize<JsonElement>(v!.ToJsonString()))!;
                        }
                        uploads = form["descriptors"]!.AsArray().ToList();
                    }
                    else if (epMethod is "POST" or "PUT" or "PATCH")
                    {
                        // A body that isn't a JSON object is a 400 before any job, as on
                        // Go and Rust (the tutorial's D6); a body another content type
                        // declares is left to the middlewares.
                        var (parsed, malformed) = await ReadRouteBody(ctx);
                        if (malformed != null) return malformed;
                        // The body fits the route's input_model, its DataAnnotations too, or
                        // the route answers 422 naming the fields, before any job (the
                        // tutorial's D4), as Python does.
                        if (!string.IsNullOrEmpty(ep.InputModel) && engine.GetModel(ep.InputModel) is { } inModel)
                        {
                            var errors = ModelValidation.Check(inModel, JsonSerializer.SerializeToElement(parsed), engine.JsonOptions, "body", out var checkedBody);
                            if (errors.Any(e => (string?)e["type"] == ModelValidation.ModelError))
                            {
                                // The model can't be read at all: the app's mistake, not the body's.
                                return Results.Json(new Dictionary<string, object> { ["detail"] = "Internal Server Error" }, statusCode: StatusCodes.Status500InternalServerError);
                            }
                            if (errors.Count > 0)
                            {
                                return Results.Json(new Dictionary<string, object> { ["detail"] = errors }, statusCode: StatusCodes.Status422UnprocessableEntity);
                            }
                            // The steps get the checked model, with its defaults and whatever
                            // its setters made of the values, written with the app's JSON
                            // options; fields it doesn't declare are dropped. As Python's
                            // model_dump() (the tutorial's D22).
                            parsed = JsonSerializer.SerializeToElement(checkedBody, inModel, engine.JsonOptions)
                                .Deserialize<Dictionary<string, object>>() ?? new Dictionary<string, object>();
                        }
                        foreach (var kvp in parsed!)
                        {
                            payload[kvp.Key] = UnwrapJsonElement(kvp.Value)!;
                        }
                    }
                    // The body's own job_id, before the query can set one (D32): for a
                    // route with files, the form's.
                    var clientJobId = ClientJobId(ctx, payload);

                    // Extract query params
                    foreach (var q in ctx.Request.Query)
                    {
                        payload[q.Key] = q.Value.ToString();
                    }
                    // Extract route values
                    foreach (var rv in ctx.Request.RouteValues)
                    {
                        if (rv.Value != null) payload[rv.Key] = rv.Value.ToString()!;
                    }
                    // The files' descriptors, over any field, query or path value of the
                    // same name.
                    if (uploadedFiles != null)
                    {
                        foreach (var (k, v) in uploadedFiles) payload[k] = v;
                    }

                    var jobId = clientJobId ?? JobIds.NewJobId();
                    var repeat = await IsRepeat(clientJobId);
                    payload["job_id"] = jobId;
                    var clientIp = ExtractClientIp(ctx);
                    payload["client_ip"] = clientIp;
                    payload["client_host"] = clientIp;
                    InjectAuthContext(ctx, payload);
                    var uploadIds = uploads?.Select(d => (object)(d?["id"]?.GetValue<string>() ?? "")).ToList();
                    if (uploadIds != null)
                    {
                        payload[UploadsKey] = uploadIds;
                        ctx.Items[UploadsItem] = (jobId, uploads!, uploadIds);
                    }

                    var sw = Stopwatch.StartNew();
                    ExecutionState state;

                    try
                    {
                        state = await workflowUseCase.ExecuteEndpointSyncAsync(wfName, ep, epRoute, epMethod, payload, ctx.RequestAborted);
                    }
                    catch (Exception ex) when (JobIdRefusal(ctx, ex, jobId) is { } refused)
                    {
                        sw.Stop();
                        if (pipeline != null)
                        {
                            var after = new ExecutionState { JobId = jobId, WorkflowName = wfName };
                            var code = ((OctopusCoreException)ex).State?.ErrorCode ?? StatusCodes.Status409Conflict;
                            await pipeline.ProcessPostAsync(ctx, "", code, sw.Elapsed.TotalMilliseconds, after);
                        }
                        return refused;
                    }
                    catch (Exception) when (repeat)
                    {
                        // A repeat of a failed job replays its failure (D32); the stored job
                        // stays as it was.
                        sw.Stop();
                        var stored = await workflowUseCase.GetExecutionStateAsync(jobId);
                        var statusCode = stored?.StatusCode is int sc and >= 400 and < 600 ? sc
                            : stored?.ErrorCode is int ec and >= 400 and < 600 ? ec : 500;
                        ctx.Response.Headers["X-Job-ID"] = jobId;
                        ctx.Response.Headers["X-Execution-Status"] = stored?.Status.ToString() ?? "FAILED";
                        if (pipeline != null)
                        {
                            var after = stored ?? new ExecutionState { JobId = jobId, WorkflowName = wfName };
                            await pipeline.ProcessPostAsync(ctx, "", statusCode, sw.Elapsed.TotalMilliseconds, after);
                        }
                        return Results.Json(new
                        {
                            error = stored?.ErrorType ?? "WorkflowExecutionError",
                            detail = stored?.Error,
                            status_code = statusCode,
                            details = new Dictionary<string, object>()
                        }, statusCode: statusCode);
                    }
                    catch (OctopusMiddlewareException omEx)
                    {
                        sw.Stop();
                        var statusCode = omEx.StatusCode > 0 ? omEx.StatusCode : 500;
                        var errorName = !string.IsNullOrWhiteSpace(omEx.Name) ? omEx.Name : "WorkflowExecutionError";
                        var errorDetail = !string.IsNullOrWhiteSpace(omEx.Detail) ? omEx.Detail : omEx.Message;

                        var matchedCfg = ep.Steps?.SelectMany(s => s.Exceptions ?? new List<MiddlewareExceptionConfig>())
                            .FirstOrDefault(e => MatchesError(e, errorName, errorDetail))
                            ?? bp.Middlewares?.SelectMany(m => m.Exceptions ?? new List<MiddlewareExceptionConfig>())
                            .FirstOrDefault(e => MatchesError(e, errorName, errorDetail));

                        if (matchedCfg != null)
                        {
                            if (matchedCfg.Code > 0) statusCode = matchedCfg.Code;
                            if (!string.IsNullOrWhiteSpace(matchedCfg.Message)) errorDetail = matchedCfg.Message;
                            foreach (var (hk, hv) in matchedCfg.Headers)
                            {
                                ctx.Response.Headers[hk] = hv;
                            }
                        }

                        var existingState = await workflowUseCase.GetExecutionStateAsync(jobId);
                        // The headers of the exceptions entry or global handler that
                        // mapped the failure (the tutorial's 1), under the job's own.
                        foreach (var (hk, hv) in existingState?.ErrorHeaders ?? new Dictionary<string, string>())
                        {
                            ctx.Response.Headers[hk] = hv;
                        }
                        // The core mapped the failure when the job ran (the step's,
                        // the middlewares' or the global handler's entry): its code,
                        // message and type are the answer, not the raw exception's.
                        if (existingState is { Status: ExecutionStatus.FAILED or ExecutionStatus.ROLLED_BACK, ErrorCode: int recorded and >= 400 and < 600 })
                        {
                            statusCode = recorded;
                            if (!string.IsNullOrWhiteSpace(existingState.Error)) errorDetail = existingState.Error;
                            if (!string.IsNullOrWhiteSpace(existingState.ErrorType)) errorName = existingState.ErrorType;
                        }
                        if (existingState != null)
                        {
                            // A rolled-back job stays ROLLED_BACK.
                            if (existingState.Status != ExecutionStatus.ROLLED_BACK) existingState.Status = ExecutionStatus.FAILED;
                            existingState.Error = errorDetail;
                            existingState.ErrorType = errorName;
                            existingState.ErrorCode = statusCode;
                            existingState.StatusCode = statusCode;
                            existingState.ClientHost = clientIp;
                            existingState.Route = epRoute;
                            existingState.Method = epMethod;
                            existingState.DurationMs = sw.Elapsed.TotalMilliseconds;
                            existingState.FinishedAt = DateTime.UtcNow.ToString("o");
                            if (engine.StateStore != null)
                            {
                                await engine.StateStore.SaveStateAsync(existingState);
                            }
                        }
                        else
                        {
                            var failedState = new ExecutionState
                            {
                                JobId = jobId,
                                WorkflowName = wfName,
                                Status = ExecutionStatus.FAILED,
                                Route = epRoute,
                                Method = epMethod,
                                ClientHost = clientIp,
                                DurationMs = sw.Elapsed.TotalMilliseconds,
                                Error = errorDetail,
                                ErrorType = errorName,
                                ErrorCode = statusCode,
                                StatusCode = statusCode,
                                StartedAt = DateTime.UtcNow.ToString("o"),
                                FinishedAt = DateTime.UtcNow.ToString("o"),
                                Data = new Dictionary<string, object>(payload)
                            };
                            if (engine.StateStore != null)
                            {
                                await engine.StateStore.SaveStateAsync(failedState);
                            }
                        }

                        ctx.Response.Headers["X-Job-ID"] = jobId;
                        ctx.Response.Headers["X-Execution-Status"] = "FAILED";
                        if (pipeline != null)
                        {
                            // The middlewares' `after` sees failures too, as in Python: an
                            // audit records the status; a cache keeps only 200s.
                            var after = existingState ?? new ExecutionState { JobId = jobId, WorkflowName = wfName };
                            await pipeline.ProcessPostAsync(ctx, "", statusCode, sw.Elapsed.TotalMilliseconds, after);
                        }
                        var failureBody = new Dictionary<string, object?>
                        {
                            ["error"] = errorName,
                            ["detail"] = errorDetail,
                            ["status_code"] = statusCode,
                            // The global handler hides what it answers (the tutorial's
                            // D7): an error no step's or middleware's entry matched
                            // answers no details when there is one.
                            ["details"] = matchedCfg == null && HasGlobalHandler(bp)
                                ? new Dictionary<string, object>()
                                : omEx.Details,
                            ["job_id"] = jobId,
                            ["status"] = existingState?.Status == ExecutionStatus.ROLLED_BACK ? "ROLLED_BACK" : "FAILED",
                        };
                        // D34: a compensation failed while the job rolled back.
                        if (existingState?.CompensationFailed() == true) failureBody["compensation_failed"] = true;
                        return Results.Json(failureBody, statusCode: statusCode);
                    }
                    catch (Exception ex)
                    {
                        sw.Stop();
                        var errorName = ex.GetType().Name;
                        var errorDetail = ex.Message;
                        var statusCode = 500;

                        var matchedCfg = ep.Steps?.SelectMany(s => s.Exceptions ?? new List<MiddlewareExceptionConfig>())
                            .FirstOrDefault(e => MatchesError(e, errorName, errorDetail));
                        if (matchedCfg != null)
                        {
                            if (matchedCfg.Code > 0) statusCode = matchedCfg.Code;
                            if (!string.IsNullOrWhiteSpace(matchedCfg.Message)) errorDetail = matchedCfg.Message;
                        }

                        var existingState = await workflowUseCase.GetExecutionStateAsync(jobId);
                        // The headers of the exceptions entry or global handler that
                        // mapped the failure (the tutorial's 1), under the job's own.
                        foreach (var (hk, hv) in existingState?.ErrorHeaders ?? new Dictionary<string, string>())
                        {
                            ctx.Response.Headers[hk] = hv;
                        }
                        // The core mapped the failure when the job ran (the step's,
                        // the middlewares' or the global handler's entry): its code,
                        // message and type are the answer, not the raw exception's.
                        if (existingState is { Status: ExecutionStatus.FAILED or ExecutionStatus.ROLLED_BACK, ErrorCode: int recorded and >= 400 and < 600 })
                        {
                            statusCode = recorded;
                            if (!string.IsNullOrWhiteSpace(existingState.Error)) errorDetail = existingState.Error;
                            if (!string.IsNullOrWhiteSpace(existingState.ErrorType)) errorName = existingState.ErrorType;
                        }
                        if (existingState != null)
                        {
                            // A rolled-back job stays ROLLED_BACK.
                            if (existingState.Status != ExecutionStatus.ROLLED_BACK) existingState.Status = ExecutionStatus.FAILED;
                            existingState.Error = errorDetail;
                            existingState.ErrorType = errorName;
                            existingState.ErrorCode = statusCode;
                            existingState.StatusCode = statusCode;
                            existingState.ClientHost = clientIp;
                            existingState.Route = epRoute;
                            existingState.Method = epMethod;
                            existingState.DurationMs = sw.Elapsed.TotalMilliseconds;
                            existingState.FinishedAt = DateTime.UtcNow.ToString("o");
                            if (engine.StateStore != null)
                            {
                                await engine.StateStore.SaveStateAsync(existingState);
                            }
                        }
                        else
                        {
                            var failedState = new ExecutionState
                            {
                                JobId = jobId,
                                WorkflowName = wfName,
                                Status = ExecutionStatus.FAILED,
                                Route = epRoute,
                                Method = epMethod,
                                ClientHost = clientIp,
                                DurationMs = sw.Elapsed.TotalMilliseconds,
                                Error = errorDetail,
                                ErrorType = errorName,
                                ErrorCode = statusCode,
                                StatusCode = statusCode,
                                StartedAt = DateTime.UtcNow.ToString("o"),
                                FinishedAt = DateTime.UtcNow.ToString("o"),
                                Data = new Dictionary<string, object>(payload)
                            };
                            if (engine.StateStore != null)
                            {
                                await engine.StateStore.SaveStateAsync(failedState);
                            }
                        }

                        ctx.Response.Headers["X-Job-ID"] = jobId;
                        ctx.Response.Headers["X-Execution-Status"] = "FAILED";
                        if (pipeline != null)
                        {
                            // The middlewares' `after` sees failures too, as in Python: an
                            // audit records the status; a cache keeps only 200s.
                            var after = existingState ?? new ExecutionState { JobId = jobId, WorkflowName = wfName };
                            await pipeline.ProcessPostAsync(ctx, "", statusCode, sw.Elapsed.TotalMilliseconds, after);
                        }
                        var failureBody = new Dictionary<string, object?>
                        {
                            ["error"] = errorName,
                            ["detail"] = errorDetail,
                            ["status_code"] = statusCode,
                            ["details"] = new Dictionary<string, object>(),
                            ["job_id"] = jobId,
                            ["status"] = existingState?.Status == ExecutionStatus.ROLLED_BACK ? "ROLLED_BACK" : "FAILED",
                        };
                        // D34: a compensation failed while the job rolled back.
                        if (existingState?.CompensationFailed() == true) failureBody["compensation_failed"] = true;
                        return Results.Json(failureBody, statusCode: statusCode);
                    }

                    sw.Stop();
                    // A replay leaves the stored job as it was (D32).
                    if (!repeat)
                    {
                        state.ClientHost = clientIp;
                        state.Route = epRoute;
                        state.Method = epMethod;
                        state.DurationMs = sw.Elapsed.TotalMilliseconds;
                        if (engine.StateStore != null)
                        {
                            await engine.StateStore.SaveStateAsync(state);
                        }
                    }

                    ctx.Response.Headers["X-Job-ID"] = state.JobId;
                    ctx.Response.Headers["X-Execution-Status"] = state.Status.ToString();
                    ctx.Response.Headers["X-Execution-Duration-Ms"] = sw.Elapsed.TotalMilliseconds.ToString("F2");

                    // Waiting for a signal (D24): 202, and where to look it up, with the real
                    // output so far (D5).
                    if (state.Status == ExecutionStatus.AWAITING_SIGNAL
                        && await corePipeline.PausedAnswerAsync(bp, state.JobId, state.RouteOutput) is { } paused)
                    {
                        if (pipeline != null)
                        {
                            await pipeline.ProcessPostAsync(ctx, CoreJson.ParseObject(paused.BodyJson ?? "{}"), paused.Status, sw.Elapsed.TotalMilliseconds, state);
                        }
                        return CoreResult(ctx, paused);
                    }

                    // The real output; the stored job is masked (decision D5).
                    var outData = state.RouteOutput ?? PublicData(state.OutputData ?? state.Data);

                    // The code the core answered with: a settle step's own (D29), else the route's.
                    var answerCode = state.StatusCode is int answered and > 0 ? answered : epStatus;

                    // An answer that doesn't fit the route's output_model fails the job, and
                    // the client gets a plain 500 with its ID: never the data, nor the errors,
                    // which quote it (the tutorial's D4), as in Python.
                    // ?raw=1 only for a caller the tooling rule lets in (D47); anyone else
                    // gets the normal answer, checked against the output_model.
                    var raw = (ctx.Request.Query["raw"] == "true" || ctx.Request.Query["raw"] == "1")
                        && ToolingDenied(ctx) == null;
                    if (!raw && answerCode != StatusCodes.Status204NoContent
                        && !string.IsNullOrEmpty(ep.OutputModel) && engine.GetModel(ep.OutputModel) is { } outModel
                        && ModelValidation.Check(outModel, JsonSerializer.SerializeToElement(outData, engine.JsonOptions), engine.JsonOptions, "response").Count > 0)
                    {
                        state.Status = ExecutionStatus.FAILED;
                        state.Error = $"The answer doesn't fit the route's output_model ({ep.OutputModel})";
                        state.ErrorType = "OutputModelError";
                        state.ErrorCode = StatusCodes.Status500InternalServerError;
                        state.StatusCode = StatusCodes.Status500InternalServerError;
                        if (engine.StateStore != null) await engine.StateStore.SaveStateAsync(state);
                        ctx.Response.Headers["X-Execution-Status"] = state.Status.ToString();
                        if (pipeline != null)
                        {
                            await pipeline.ProcessPostAsync(ctx, "", StatusCodes.Status500InternalServerError, sw.Elapsed.TotalMilliseconds, state);
                        }
                        return Results.Json(new Dictionary<string, object> { ["detail"] = "Internal Server Error" }, statusCode: StatusCodes.Status500InternalServerError);
                    }

                    if (pipeline != null)
                    {
                        await pipeline.ProcessPostAsync(ctx, outData, answerCode, sw.Elapsed.TotalMilliseconds, state);
                    }

                    // A 204 has no body, raw or not.
                    if (answerCode == StatusCodes.Status204NoContent)
                    {
                        return Results.StatusCode(StatusCodes.Status204NoContent);
                    }

                    if (raw)
                    {
                        return Results.Json(new
                        {
                            job_id = state.JobId,
                            workflow_name = state.WorkflowName,
                            route = epRoute,
                            method = epMethod,
                            status = state.Status.ToString(),
                            data = PublicData(state.Data),
                            traces = PublicTraces(state.Traces)
                        }, statusCode: answerCode);
                    }

                    return Results.Json(outData, statusCode: answerCode);

                };
                if (fileRoute != null)
                {
                    var takesFiles = handler;
                    handler = async (HttpContext ctx) =>
                    {
                        try
                        {
                            return await takesFiles(ctx);
                        }
                        finally
                        {
                            await DiscardUnkept(ctx);
                        }
                    };
                }

                switch (epMethod)
                {
                    case "GET":
                        endpoints.MapGet(epRoute, handler).WithTags(epTags).WithSummary(ep.Summary ?? $"{epMethod} {epRoute}");
                        break;
                    case "POST":
                        endpoints.MapPost(epRoute, handler).WithTags(epTags).WithSummary(ep.Summary ?? $"{epMethod} {epRoute}");
                        break;
                    case "PUT":
                        endpoints.MapPut(epRoute, handler).WithTags(epTags).WithSummary(ep.Summary ?? $"{epMethod} {epRoute}");
                        break;
                    case "DELETE":
                        endpoints.MapDelete(epRoute, handler).WithTags(epTags).WithSummary(ep.Summary ?? $"{epMethod} {epRoute}");
                        break;
                    case "PATCH":
                        endpoints.MapPatch(epRoute, handler).WithTags(epTags).WithSummary(ep.Summary ?? $"{epMethod} {epRoute}");
                        break;
                    default:
                        endpoints.MapMethods(epRoute, new[] { epMethod }, handler).WithTags(epTags);
                        break;
                }
            }
        }

        return endpoints;
    }

    public static IEndpointRouteBuilder MapLiveEndpoints(
        this IEndpointRouteBuilder endpoints,
        OctopusLiveEngine engine
    )
    {
        engine.CheckRouteModels();
        // The app's JSON options (ConfigureHttpJsonOptions), for the objects activities
        // return and the models' names in the docs, unless the engine's options set them.
        engine.UseAppJsonOptions(endpoints.ServiceProvider
            .GetService<Microsoft.Extensions.Options.IOptions<Microsoft.AspNetCore.Http.Json.JsonOptions>>()?.Value.SerializerOptions);
        // With those options: a model System.Text.Json can't build stops the app here, not
        // an answer after its steps have run (the tutorial's D21).
        engine.CheckRouteModelsCanBeRead();
        engine.StartEmbeddedCoreWorker();
        return MapOctopusLiveEndpoints(endpoints, engine);
    }


    private static object? UnwrapJsonElement(object? obj)
    {
        if (obj is JsonElement elem)
        {
            switch (elem.ValueKind)
            {
                case JsonValueKind.String:
                    return elem.GetString();
                case JsonValueKind.Number:
                    if (elem.TryGetInt64(out var l)) return l;
                    if (elem.TryGetDouble(out var d)) return d;
                    return elem.GetRawText();
                case JsonValueKind.True:
                    return true;
                case JsonValueKind.False:
                    return false;
                case JsonValueKind.Null:
                case JsonValueKind.Undefined:
                    return null;
                case JsonValueKind.Object:
                    var dict = new Dictionary<string, object>(StringComparer.OrdinalIgnoreCase);
                    foreach (var prop in elem.EnumerateObject())
                    {
                        dict[prop.Name] = UnwrapJsonElement(prop.Value)!;
                    }
                    return dict;
                case JsonValueKind.Array:
                    var list = new List<object>();
                    foreach (var item in elem.EnumerateArray())
                    {
                        list.Add(UnwrapJsonElement(item)!);
                    }
                    return list;
            }
        }
        return obj;
    }

    private static Dictionary<string, object> GenerateOpenApiSchemaFromType(
        Type type,
        Dictionary<string, object> registeredSchemas,
        IReadOnlyDictionary<string, Type>? modelRegistry,
        JsonNamingPolicy? naming
    )
    {
        if (type == typeof(string)) return new Dictionary<string, object> { ["type"] = "string" };
        if (type == typeof(int) || type == typeof(long) || type == typeof(short) || type == typeof(byte)) return new Dictionary<string, object> { ["type"] = "integer" };
        if (type == typeof(double) || type == typeof(float) || type == typeof(decimal)) return new Dictionary<string, object> { ["type"] = "number", ["format"] = "double" };
        if (type == typeof(bool)) return new Dictionary<string, object> { ["type"] = "boolean" };

        if (typeof(System.Collections.IEnumerable).IsAssignableFrom(type) && type != typeof(string))
        {
            Type itemType = typeof(string);
            if (type.IsGenericType)
            {
                itemType = type.GetGenericArguments()[0];
            }
            else if (type.IsArray)
            {
                itemType = type.GetElementType() ?? typeof(string);
            }

            if (itemType != typeof(string) && itemType != typeof(int) && itemType != typeof(double) && itemType != typeof(bool) && itemType != typeof(object))
            {
                var itemTypeName = itemType.Name;
                if (!registeredSchemas.ContainsKey(itemTypeName))
                {
                    registeredSchemas[itemTypeName] = new Dictionary<string, object>();
                    registeredSchemas[itemTypeName] = GenerateOpenApiSchemaFromType(itemType, registeredSchemas, modelRegistry, naming);
                }
                return new Dictionary<string, object>
                {
                    ["type"] = "array",
                    ["items"] = new Dictionary<string, object> { ["$ref"] = $"#/components/schemas/{itemTypeName}" }
                };
            }

            var itemSimpleType = itemType == typeof(int) || itemType == typeof(long) ? "integer"
                : (itemType == typeof(double) || itemType == typeof(float) || itemType == typeof(decimal) ? "number"
                : (itemType == typeof(bool) ? "boolean" : "string"));

            return new Dictionary<string, object>
            {
                ["type"] = "array",
                ["items"] = new Dictionary<string, object> { ["type"] = itemSimpleType }
            };
        }

        var properties = new Dictionary<string, object>();
        var props = type.GetProperties(System.Reflection.BindingFlags.Public | System.Reflection.BindingFlags.Instance);
        foreach (var p in props)
        {
            var pName = p.Name;
            var jsonProp = p.GetCustomAttributes(typeof(System.Text.Json.Serialization.JsonPropertyNameAttribute), true).FirstOrDefault() as System.Text.Json.Serialization.JsonPropertyNameAttribute;
            if (jsonProp != null && !string.IsNullOrEmpty(jsonProp.Name))
            {
                pName = jsonProp.Name;
            }
            else
            {
                // The app's JSON names (D2), as its answers spell them.
                pName = naming?.ConvertName(pName) ?? pName;
            }

            var pType = Nullable.GetUnderlyingType(p.PropertyType) ?? p.PropertyType;
            Dictionary<string, object> propSchema;

            if (pType == typeof(string)) propSchema = new Dictionary<string, object> { ["type"] = "string" };
            else if (pType == typeof(int) || pType == typeof(long) || pType == typeof(short) || pType == typeof(byte)) propSchema = new Dictionary<string, object> { ["type"] = "integer" };
            else if (pType == typeof(double) || pType == typeof(float) || pType == typeof(decimal)) propSchema = new Dictionary<string, object> { ["type"] = "number", ["format"] = "double" };
            else if (pType == typeof(bool)) propSchema = new Dictionary<string, object> { ["type"] = "boolean" };
            else if (typeof(System.Collections.IEnumerable).IsAssignableFrom(pType))
            {
                Type itemType = typeof(string);
                if (pType.IsGenericType) itemType = pType.GetGenericArguments()[0];
                else if (pType.IsArray) itemType = pType.GetElementType() ?? typeof(string);

                if (itemType != typeof(string) && itemType != typeof(int) && itemType != typeof(double) && itemType != typeof(bool) && itemType != typeof(object))
                {
                    var itemTypeName = itemType.Name;
                    if (!registeredSchemas.ContainsKey(itemTypeName))
                    {
                        registeredSchemas[itemTypeName] = new Dictionary<string, object>();
                        registeredSchemas[itemTypeName] = GenerateOpenApiSchemaFromType(itemType, registeredSchemas, modelRegistry, naming);
                    }
                    propSchema = new Dictionary<string, object>
                    {
                        ["type"] = "array",
                        ["items"] = new Dictionary<string, object> { ["$ref"] = $"#/components/schemas/{itemTypeName}" }
                    };
                }
                else
                {
                    var itemSimpleType = itemType == typeof(int) || itemType == typeof(long) ? "integer"
                        : (itemType == typeof(double) || itemType == typeof(float) || itemType == typeof(decimal) ? "number"
                        : (itemType == typeof(bool) ? "boolean" : "string"));
                    propSchema = new Dictionary<string, object>
                    {
                        ["type"] = "array",
                        ["items"] = new Dictionary<string, object> { ["type"] = itemSimpleType }
                    };
                }
            }
            else
            {
                var complexTypeName = pType.Name;
                if (!registeredSchemas.ContainsKey(complexTypeName))
                {
                    registeredSchemas[complexTypeName] = new Dictionary<string, object>();
                    registeredSchemas[complexTypeName] = GenerateOpenApiSchemaFromType(pType, registeredSchemas, modelRegistry, naming);
                }
                propSchema = new Dictionary<string, object> { ["$ref"] = $"#/components/schemas/{complexTypeName}" };
            }

            // The property's DataAnnotations, as JSON Schema (the tutorial's D23); a $ref
            // can't carry them beside it.
            if (!propSchema.ContainsKey("$ref")) AddRules(propSchema, p);
            properties[pName] = propSchema;
        }

        // Also check public fields
        var fields = type.GetFields(System.Reflection.BindingFlags.Public | System.Reflection.BindingFlags.Instance);
        foreach (var f in fields)
        {
            var fName = f.Name;
            var jsonProp = f.GetCustomAttributes(typeof(System.Text.Json.Serialization.JsonPropertyNameAttribute), true).FirstOrDefault() as System.Text.Json.Serialization.JsonPropertyNameAttribute;
            if (jsonProp != null && !string.IsNullOrEmpty(jsonProp.Name))
            {
                fName = jsonProp.Name;
            }
            else
            {
                fName = char.ToLowerInvariant(fName[0]) + fName.Substring(1);
            }

            if (properties.ContainsKey(fName)) continue;

            var fType = f.FieldType;
            Dictionary<string, object> fieldSchema;

            if (fType == typeof(string)) fieldSchema = new Dictionary<string, object> { ["type"] = "string" };
            else if (fType == typeof(int) || fType == typeof(long) || fType == typeof(short) || fType == typeof(byte)) fieldSchema = new Dictionary<string, object> { ["type"] = "integer" };
            else if (fType == typeof(double) || fType == typeof(float) || fType == typeof(decimal)) fieldSchema = new Dictionary<string, object> { ["type"] = "number", ["format"] = "double" };
            else if (fType == typeof(bool)) fieldSchema = new Dictionary<string, object> { ["type"] = "boolean" };
            else
            {
                var complexTypeName = fType.Name;
                if (!registeredSchemas.ContainsKey(complexTypeName))
                {
                    registeredSchemas[complexTypeName] = new Dictionary<string, object>();
                    registeredSchemas[complexTypeName] = GenerateOpenApiSchemaFromType(fType, registeredSchemas, modelRegistry, naming);
                }
                fieldSchema = new Dictionary<string, object> { ["$ref"] = $"#/components/schemas/{complexTypeName}" };
            }

            properties[fName] = fieldSchema;
        }

        var schema = new Dictionary<string, object>
        {
            ["type"] = "object",
            ["properties"] = properties
        };
        // What the model can't be read without: a constructor parameter without a
        // default, a `required` member, [JsonRequired] or [Required] (the tutorial's D23).
        var required = ModelValidation.RequiredNames(type, naming).Where(properties.ContainsKey).ToList();
        if (required.Count > 0) schema["required"] = required;
        return schema;
    }

    // [Range], [MinLength], [MaxLength], [StringLength], [Length], [RegularExpression] and
    // [AllowedValues] as JSON Schema: a collection's lengths are minItems and maxItems.
    private static void AddRules(Dictionary<string, object> schema, System.Reflection.PropertyInfo p)
    {
        var isArray = schema.TryGetValue("type", out var t) && (string)t == "array";
        var (minKey, maxKey) = isArray ? ("minItems", "maxItems") : ("minLength", "maxLength");
        foreach (var attr in p.GetCustomAttributes(typeof(System.ComponentModel.DataAnnotations.ValidationAttribute), true))
        {
            switch (attr)
            {
                case System.ComponentModel.DataAnnotations.RangeAttribute range:
                    if (Number(range.Minimum) is { } min) schema[range.MinimumIsExclusive ? "exclusiveMinimum" : "minimum"] = min;
                    if (Number(range.Maximum) is { } max) schema[range.MaximumIsExclusive ? "exclusiveMaximum" : "maximum"] = max;
                    break;
                case System.ComponentModel.DataAnnotations.MinLengthAttribute minLength:
                    schema[minKey] = minLength.Length;
                    break;
                case System.ComponentModel.DataAnnotations.MaxLengthAttribute maxLength when maxLength.Length > 0:
                    schema[maxKey] = maxLength.Length;
                    break;
                case System.ComponentModel.DataAnnotations.StringLengthAttribute length:
                    if (length.MinimumLength > 0) schema["minLength"] = length.MinimumLength;
                    schema["maxLength"] = length.MaximumLength;
                    break;
                case System.ComponentModel.DataAnnotations.LengthAttribute length:
                    schema[minKey] = length.MinimumLength;
                    schema[maxKey] = length.MaximumLength;
                    break;
                case System.ComponentModel.DataAnnotations.RegularExpressionAttribute regex:
                    schema["pattern"] = regex.Pattern;
                    break;
                case System.ComponentModel.DataAnnotations.AllowedValuesAttribute allowed:
                    schema["enum"] = allowed.Values.Where(v => v != null).ToList()!;
                    break;
            }
        }
    }

    // A [Range] bound as a JSON number; null for one that doesn't read as a number.
    private static object? Number(object? bound) => bound switch
    {
        int i => i,
        long l => l,
        double d when !double.IsInfinity(d) && !double.IsNaN(d) => d,
        string text when double.TryParse(text, System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out var d) => d,
        _ => null,
    };
}
