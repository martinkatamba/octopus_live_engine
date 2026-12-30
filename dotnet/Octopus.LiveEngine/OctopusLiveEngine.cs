using System.Text.Json;
using Microsoft.AspNetCore.Routing;
using Octopus.LiveEngine.Adapters.Inbound;
using Octopus.LiveEngine.Adapters.Outbound;
using Octopus.LiveEngine.Core;
using Octopus.LiveEngine.Domain.Models;
using Octopus.LiveEngine.Domain.Ports;
using Octopus.LiveEngine.Domain.Services;

namespace Octopus.LiveEngine;

/// <summary>
/// Runs YAML workflow blueprints on the shared Rust core (octopus-ffi), whose library
/// the package carries for each platform, behind ASP.NET Core routes.
/// </summary>
public class OctopusLiveEngine : IAsyncDisposable, IDisposable
{
    public YamlBlueprintRepository BlueprintRepo { get; }
    public CallableActivityExecutor ActivityExecutor { get; }

    /// <summary>
    /// The core's jobs: in memory, in a blueprint's <c>persistence:</c> store, or in the
    /// store given to <see cref="SetStateStore"/>.
    /// </summary>
    public IStateStore StateStore { get; private set; }

    /// <summary>Runs a code-registered middleware's <c>mode: async</c> activities.</summary>
    public IAsyncActivityDispatcher AsyncDispatcher { get; } = new InMemoryAsyncActivityDispatcher();

    private string? _apiKey;

    /// <summary>
    /// The key the engine's routes require, in the X-API-Key header (or ?api_key=, with
    /// <see cref="EngineOptions.AllowApiKeyInQuery"/>); none means they are open.
    /// Set it before the engine starts (running a workflow or mounting the routes), or in the constructor.
    /// </summary>
    public string? ApiKey
    {
        get => _apiKey;
        set
        {
            if (value != _core.ApiKey)
            {
                if (_started)
                {
                    throw new NotSupportedException(
                        "The API key can't change once the engine has started; set it in the constructor: new OctopusLiveEngine(apiKey)");
                }
                // The core takes its key when it is made: make a new one.
                _core.Dispose();
                StartCore(value);
                _core.SyncAll();
            }
            _apiKey = value;
        }
    }

    /// <summary>How the routes are served (tooling access, trusted proxies, the key in the URL). Set them in the constructor.</summary>
    public EngineOptions Options { get; }
    private readonly Dictionary<string, Type> _models = new();
    public Dictionary<string, CustomMiddlewareFactory> CustomMiddlewares { get; } = new(StringComparer.OrdinalIgnoreCase);
    private bool _embeddedWorkerEnabled = true;
    private CorePipelineManager _core;

    // The store given to SetStateStore; blueprints' persistence: stores don't replace it.
    private IStateStore? _hostStore;

    // Set once a workflow runs, the routes are mounted or the visualizer draws: from
    // then on the core's API key can't change.
    private bool _started;

    /// <summary>
    /// Loads the core's library, from the package's <c>runtimes/{rid}/native</c> (or the
    /// path in <c>OCTOPUS_CORE_LIB</c>), and throws when it can't.
    /// <paramref name="options"/> sets how the routes are served; by default the
    /// tooling routes are for this machine only.
    /// </summary>
    public OctopusLiveEngine(string? apiKey = null, EngineOptions? options = null)
    {
        Options = options ?? new EngineOptions();
        BlueprintRepo = new YamlBlueprintRepository();
        ActivityExecutor = new CallableActivityExecutor();
        _apiKey = apiKey;

        if (!CoreEngine.IsAvailable(out var reason))
        {
            throw new InvalidOperationException($"OCTOPUS runs its workflows on the core, but {reason}");
        }
        StartCore(apiKey);
    }

    [System.Diagnostics.CodeAnalysis.MemberNotNull(nameof(_core), nameof(StateStore))]
    private void StartCore(string? apiKey)
    {
        _core = new CorePipelineManager(BlueprintRepo, ActivityExecutor, apiKey, Options);
        if (_hostStore != null) _core.Core.SetHostStateStore(_hostStore);
        // A new core (the API key changed) learns the middleware registered as auth.
        foreach (var (name, credential) in _authMiddlewares) _core.Core.RegisterAuthMiddleware(name, credential);
        _core.Core.ValueOptions = () => JsonOptions;
        StateStore = new CoreStateStore(_core);
    }

    private JsonSerializerOptions? _appJsonOptions;
    private static readonly JsonSerializerOptions WebJson = new(JsonSerializerDefaults.Web);

    /// <summary>
    /// How the engine writes the app's objects (D2): <see cref="EngineOptions.JsonSerializerOptions"/>,
    /// else the app's JSON options, else the web defaults (camelCase).
    /// </summary>
    public JsonSerializerOptions JsonOptions => Options.JsonSerializerOptions ?? _appJsonOptions ?? WebJson;

    /// <summary>
    /// Sets a value the core reads as the environment variable <paramref name="name"/>
    /// (<c>OCTOPUS_JWT_SECRET</c>, <c>OCTOPUS_API_KEYS</c>, a webhook wait's
    /// <c>secret_env</c>, ...), over the process's own; null forgets it (the tutorial's
    /// D13). On Linux and macOS <c>Environment.SetEnvironmentVariable</c> changes only
    /// .NET's copy, which the core never sees. The value is the process's, as an
    /// environment variable is; <see cref="EngineOptions.Environment"/> sets them when an
    /// engine is made. The auth middlewares read <c>OCTOPUS_JWT_SECRET</c> and
    /// <c>OCTOPUS_API_KEYS</c> when a blueprint loads; a webhook's secret is read on each
    /// request, so a rotated one applies at once.
    /// </summary>
    public static void SetCoreEnvironmentVariable(string name, string? value) =>
        CoreEngine.SetEnvironmentVariable(name, value);

    /// <summary>The app's JSON options, taken when the routes are mounted.</summary>
    internal void UseAppJsonOptions(JsonSerializerOptions? options) => _appJsonOptions = options;

    /// <summary>What runs the workflows: the core's pipeline.</summary>
    public IEndpointWorkflowUseCase Workflows
    {
        get
        {
            _started = true;
            return _core;
        }
    }

    /// <summary>
    /// Keeps the jobs in <paramref name="store"/>; null goes back to memory. A blueprint's
    /// <c>persistence:</c> store then doesn't replace it (its Temporal settings still apply).
    /// The core calls the store from its own threads, and <see cref="StateStore"/> stays
    /// the core's view of the jobs.
    /// </summary>
    public void SetStateStore(IStateStore? store)
    {
        _hostStore = store;
        _core.Core.SetHostStateStore(store);
    }

    /// <summary>
    /// Whether mounting the routes starts the core's Temporal worker for the blueprints'
    /// <c>mode: hybrid</c> async steps (on by default). Off, call <see cref="StartWorkerAsync"/>.
    /// </summary>
    public void EnableEmbeddedWorker(bool enabled = true)
    {
        _embeddedWorkerEnabled = enabled;
    }

    public void RegisterCustomMiddleware(string name, CustomMiddlewareFactory factory)
    {
        CustomMiddlewares[name] = factory;
        Interlocked.Increment(ref _customRevision);
    }

    // Middleware registered as auth (D30), kept to tell a new core.
    private readonly Dictionary<string, string?> _authMiddlewares = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>
    /// <see cref="RegisterCustomMiddleware(string, CustomMiddlewareFactory)"/>, and with
    /// <paramref name="auth"/> counts it as authenticating callers (D30). Under a blueprint's
    /// <c>auth: any</c> it then takes part in the engine's check that someone authenticated:
    /// it lets a request without its credential on, and records the caller it accepts in
    /// <c>HttpContext.Items["auth"]</c> (and <c>"client_id"</c> for an application or
    /// <c>"user_id"</c> for a person, and <c>"roles"</c>, a list of names, for the role
    /// check: D31). <paramref name="credential"/> is what a caller sends it, for the
    /// refusal ("a session cookie").
    /// </summary>
    public void RegisterCustomMiddleware(string name, CustomMiddlewareFactory factory, bool auth, string? credential = null)
    {
        CustomMiddlewares[name] = factory;
        Interlocked.Increment(ref _customRevision);
        if (auth)
        {
            _authMiddlewares[name.Trim()] = credential;
            _core.Core.RegisterAuthMiddleware(name.Trim(), credential);
        }
    }

    // The engine's middleware: every blueprint's, for every route (D46). Rebuilt when the
    // core's chain changes (a blueprint registered) or middleware is registered in code.
    private readonly object _pipelineLock = new();
    private MiddlewarePipeline? _enginePipeline;
    private (CorePipelineManager Core, int Chain, int Custom) _enginePipelineFor;
    private int _customRevision;

    /// <summary>
    /// The middleware every blueprint declares, in one chain for every route the engine
    /// serves (D46): each runs where its <c>includes</c> and <c>excludes</c> say, whichever
    /// workflow the route belongs to. Two blueprints that declare the same middleware with
    /// different settings both apply, each to its own paths; an exact repeat runs once.
    /// </summary>
    public MiddlewarePipeline BuildEngineMiddlewarePipeline()
    {
        lock (_pipelineLock)
        {
            _core.SyncAll();
            var key = (_core, _core.ChainVersion, _customRevision);
            if (_enginePipeline != null && _enginePipelineFor == key) return _enginePipeline;

            var pipeline = new MiddlewarePipeline();
            var blueprints = BlueprintRepo.ListBlueprintsAsync().GetAwaiter().GetResult()
                .ToDictionary(b => b.WorkflowName);
            var links = _core.Core.MiddlewareChain();
            for (var i = 0; i < links.Count; i++)
            {
                var (name, builtIn, workflow, entry) = links[i];
                MiddlewareConfig? cfg = workflow != null && blueprints.TryGetValue(workflow, out var bp)
                    && bp.Middlewares != null && entry >= 0 && entry < bp.Middlewares.Count
                        ? bp.Middlewares[entry]
                        : null;
                IOctopusMiddleware? mw = null;
                // A name registered in code wins over a built-in's; a built-in is the core's (D11).
                if (cfg != null && CustomMiddlewares.ContainsKey(name.Trim()))
                {
                    mw = MiddlewareFactory.BuildMiddlewareFromConfig(cfg, ActivityExecutor, CustomMiddlewares, AsyncDispatcher);
                }
                else if (builtIn)
                {
                    mw = new CoreMiddleware(name, i, _core);
                }
                else if (cfg != null)
                {
                    mw = MiddlewareFactory.BuildMiddlewareFromConfig(cfg, ActivityExecutor, CustomMiddlewares, AsyncDispatcher);
                }
                if (mw != null) pipeline.AddMiddleware(mw);
            }
            _enginePipeline = pipeline;
            _enginePipelineFor = key;
            return pipeline;
        }
    }

    /// <summary>
    /// The middleware <paramref name="blueprint"/> declares, on its own. The routes run
    /// <see cref="BuildEngineMiddlewarePipeline"/>, every blueprint's (D46).
    /// </summary>
    public MiddlewarePipeline BuildMiddlewarePipeline(WorkflowBlueprint blueprint)
    {
        var pipeline = new MiddlewarePipeline();
        var authCheck = blueprint.Middlewares is { Count: > 0 } ? _core.AuthCheck(blueprint) : null;
        if (blueprint.Middlewares != null)
        {
            for (var i = 0; i < blueprint.Middlewares.Count; i++)
            {
                var mwCfg = blueprint.Middlewares[i];
                // A built-in is the core's (D11); a middleware registered in code, or one
                // the core lacks, runs here.
                var mw = !CustomMiddlewares.ContainsKey((mwCfg.Name ?? "").Trim())
                    ? _core.BuiltInMiddleware(blueprint, i)
                    : null;
                mw ??= MiddlewareFactory.BuildMiddlewareFromConfig(mwCfg, ActivityExecutor, CustomMiddlewares, AsyncDispatcher);
                if (mw != null)
                {
                    pipeline.AddMiddleware(mw);
                }
                // Under auth: any, the core's check that someone authenticated follows the
                // last auth middleware (D30).
                if (authCheck is { } check && check.After == i)
                {
                    pipeline.AddMiddleware(check.Check);
                }
            }
        }
        return pipeline;
    }

    public void RegisterModel<T>(string name)
    {
        _models[name] = typeof(T);
    }

    public Type? GetModel(string name) => _models.TryGetValue(name, out var t) ? t : null;

    /// <summary>
    /// Throws when a declared route's <c>input_model</c> or <c>output_model</c> names no model
    /// registered with <see cref="RegisterModel{T}"/>, naming the blueprint, the route and the
    /// model. Mounting the routes checks it: a misspelt name used to go unnoticed, with a
    /// made-up schema in the API docs.
    /// </summary>
    public void CheckRouteModels()
    {
        foreach (var bp in BlueprintRepo.ListBlueprintsAsync().GetAwaiter().GetResult())
        {
            foreach (var ep in bp.Api ?? new List<ApiEndpointConfig>())
            {
                foreach (var (key, name) in new[] { ("input_model", ep.InputModel), ("output_model", ep.OutputModel) })
                {
                    if (string.IsNullOrWhiteSpace(name) || _models.ContainsKey(name)) continue;
                    throw new InvalidOperationException(
                        $"blueprint '{bp.WorkflowName}', route {ep.Method?.ToUpperInvariant()} {ep.Route}: {key} '{name}' " +
                        $"is not registered; register it with engine.RegisterModel<T>(\"{name}\") before mounting the routes");
                }
            }
        }
    }

    /// <summary>
    /// Throws when a declared route's <c>input_model</c> or <c>output_model</c> is a type
    /// System.Text.Json can't read with the engine's JSON options (a constructor parameter
    /// no property matches, say), naming the blueprint, the route, the model and why. The
    /// routes check a body and an answer by reading them as the model, so no answer could
    /// fit; mounting the routes checks it (the tutorial's D21).
    /// </summary>
    public void CheckRouteModelsCanBeRead()
    {
        foreach (var bp in BlueprintRepo.ListBlueprintsAsync().GetAwaiter().GetResult())
        {
            foreach (var ep in bp.Api ?? new List<ApiEndpointConfig>())
            {
                foreach (var (key, name) in new[] { ("input_model", ep.InputModel), ("output_model", ep.OutputModel) })
                {
                    if (string.IsNullOrWhiteSpace(name) || !_models.TryGetValue(name, out var type)) continue;
                    if (ModelValidation.CantRead(type, JsonOptions) is not { } why) continue;
                    throw new InvalidOperationException(
                        $"blueprint '{bp.WorkflowName}', route {ep.Method?.ToUpperInvariant()} {ep.Route}: {key} '{name}' " +
                        $"({type.Name}) can't be read with System.Text.Json: {why}");
                }
            }
        }
    }

    public IReadOnlyDictionary<string, Type> GetModelRegistry() => _models;

    public void RegisterActivity(string name, ActivityHandlerFunc handler)
    {
        ActivityExecutor.RegisterActivity(name, handler);
    }

    public void RegisterActivity(string name, Func<Dictionary<string, object>, Dictionary<string, object>> syncHandler)
    {
        ActivityExecutor.RegisterActivity(name, (input, _) => Task.FromResult(syncHandler(input)));
    }

    public async Task RegisterBlueprintAsync(WorkflowBlueprint blueprint, CancellationToken cancellationToken = default)
    {
        await BlueprintRepo.SaveBlueprintAsync(blueprint, cancellationToken);
        _core.SyncBlueprint(blueprint);
    }

    public void LoadBlueprintsFromDirectory(string directoryPath)
    {
        BlueprintRepo.LoadFromDirectory(directoryPath);
        _core.SyncAll();
    }

    public void LoadBlueprintFile(string filePath)
    {
        BlueprintRepo.LoadFromFile(filePath);
        _core.SyncAll();
    }

    /// <summary>
    /// Starts the core's Temporal worker for the blueprints' <c>mode: hybrid</c> async steps,
    /// when a blueprint configures Temporal and the core was built with it (D13). It runs
    /// the activities registered with <see cref="RegisterActivity(string, ActivityHandlerFunc)"/>.
    /// </summary>
    public async Task StartWorkerAsync(CancellationToken cancellationToken = default)
    {
        // The core starts a worker only for a blueprint that uses Temporal: give it the blueprints first.
        _started = true;
        _core.SyncAll();
        await Task.Run(_core.Core.StartWorker, cancellationToken);
    }

    public Task StopWorkerAsync()
    {
        _core.Core.StopWorker();
        return Task.CompletedTask;
    }

    public Task<ExecutionState> ExecuteSyncAsync(string workflowName, Dictionary<string, object> payload, CancellationToken cancellationToken = default)
    {
        return Workflows.ExecuteSyncAsync(workflowName, payload, cancellationToken);
    }

    public Task<ExecutionState> ExecuteEndpointSyncAsync(
        string workflowName,
        ApiEndpointConfig? endpoint,
        string? route,
        string? method,
        Dictionary<string, object> payload,
        CancellationToken cancellationToken = default
    )
    {
        return Workflows.ExecuteEndpointSyncAsync(workflowName, endpoint, route, method, payload, cancellationToken);
    }

    public Task<ExecutionState> InitiateAsync(string workflowName, Dictionary<string, object> payload, CancellationToken cancellationToken = default)
    {
        return Workflows.InitiateAsync(workflowName, payload, cancellationToken);
    }

    /// <summary>As <see cref="InitiateAsync"/>, recording the request's route and method on
    /// the job, as <c>POST /initiate</c> does.</summary>
    public Task<ExecutionState> InitiateFromAsync(string workflowName, string? route, string? method, Dictionary<string, object> payload, CancellationToken cancellationToken = default)
    {
        return Workflows.InitiateFromAsync(workflowName, route, method, payload, cancellationToken);
    }

    /// <summary>
    /// Sends a job waiting on <c>await_signal</c> the signal <paramref name="name"/> and
    /// resumes it, as code would: no HTTP and no access check (D24). The job's data gets
    /// <c>signal: {name, data, by}</c>. Returns the job's state once it has run on to its
    /// next wait or its end. A job that isn't waiting, or waits for another signal, throws
    /// an <see cref="OctopusWorkflowException"/>; a failed resume throws as
    /// <see cref="ExecuteSyncAsync"/> does.
    /// </summary>
    public Task<ExecutionState> SignalAsync(
        string jobId,
        string name,
        Dictionary<string, object>? data = null,
        Dictionary<string, object>? by = null,
        CancellationToken cancellationToken = default
    )
    {
        _started = true;
        return _core.SignalAsync(jobId, name, data, by, cancellationToken);
    }

    /// <summary>
    /// The visualizer's graph of a workflow, as <c>GET .../diagram/x6</c> answers it; null
    /// when the core has no such workflow. With no job, route or method named, it draws
    /// the first declared route that has steps.
    /// </summary>
    public async Task<Dictionary<string, object>?> CompileX6DiagramAsync(
        string workflowName,
        string? jobId = null,
        string? route = null,
        string? method = null,
        CancellationToken cancellationToken = default
    )
    {
        _started = true;
        var graph = await _core.DiagramAsync(workflowName, jobId, route, method);
        return graph == null ? null : CoreJson.ParseObject(graph);
    }

    public void MountRoutes(IEndpointRouteBuilder endpoints)
    {
        endpoints.MapLiveEndpoints(this);
    }

    /// <summary>
    /// When the routes are mounted: the core's embedded Temporal worker. The core starts one
    /// only for a blueprint that uses Temporal, and a Temporal that can't be reached leaves
    /// the async steps running in-process (as in the Python SDK), so it doesn't stop the routes.
    /// </summary>
    internal void StartEmbeddedCoreWorker()
    {
        if (!_embeddedWorkerEnabled) return;
        try
        {
            _core.SyncAll();
            _core.Core.StartWorker();
        }
        catch (Exception ex)
        {
            Console.Error.WriteLine($"octopus: Temporal worker not started: {ex.Message}");
        }
    }

    /// <summary>The core's pipeline, for the routes.</summary>
    internal CorePipelineManager Core => _core;

    public void Dispose()
    {
        _core.Core.StopWorker();
        _core.Dispose();
    }

    public ValueTask DisposeAsync()
    {
        Dispose();
        return ValueTask.CompletedTask;
    }
}
