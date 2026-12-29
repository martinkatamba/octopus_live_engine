using System.Net;
using System.Runtime.CompilerServices;
using System.Threading.Channels;
using Octopus.LiveEngine.Adapters.Outbound;
using Octopus.LiveEngine.Domain.Models;
using Octopus.LiveEngine.Domain.Ports;
using Octopus.LiveEngine.Domain.Services;
using Microsoft.AspNetCore.Http;
using YamlDotNet.Serialization;
using YamlDotNet.Serialization.NamingConventions;

namespace Octopus.LiveEngine.Core;

/// <summary>The workflows, and running a declared <c>api:</c> endpoint.</summary>
public interface IEndpointWorkflowUseCase : ILiveWorkflowUseCase
{
    Task<ExecutionState> ExecuteEndpointSyncAsync(
        string workflowName, ApiEndpointConfig? endpoint, string? route, string? method,
        Dictionary<string, object> payload, CancellationToken cancellationToken = default);

    /// <summary>Starts the workflow in the background, recording where the request came
    /// from (<c>POST /initiate</c>'s path and method) on the job, as a declared route's
    /// job records its own.</summary>
    Task<ExecutionState> InitiateFromAsync(
        string workflowName, string? route, string? method,
        Dictionary<string, object> payload, CancellationToken cancellationToken = default) =>
        InitiateAsync(workflowName, payload, cancellationToken);
}

/// <summary>The workflows run on the core.</summary>
public sealed class CorePipelineManager : IEndpointWorkflowUseCase, IDisposable
{
    private static readonly string[] FinalEvents = { "workflow_completed", "workflow_failed", "workflow_rolled_back" };

    // No anchors: the core's YAML reader has none, and the repository shares one step
    // list between `steps` and the first endpoint, which YamlDotNet would alias.
    private static readonly Lazy<ISerializer> Yaml = new(() => new SerializerBuilder()
        .DisableAliases()
        .WithNamingConvention(UnderscoredNamingConvention.Instance)
        .ConfigureDefaultValuesHandling(DefaultValuesHandling.OmitNull | DefaultValuesHandling.OmitEmptyCollections)
        .Build());

    // Every engine in the process shares the serializer, and YamlDotNet's isn't
    // thread-safe: two engines registering blueprints at once corrupted its
    // cache ("Operations that change non-concurrent collections must have
    // exclusive access"). Blueprints are registered rarely, so one lock does.
    private static readonly object YamlLock = new();

    private static string ToYaml(WorkflowBlueprint bp)
    {
        lock (YamlLock) return Yaml.Value.Serialize(bp);
    }

    private readonly YamlBlueprintRepository _blueprints;
    private readonly Dictionary<string, WorkflowBlueprint> _registered = new();
    private readonly object _lock = new();

    internal CoreEngine Core { get; }

    /// <summary>Changes whenever a blueprint is registered with the core, which rebuilds its middleware chain.</summary>
    internal int ChainVersion { get; private set; }

    internal string? ApiKey { get; }

    internal CorePipelineManager(YamlBlueprintRepository blueprints, IActivityExecutor activities, string? apiKey, EngineOptions options)
    {
        _blueprints = blueprints;
        ApiKey = apiKey;
        Core = new CoreEngine(activities, new Dictionary<string, object>
        {
            ["api_key"] = apiKey ?? "",
            ["options"] = new Dictionary<string, object>
            {
                // The routes choose job IDs (X-Job-ID, the payload's job_id, or a new one).
                ["allow_client_job_ids"] = true,
                // ?api_key= counts only when the host opts in (D28).
                ["allow_api_key_in_query"] = options.AllowApiKeyInQuery,
                ["trusted_proxies"] = options.TrustedProxies.ToList(),
                ["tooling"] = options.ToolingName,
            },
        });
        // Secrets and settings set in code (the tutorial's D13): the core reads them as
        // its environment variables, which .NET's own environment doesn't reach.
        foreach (var (name, value) in options.CoreEnvironment()) CoreEngine.SetEnvironmentVariable(name, value);
        // The job store's file set in code (the tutorial's D17), over the blueprints'.
        if (!string.IsNullOrEmpty(options.StorePath))
        {
            Core.SetStateStore("sqlite", new Dictionary<string, object> { ["sqlite_path"] = options.StorePath });
        }
    }

    // --- Requests (D11, D12) ---

    /// <summary>The client's IP; forwarded headers count only from the trusted proxies.</summary>
    internal string ClientIp(HttpContext context)
    {
        var peer = context.Connection.RemoteIpAddress;
        if (peer is { IsIPv4MappedToIPv6: true }) peer = peer.MapToIPv4();
        return Core.ClientIp(
            peer?.ToString() ?? "",
            context.Request.Headers["X-Forwarded-For"].ToString(),
            context.Request.Headers["X-Real-IP"].ToString());
    }

    /// <summary>
    /// The core's built-in for the blueprint's <paramref name="index"/>-th middleware,
    /// or null when the core has none of that name.
    /// </summary>
    internal IOctopusMiddleware? BuiltInMiddleware(WorkflowBlueprint bp, int index)
    {
        SyncBlueprint(bp);
        var handle = Core.BlueprintMiddleware(bp.WorkflowName, index);
        return handle == null ? null : new CoreMiddleware(bp.Middlewares[index].Name, handle, this);
    }

    /// <summary>
    /// The core's check that someone authenticated (D30) for <paramref name="bp"/>, and the
    /// index of the middleware it runs after; null under <c>auth: all</c> or without auth
    /// middleware.
    /// </summary>
    internal (int After, IOctopusMiddleware Check)? AuthCheck(WorkflowBlueprint bp)
    {
        SyncBlueprint(bp);
        return Core.BlueprintAuthCheck(bp.WorkflowName) is { } found
            ? (found.After, new CoreMiddleware("octopus:auth_check", found.Check, this))
            : null;
    }

    /// <summary>
    /// Whether each of a blueprint's declared routes can pause for a signal, so answer
    /// 202 (D24), in the order of <c>bp.Api</c>; for the API docs (the tutorial's D20).
    /// </summary>
    internal List<bool> RoutesThatWait(WorkflowBlueprint bp)
    {
        SyncBlueprint(bp);
        return Core.DeclaredRoutes()
            .Where(r => r?["workflow_name"]?.GetValue<string>() == bp.WorkflowName)
            .Select(r => r?["can_wait"]?.GetValue<bool>() ?? false)
            .ToList();
    }

    /// <summary>What a declared route takes as files (D45): null for a route without files,
    /// else <c>{files, body_cap, request_body}</c>.</summary>
    internal System.Text.Json.Nodes.JsonNode? RouteFiles(WorkflowBlueprint bp, string method, string route)
    {
        SyncBlueprint(bp);
        return Core.RouteFiles(bp.WorkflowName, method, route);
    }

    /// <summary>The visualizer's graph from the core, or null for an unknown workflow.</summary>
    internal async Task<string?> DiagramAsync(string workflowName, string? jobId, string? route, string? method)
    {
        if (await _blueprints.GetBlueprintAsync(workflowName) is { } bp) SyncBlueprint(bp);
        return await Task.Run(() => Core.CompileDiagram(workflowName, jobId, route, method), CancellationToken.None);
    }

    public void Dispose() => Core.Dispose();

    /// <summary>
    /// Registers <paramref name="bp"/> with the core unless this same object already is:
    /// its YAML as written when it came from a file, else the model written out as YAML.
    /// </summary>
    public void SyncBlueprint(WorkflowBlueprint bp)
    {
        lock (_lock)
        {
            if (_registered.TryGetValue(bp.WorkflowName, out var known) && ReferenceEquals(known, bp)) return;
            var text = _blueprints.GetSource(bp) ?? ToYaml(bp);
            Core.RegisterBlueprint(text);
            _registered[bp.WorkflowName] = bp;
            // The core's middleware chain is rebuilt from the blueprints.
            ChainVersion++;
        }
    }

    /// <summary>Registers every blueprint the repository holds.</summary>
    public void SyncAll()
    {
        foreach (var bp in _blueprints.ListBlueprintsAsync().GetAwaiter().GetResult()) SyncBlueprint(bp);
    }

    private async Task<WorkflowBlueprint> Blueprint(string workflowName, CancellationToken ct)
    {
        var bp = await _blueprints.GetBlueprintAsync(workflowName, ct)
            ?? throw new KeyNotFoundException($"Workflow blueprint '{workflowName}' not found.");
        SyncBlueprint(bp);
        return bp;
    }

    public Task<ExecutionState> ExecuteSyncAsync(string workflowName, Dictionary<string, object> payload, CancellationToken cancellationToken = default) =>
        ExecuteEndpointSyncAsync(workflowName, null, null, null, payload, cancellationToken);

    public async Task<ExecutionState> ExecuteEndpointSyncAsync(
        string workflowName, ApiEndpointConfig? endpoint, string? route, string? method,
        Dictionary<string, object> payload, CancellationToken cancellationToken = default)
    {
        var bp = await Blueprint(workflowName, cancellationToken);
        var index = endpoint == null ? -1 : bp.Api.FindIndex(ep => ReferenceEquals(ep, endpoint));
        if (endpoint != null && index < 0)
        {
            index = bp.Api.FindIndex(ep =>
                string.Equals(ep.Route, endpoint.Route, StringComparison.OrdinalIgnoreCase)
                && string.Equals(ep.Method, endpoint.Method, StringComparison.OrdinalIgnoreCase));
        }
        var reqRoute = route ?? endpoint?.Route;
        var reqMethod = method ?? endpoint?.Method;
        var input = new Dictionary<string, object>(payload);
        // Off the caller's thread: the run blocks, and activities may need a free thread
        // (an xunit or UI synchronization context would otherwise deadlock).
        return await Task.Run(() => Core.Execute(workflowName, input, index, reqRoute, reqMethod), CancellationToken.None);
    }

    public Task<ExecutionState> InitiateAsync(string workflowName, Dictionary<string, object> payload, CancellationToken cancellationToken = default) =>
        InitiateFromAsync(workflowName, null, null, payload, cancellationToken);

    public async Task<ExecutionState> InitiateFromAsync(
        string workflowName, string? route, string? method,
        Dictionary<string, object> payload, CancellationToken cancellationToken = default)
    {
        await Blueprint(workflowName, cancellationToken);
        var input = new Dictionary<string, object>(payload);
        return await Task.Run(() => Core.InitiateAsync(workflowName, input, route, method), CancellationToken.None);
    }

    /// <summary>
    /// Sends a job waiting on <c>await_signal</c> its signal and resumes it, as code would
    /// (no HTTP, no access check; D24). <paramref name="by"/> records who sent it.
    /// </summary>
    public Task<ExecutionState> SignalAsync(
        string jobId, string name, Dictionary<string, object>? data = null,
        Dictionary<string, object>? by = null, CancellationToken cancellationToken = default)
    {
        SyncAll();
        return Task.Run(() => Core.Signal(jobId, name, data, by), CancellationToken.None);
    }

    // --- Waiting for a signal (D24): the routes' answers, built by the core ---

    /// <summary>A paused job's answer, with what the route returned before the wait; null for an unknown job.</summary>
    internal Task<CoreAnswer?> PausedAnswerAsync(WorkflowBlueprint bp, string jobId, Dictionary<string, object>? output)
    {
        SyncBlueprint(bp);
        var json = output is { Count: > 0 } ? CoreJson.Write(output) : null;
        return Task.Run(() => Core.PausedAnswer(bp.WorkflowName, jobId, json), CancellationToken.None);
    }

    internal Task<CoreAnswer> ResultAsync(WorkflowBlueprint bp, string jobId, string callerJson)
    {
        SyncBlueprint(bp);
        return Task.Run(() => Core.Result(bp.WorkflowName, jobId, callerJson), CancellationToken.None);
    }

    internal Task<CoreAnswer> SignalRouteAsync(WorkflowBlueprint bp, string jobId, string? name, string dataJson, string callerJson)
    {
        SyncBlueprint(bp);
        return Task.Run(() => Core.SignalRoute(bp.WorkflowName, jobId, name, dataJson, callerJson), CancellationToken.None);
    }

    internal Task<CoreAnswer> WebhookAsync(WorkflowBlueprint bp, string name, string? jobId, string headersJson, byte[] body)
    {
        SyncBlueprint(bp);
        return Task.Run(() => Core.Webhook(bp.WorkflowName, name, jobId, headersJson, body), CancellationToken.None);
    }

    public Task<ExecutionState?> GetExecutionStateAsync(string jobId, CancellationToken cancellationToken = default) =>
        Task.Run(() => Core.GetState(jobId), CancellationToken.None);

    public Task<IReadOnlyList<ExecutionState>> ListExecutionStatesAsync(string? workflowName = null, int limit = 100, CancellationToken cancellationToken = default) =>
        Task.Run<IReadOnlyList<ExecutionState>>(() => Core.ListStates(workflowName, limit), CancellationToken.None);

    /// <summary>
    /// The newest jobs as the job lists (<c>/api/jobs</c>, <c>/api/visualizer/jobs</c>) show
    /// them, as a JSON array: the core's items, which report the code each job was
    /// answered with and the step that settled it (D29).
    /// </summary>
    public Task<string> ListJobsAsync(string? workflowName = null, int limit = 100) =>
        Task.Run(() => JobList.WithAliases(
            Core.ListJobs(workflowName, limit) ?? JobList.FromStates(Core.ListStates(workflowName, limit, tracePayloads: false))),
            CancellationToken.None);

    /// <summary>The job's live events, ending with its final one. A job that already finished yields that event at once.</summary>
    public async IAsyncEnumerable<LiveEvent> StreamEventsAsync(string jobId, [EnumeratorCancellation] CancellationToken cancellationToken = default)
    {
        var channel = Channel.CreateUnbounded<LiveEvent>(new UnboundedChannelOptions { SingleReader = true });
        using var sub = Core.Subscribe(jobId, ev => channel.Writer.TryWrite(ev));
        var current = Core.GetState(jobId);
        if (current != null && current.Status is ExecutionStatus.COMPLETED or ExecutionStatus.FAILED or ExecutionStatus.ROLLED_BACK)
        {
            var name = current.Status switch
            {
                ExecutionStatus.COMPLETED => "workflow_completed",
                ExecutionStatus.FAILED => "workflow_failed",
                _ => "workflow_rolled_back",
            };
            // The state as the core's events carry it (snake_case), not the .NET model.
            yield return new LiveEvent(name, CoreJson.ParseObject(CoreJson.WriteState(current)));
            yield break;
        }
        await foreach (var ev in channel.Reader.ReadAllAsync(cancellationToken))
        {
            yield return ev;
            if (FinalEvents.Contains(ev.Event)) yield break;
        }
    }
}

/// <summary>The core's jobs as an <see cref="IStateStore"/>. The core keeps them in its own store (memory, or a blueprint's <c>persistence:</c>).</summary>
public sealed class CoreStateStore : IStateStore
{
    private readonly CorePipelineManager _pipeline;

    public CoreStateStore(CorePipelineManager pipeline) => _pipeline = pipeline;

    public Task SaveStateAsync(ExecutionState state, CancellationToken cancellationToken = default) =>
        Task.Run(() => _pipeline.Core.SaveState(state), CancellationToken.None);

    public Task<ExecutionState?> GetStateAsync(string jobId, CancellationToken cancellationToken = default) =>
        _pipeline.GetExecutionStateAsync(jobId, cancellationToken);

    public Task<IReadOnlyList<ExecutionState>> ListStatesAsync(string? workflowName = null, int limit = 100, CancellationToken cancellationToken = default) =>
        _pipeline.ListExecutionStatesAsync(workflowName, limit, cancellationToken);

    /// <summary>Live events come from the core's runs; there is nothing to publish from here.</summary>
    public Task PublishEventAsync(string jobId, LiveEvent liveEvent, CancellationToken cancellationToken = default) => Task.CompletedTask;

    public IAsyncEnumerable<LiveEvent> SubscribeEventsAsync(string jobId, CancellationToken cancellationToken = default) =>
        _pipeline.StreamEventsAsync(jobId, cancellationToken);
}
