using System.Collections.Concurrent;
using System.Runtime.ExceptionServices;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using Octopus.LiveEngine.Domain.Models;
using Octopus.LiveEngine.Domain.Ports;

namespace Octopus.LiveEngine.Core;

/// <summary>A call into the core failed. <see cref="State"/> is the job's state when the run got that far.</summary>
public class OctopusCoreException : InvalidOperationException
{
    public int Code { get; }
    public string Kind { get; }
    public ExecutionState? State { get; }

    public OctopusCoreException(int code, string kind, string message, ExecutionState? state = null)
        : base(message)
    {
        Code = code;
        Kind = kind;
        State = state;
    }
}

/// <summary>A workflow run on the core failed and no activity exception explains it (a terminate step, a refused rule, ...).</summary>
public class OctopusWorkflowException : OctopusCoreException
{
    public OctopusWorkflowException(string kind, string message, ExecutionState? state)
        : base(NativeMethods.ErrWorkflow, kind, message, state) { }
}

/// <summary>The native engine handle; frees the engine and the callbacks' handle.</summary>
/// <summary>An answer the core built for a route: its status, headers and JSON body (null for none).</summary>
internal sealed record CoreAnswer(int Status, IReadOnlyDictionary<string, string> Headers, string? BodyJson)
{
    public static CoreAnswer Parse(string json)
    {
        using var doc = JsonDocument.Parse(json);
        var root = doc.RootElement;
        var headers = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        if (root.TryGetProperty("headers", out var h) && h.ValueKind == JsonValueKind.Object)
        {
            foreach (var p in h.EnumerateObject()) headers[p.Name] = p.Value.ToString();
        }
        var body = root.TryGetProperty("body", out var b) && b.ValueKind != JsonValueKind.Null ? b.GetRawText() : null;
        return new CoreAnswer(root.GetProperty("status").GetInt32(), headers, body);
    }
}

internal sealed class EngineHandle : SafeHandle
{
    public GCHandle Bridge;

    /// <summary>The host's state store, while the core uses one.</summary>
    public GCHandle Store;

    public EngineHandle() : base(IntPtr.Zero, ownsHandle: true) { }

    public override bool IsInvalid => handle == IntPtr.Zero;

    public void Set(IntPtr engine) => SetHandle(engine);

    protected override bool ReleaseHandle()
    {
        NativeMethods.octopus_engine_free(handle);
        if (Bridge.IsAllocated) Bridge.Free();
        if (Store.IsAllocated) Store.Free();
        return true;
    }
}

/// <summary>A built-in middleware of the core; frees it.</summary>
internal sealed class CoreMiddlewareHandle : SafeHandle
{
    public CoreMiddlewareHandle() : base(IntPtr.Zero, ownsHandle: true) { }

    public override bool IsInvalid => handle == IntPtr.Zero;

    public void Set(IntPtr mw) => SetHandle(mw);

    protected override bool ReleaseHandle()
    {
        NativeMethods.octopus_middleware_free(handle);
        return true;
    }
}

/// <summary>
/// One engine of the core (octopus-ffi). Activities run through the SDK's
/// <see cref="IActivityExecutor"/>, called back from the core's threads.
/// </summary>
internal sealed unsafe class CoreEngine : IDisposable
{
    private readonly EngineHandle _handle = new();
    private readonly ActivityBridge _bridge;

    /// <summary>Whether the native library loads and speaks this SDK's contract; <paramref name="reason"/> says why not.</summary>
    public static bool IsAvailable(out string reason)
    {
        try
        {
            var contract = NativeMethods.octopus_contract_version();
            if (contract != NativeMethods.ExpectedContractVersion)
            {
                reason = $"the octopus_ffi library has contract version {contract}, this SDK needs {NativeMethods.ExpectedContractVersion}";
                return false;
            }
            reason = "";
            return true;
        }
        catch (Exception ex) when (ex is DllNotFoundException or EntryPointNotFoundException or BadImageFormatException)
        {
            reason = $"the octopus_ffi library is not available ({ex.Message}); set {NativeMethods.LibraryEnvVar} to its path";
            return false;
        }
    }

    public static string Version => NativeMethods.Take(NativeMethods.octopus_core_version());

    public CoreEngine(IActivityExecutor executor, object? config = null)
    {
        _bridge = new ActivityBridge(executor);
        var engine = NativeMethods.octopus_engine_new(config == null ? null : CoreJson.Write(config));
        if (engine == IntPtr.Zero) throw LastError(NativeMethods.ErrEngine);
        _handle.Set(engine);
        _handle.Bridge = GCHandle.Alloc(_bridge, GCHandleType.Weak);
        var bridge = GCHandle.ToIntPtr(_handle.Bridge);
        Check(NativeMethods.octopus_set_activity_resolver(
            engine,
            (delegate* unmanaged<IntPtr, byte*, nuint, byte*, nuint, void*, int>)&ActivityBridge.Call,
            (delegate* unmanaged<IntPtr, byte*, nuint, byte>)&ActivityBridge.Has,
            bridge));
    }

    public void Dispose() => _handle.Dispose();

    /// <summary>How the records activities return are written for the core (D2).</summary>
    public Func<JsonSerializerOptions?>? ValueOptions
    {
        get => _bridge.ValueOptions;
        set => _bridge.ValueOptions = value;
    }

    private IntPtr Ptr
    {
        get
        {
            ObjectDisposedException.ThrowIf(_handle.IsClosed, this);
            return _handle.DangerousGetHandle();
        }
    }

    public void RegisterBlueprint(string yamlOrJson)
    {
        Check(NativeMethods.octopus_register_blueprint(Ptr, yamlOrJson));
        GC.KeepAlive(this);
    }

    /// <summary>
    /// Runs a workflow (as a declared endpoint when <paramref name="endpointIndex"/>
    /// is 0 or more, or a route or method is given). A failed run throws the
    /// exception its activity threw, or else an
    /// <see cref="OctopusWorkflowException"/>; either way the core has stored the job.
    /// </summary>
    public ExecutionState Execute(string workflow, Dictionary<string, object> payload, long endpointIndex = -1, string? route = null, string? method = null)
    {
        var status = NativeMethods.octopus_execute_endpoint(
            Ptr, workflow, endpointIndex, route, method, CoreJson.Write(payload), 0, out var buf);
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(this);
        var state = CoreJson.ParseState(text);
        if (status == NativeMethods.OK) return state!;
        if (status == NativeMethods.ErrWorkflow)
        {
            var err = LastErrorJson();
            if (state != null && _bridge.TakeFailure(state.JobId) is { } failure) failure.Throw();
            throw new OctopusWorkflowException(err.Kind, err.Message, state);
        }
        throw LastError(status, state);
    }

    public ExecutionState InitiateAsync(string workflow, Dictionary<string, object> payload, string? route = null, string? method = null)
    {
        var status = NativeMethods.octopus_initiate_async_from(Ptr, workflow, route, method, CoreJson.Write(payload), 0, out var buf);
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(this);
        Check(status);
        return CoreJson.ParseState(text)!;
    }

    /// <summary>
    /// Sends a waiting job a signal and resumes it (D24). A failed resume throws as
    /// <see cref="Execute"/> does; a job that isn't waiting, or waits for another
    /// signal, throws an <see cref="OctopusWorkflowException"/>.
    /// </summary>
    public ExecutionState Signal(string jobId, string name, Dictionary<string, object>? data, Dictionary<string, object>? by)
    {
        var status = NativeMethods.octopus_signal(
            Ptr, jobId, name, data == null ? null : CoreJson.Write(data), by == null ? null : CoreJson.Write(by), 0, out var buf);
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(this);
        var state = string.IsNullOrEmpty(text) ? null : CoreJson.ParseState(text);
        if (status == NativeMethods.OK) return state!;
        if (status == NativeMethods.ErrWorkflow)
        {
            var err = LastErrorJson();
            if (state != null && _bridge.TakeFailure(state.JobId) is { } failure) failure.Throw();
            throw new OctopusWorkflowException(err.Kind, err.Message, state);
        }
        throw LastError(status, state);
    }

    // --- Waiting for a signal (D24): the core's answers ---

    /// <summary>The answer to a request whose job waits for a signal: 202 and where to look; null for an unknown job.</summary>
    public CoreAnswer? PausedAnswer(string workflow, string jobId, string? outputJson)
    {
        var status = NativeMethods.octopus_paused_answer(Ptr, workflow, jobId, outputJson, out var buf);
        return Answer(status, buf);
    }

    /// <summary>The lookup: 202 while the job waits or runs, then its answer.</summary>
    public CoreAnswer Result(string workflow, string jobId, string callerJson)
    {
        var status = NativeMethods.octopus_call_result(Ptr, workflow, jobId, callerJson, out var buf);
        return Answer(status, buf) ?? throw LastError(status);
    }

    /// <summary>A person's signal, which resumes the job inside the call.</summary>
    public CoreAnswer SignalRoute(string workflow, string jobId, string? name, string dataJson, string callerJson)
    {
        var status = NativeMethods.octopus_call_signal(Ptr, workflow, jobId, name, dataJson, callerJson, out var buf);
        return Answer(status, buf) ?? throw LastError(status);
    }

    /// <summary>A webhook's signal; the wait's <c>verify</c> checks <paramref name="body"/> byte for byte.</summary>
    public CoreAnswer Webhook(string workflow, string name, string? jobId, string headersJson, byte[] body)
    {
        int status;
        OctopusBuf buf;
        fixed (byte* p = body)
        {
            status = NativeMethods.octopus_call_webhook(Ptr, workflow, name, jobId, headersJson, p, (nuint)body.Length, out buf);
        }
        return Answer(status, buf) ?? throw LastError(status);
    }

    /// <summary>
    /// Keeps the jobs in one of the core's stores, as a blueprint's <c>persistence: store</c>
    /// names it, with its settings (<c>sqlite_path</c>, ...). A blueprint's
    /// <c>persistence:</c> store then doesn't replace it; it keeps waits (D38).
    /// </summary>
    public void SetStateStore(string storeType, Dictionary<string, object>? config)
    {
        Check(NativeMethods.octopus_set_state_store(Ptr, storeType, config == null ? null : CoreJson.Write(config)));
        GC.KeepAlive(this);
    }

    /// <summary>
    /// Sets a value the core reads as the environment variable <paramref name="name"/>,
    /// over the process's (the tutorial's D13); null forgets it. The process's, as
    /// environment variables are.
    /// </summary>
    public static void SetEnvironmentVariable(string name, string? value) =>
        Check(NativeMethods.octopus_set_env(name, value));

    /// <summary>The declared routes as the core lists them, in blueprint order.</summary>
    public JsonArray DeclaredRoutes()
    {
        var status = NativeMethods.octopus_declared_routes(Ptr, out var buf);
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(this);
        Check(status);
        return JsonNode.Parse(text)!.AsArray();
    }

    // --- Uploaded files (D45) ---

    /// <summary>What a declared route takes as files: null for a route without files, else
    /// <c>{files, body_cap, request_body}</c> as JSON.</summary>
    public JsonNode? RouteFiles(string workflow, string method, string route)
    {
        var status = NativeMethods.octopus_route_files(Ptr, workflow, method, route, out var buf);
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(this);
        Check(status);
        return JsonNode.Parse(text);
    }

    /// <summary>Takes a request's files for a declared route: <c>{"form": ...}</c>, or
    /// <c>{"refused": ...}</c> with the answer to send.</summary>
    public JsonNode UploadTake(string workflow, string method, string route, string? contentType, byte[] body)
    {
        int status;
        OctopusBuf buf;
        fixed (byte* p = body)
        {
            status = NativeMethods.octopus_upload_take(Ptr, workflow, method, route, contentType, p, (nuint)body.Length, out buf);
        }
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(this);
        Check(status);
        return JsonNode.Parse(text)!;
    }

    /// <summary>The answer to a body over a route's <c>body_cap</c>.</summary>
    public static CoreAnswer UploadTooLarge(long bodyCap)
    {
        var status = NativeMethods.octopus_upload_too_large((ulong)Math.Max(0, bodyCap), out var buf);
        var text = NativeMethods.Take(buf);
        Check(status);
        return CoreAnswer.Parse(text);
    }

    /// <summary>Where an uploaded file is kept; null once it's gone, with the core's message.</summary>
    public static string? UploadPath(string descriptorJson, out string gone)
    {
        gone = "";
        var status = NativeMethods.octopus_upload_path(descriptorJson, out var buf);
        var text = NativeMethods.Take(buf);
        if (status == NativeMethods.ErrNotFound)
        {
            gone = LastErrorJson().Message;
            return null;
        }
        Check(status);
        return JsonSerializer.Deserialize<string>(text);
    }

    /// <summary>Lets go of an uploaded file now.</summary>
    public static void UploadDiscard(string descriptorJson) =>
        Check(NativeMethods.octopus_upload_discard(descriptorJson));

    // The core's {status, headers, body}; null when it found no such job or workflow.
    private CoreAnswer? Answer(int status, OctopusBuf buf)
    {
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(this);
        if (status == NativeMethods.ErrNotFound) return null;
        Check(status);
        return CoreAnswer.Parse(text);
    }

    public ExecutionState? GetState(string jobId)
    {
        var status = NativeMethods.octopus_get_state(Ptr, jobId, 0, out var buf);
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(this);
        if (status == NativeMethods.ErrNotFound) return null;
        Check(status);
        return CoreJson.ParseState(text);
    }

    public List<ExecutionState> ListStates(string? workflow, int limit, bool tracePayloads = true)
    {
        var flags = tracePayloads ? 0u : NativeMethods.StateNoTracePayloads;
        var status = NativeMethods.octopus_list_states(Ptr, workflow, (nuint)Math.Max(limit, 0), flags, out var buf);
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(this);
        Check(status);
        return CoreJson.ParseStates(text);
    }

    /// <summary>
    /// The newest jobs as the job lists show them, as the core's JSON array, or null when
    /// this octopus_ffi library is older than <c>octopus_list_jobs</c>.
    /// </summary>
    public string? ListJobs(string? workflow, int limit)
    {
        int status;
        OctopusBuf buf;
        try
        {
            status = NativeMethods.octopus_list_jobs(Ptr, workflow, (nuint)Math.Max(limit, 0), out buf);
        }
        catch (EntryPointNotFoundException)
        {
            return null;
        }
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(this);
        Check(status);
        return text;
    }

    public void SaveState(ExecutionState state)
    {
        Check(NativeMethods.octopus_save_state(Ptr, CoreJson.WriteState(state)));
        GC.KeepAlive(this);
    }

    /// <summary>
    /// Keeps the core's jobs in <paramref name="store"/>, called back from the core's
    /// threads; a blueprint's <c>persistence:</c> store then doesn't replace it. Null
    /// goes back to the core's own in-memory store.
    /// </summary>
    public void SetHostStateStore(IStateStore? store)
    {
        GCHandle handle = default;
        int status;
        try
        {
            if (store == null)
            {
                status = NativeMethods.octopus_set_host_state_store(Ptr, null, IntPtr.Zero);
            }
            else
            {
                handle = GCHandle.Alloc(new StoreBridge(store));
                var callbacks = new OctopusStateStore
                {
                    Save = (delegate* unmanaged<IntPtr, byte*, nuint, void*, int>)&StoreBridge.Save,
                    Get = (delegate* unmanaged<IntPtr, byte*, nuint, void*, int>)&StoreBridge.Get,
                    List = (delegate* unmanaged<IntPtr, byte*, nuint, nuint, void*, int>)&StoreBridge.List,
                    Publish = (delegate* unmanaged<IntPtr, byte*, nuint, byte*, nuint, void*, int>)&StoreBridge.Publish,
                };
                status = NativeMethods.octopus_set_host_state_store(Ptr, &callbacks, GCHandle.ToIntPtr(handle));
            }
        }
        catch (EntryPointNotFoundException)
        {
            if (handle.IsAllocated) handle.Free();
            throw new NotSupportedException(
                "This octopus_ffi library is older than the SDK and can't use a custom state store; update it, or use engine: \"dotnet\"");
        }
        GC.KeepAlive(this);
        if (status != NativeMethods.OK)
        {
            if (handle.IsAllocated) handle.Free();
            throw LastError(status);
        }
        // The core has stopped calling the previous store: setting one waits for running calls.
        if (_handle.Store.IsAllocated) _handle.Store.Free();
        _handle.Store = handle;
    }

    public void StartWorker()
    {
        Check(NativeMethods.octopus_start_worker(Ptr));
        GC.KeepAlive(this);
    }

    public void StopWorker()
    {
        if (_handle.IsClosed) return;
        Check(NativeMethods.octopus_stop_worker(Ptr));
        GC.KeepAlive(this);
    }

    // --- Middleware, access and the visualizer ---

    /// <summary>
    /// The core's built-in for the <paramref name="index"/>-th middleware of a
    /// registered blueprint, or null when the core has no built-in of that name.
    /// </summary>
    public CoreMiddlewareHandle? BlueprintMiddleware(string workflow, int index)
    {
        var status = NativeMethods.octopus_blueprint_middleware_new(Ptr, workflow, (nuint)index, out var mw);
        GC.KeepAlive(this);
        if (status == NativeMethods.ErrNotFound) return null;
        Check(status);
        var handle = new CoreMiddlewareHandle();
        handle.Set(mw);
        return handle;
    }

    /// <summary>
    /// The core's check that someone authenticated (D30) for a registered blueprint with
    /// <c>auth: any</c>, and the index of the middleware it runs after; null when the
    /// blueprint needs none.
    /// </summary>
    public (int After, CoreMiddlewareHandle Check)? BlueprintAuthCheck(string workflow)
    {
        var status = NativeMethods.octopus_blueprint_auth_check_new(Ptr, workflow, out var after, out var mw);
        GC.KeepAlive(this);
        if (status == NativeMethods.ErrNotFound) return null;
        Check(status);
        var handle = new CoreMiddlewareHandle();
        handle.Set(mw);
        return ((int)after, handle);
    }

    /// <summary>
    /// The middleware every registered blueprint declares, as one chain in order: one link
    /// per name (the first blueprint to declare a name configures it), and the check that
    /// someone authenticated under <c>auth: any</c> (D30). A built-in link runs through
    /// <see cref="MiddlewareBefore"/> and <see cref="MiddlewareAfter"/> by its index; any
    /// other is the host's.
    /// </summary>
    public List<(string Name, bool BuiltIn, string? Workflow, int Entry)> MiddlewareChain()
    {
        Check(NativeMethods.octopus_middleware_chain(Ptr, out var buf));
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(this);
        var links = new List<(string, bool, string?, int)>();
        foreach (var link in System.Text.Json.Nodes.JsonNode.Parse(text)!.AsArray())
        {
            links.Add((
                (string?)link!["name"] ?? "",
                (bool?)link["built_in"] ?? false,
                (string?)link["workflow"],
                (int?)link["entry"] ?? -1));
        }
        return links;
    }

    /// <summary>The chain's <paramref name="index"/>-th built-in on a request: its decision, as JSON.</summary>
    public string MiddlewareBefore(int index, string requestJson)
    {
        Check(NativeMethods.octopus_middleware_before(Ptr, (nuint)index, requestJson, out var buf));
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(this);
        return text;
    }

    /// <summary>Tells the chain's <paramref name="index"/>-th built-in how the request was answered.</summary>
    public void MiddlewareAfter(int index, string requestJson, string responseJson)
    {
        Check(NativeMethods.octopus_middleware_after(Ptr, (nuint)index, requestJson, responseJson));
        GC.KeepAlive(this);
    }

    /// <summary>
    /// Counts the middleware <paramref name="name"/>, run in .NET, as auth (D30), with what a
    /// caller sends it (<paramref name="credential"/>) for the core's refusal.
    /// </summary>
    public void RegisterAuthMiddleware(string name, string? credential)
    {
        Check(NativeMethods.octopus_register_auth_middleware(Ptr, name, credential));
        GC.KeepAlive(this);
    }

    /// <summary>The client's IP; forwarded headers count only from the engine's trusted proxies (D11).</summary>
    public string ClientIp(string? peer, string? forwardedFor, string? realIp)
    {
        var status = NativeMethods.octopus_client_ip(Ptr, peer, forwardedFor, realIp, out var buf);
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(this);
        Check(status);
        return text;
    }

    /// <summary>The core's decision on a tooling request: allow, not_found, ask_authorizer, require_api_key or deny (with a detail).</summary>
    public (string Decision, string Detail) ToolingDecision(bool hasAuthorizer, bool clientIsLoopback)
    {
        var request = CoreJson.Write(new Dictionary<string, object>
        {
            ["has_authorizer"] = hasAuthorizer,
            ["client_is_loopback"] = clientIsLoopback,
        });
        var status = NativeMethods.octopus_tooling_decision(Ptr, request, out var buf);
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(this);
        Check(status);
        var d = CoreJson.ParseObject(text);
        return (d.TryGetValue("decision", out var dec) ? dec?.ToString() ?? "deny" : "deny",
                d.TryGetValue("detail", out var det) ? det?.ToString() ?? "" : "");
    }

    /// <summary>Whether the key opens the engine's protected routes; always true when the engine has no key.</summary>
    public bool ApiKeyAllows(string? header, string? query)
    {
        var allowed = NativeMethods.octopus_api_key_allows(Ptr, header, query);
        GC.KeepAlive(this);
        return allowed;
    }

    /// <summary>The visualizer's graph of a workflow (of one declared endpoint when a route or method is given), or null for an unknown workflow.</summary>
    public string? CompileDiagram(string workflow, string? jobId, string? route, string? method)
    {
        var status = NativeMethods.octopus_compile_endpoint_diagram(Ptr, workflow, jobId, route, method, out var buf);
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(this);
        if (status == NativeMethods.ErrNotFound) return null;
        Check(status);
        return text;
    }

    /// <summary>The core's visualizer page, its step inspector naming .NET's activities as C#.</summary>
    public static string VisualizerPage(string routePrefix, string defaultDomain)
    {
        var status = NativeMethods.octopus_visualizer_page(routePrefix, defaultDomain, "C#", out var buf);
        var text = NativeMethods.Take(buf);
        Check(status);
        return text;
    }

    /// <summary>Calls <paramref name="onEvent"/> with each live event of the job, on a core thread, until disposed.</summary>
    public IDisposable Subscribe(string jobId, Action<LiveEvent> onEvent)
    {
        var sub = new Subscription(this, onEvent);
        sub.Handle = GCHandle.Alloc(sub);
        var id = NativeMethods.octopus_subscribe_events(
            Ptr, jobId, (delegate* unmanaged<IntPtr, byte*, nuint, void>)&Subscription.OnEvent, GCHandle.ToIntPtr(sub.Handle));
        GC.KeepAlive(this);
        if (id == 0)
        {
            sub.Handle.Free();
            throw LastError(NativeMethods.ErrEngine);
        }
        sub.Id = id;
        return sub;
    }

    private sealed class Subscription : IDisposable
    {
        private readonly CoreEngine _engine;
        private readonly Action<LiveEvent> _onEvent;
        public GCHandle Handle;
        public ulong Id;
        private int _disposed;

        public Subscription(CoreEngine engine, Action<LiveEvent> onEvent)
        {
            _engine = engine;
            _onEvent = onEvent;
        }

        [UnmanagedCallersOnly]
        public static void OnEvent(IntPtr userData, byte* ev, nuint len)
        {
            try
            {
                if (GCHandle.FromIntPtr(userData).Target is not Subscription sub) return;
                using var doc = JsonDocument.Parse(new ReadOnlySpan<byte>(ev, checked((int)len)).ToArray());
                var root = doc.RootElement;
                var name = root.TryGetProperty("event", out var e) ? e.GetString() ?? "" : "";
                object data = root.TryGetProperty("data", out var d) ? CoreJson.ToPlain(d) ?? new Dictionary<string, object>() : new Dictionary<string, object>();
                sub._onEvent(new LiveEvent(name, data));
            }
            catch
            {
                // An exception must not cross into the core; a bad event is dropped.
            }
        }

        public void Dispose()
        {
            if (Interlocked.Exchange(ref _disposed, 1) != 0) return;
            if (!_engine._handle.IsClosed)
            {
                NativeMethods.octopus_unsubscribe(_engine._handle.DangerousGetHandle(), Id);
            }
            if (Handle.IsAllocated) Handle.Free();
        }
    }

    // --- The host's state store ---

    /// <summary>Runs the core's state store calls on the SDK's <see cref="IStateStore"/>.</summary>
    private sealed class StoreBridge
    {
        private readonly IStateStore _store;

        public StoreBridge(IStateStore store) => _store = store;

        private static int Answer(void* output, Func<StoreBridge, string> call, IntPtr userData)
        {
            int status;
            string text;
            try
            {
                if (GCHandle.FromIntPtr(userData).Target is not StoreBridge bridge)
                {
                    (status, text) = (1, "the engine was disposed");
                }
                else
                {
                    // The core's threads have no synchronization context, so blocking is safe here.
                    (status, text) = (NativeMethods.OK, call(bridge));
                }
            }
            catch (Exception ex)
            {
                var inner = ex is AggregateException { InnerException: { } i } ? i : ex;
                (status, text) = (1, $"{inner.GetType().Name}: {inner.Message}");
            }
            var bytes = Encoding.UTF8.GetBytes(text);
            fixed (byte* p = bytes)
            {
                NativeMethods.octopus_out_write(output, p, (nuint)bytes.Length);
            }
            return status;
        }

        private static string Text(byte* bytes, nuint len) => Encoding.UTF8.GetString(bytes, checked((int)len));

        [UnmanagedCallersOnly]
        public static int Save(IntPtr userData, byte* state, nuint len, void* output)
        {
            var json = Text(state, len);
            return Answer(output, b =>
            {
                var parsed = CoreJson.ParseState(json) ?? throw new InvalidOperationException("the core sent no state");
                b._store.SaveStateAsync(parsed).GetAwaiter().GetResult();
                return "";
            }, userData);
        }

        [UnmanagedCallersOnly]
        public static int Get(IntPtr userData, byte* jobId, nuint len, void* output)
        {
            var id = Text(jobId, len);
            return Answer(output, b =>
            {
                var state = b._store.GetStateAsync(id).GetAwaiter().GetResult();
                return state == null ? "null" : CoreJson.WriteState(state);
            }, userData);
        }

        [UnmanagedCallersOnly]
        public static int List(IntPtr userData, byte* workflow, nuint len, nuint limit, void* output)
        {
            var name = Text(workflow, len);
            return Answer(output, b =>
            {
                var states = b._store
                    .ListStatesAsync(name.Length == 0 ? null : name, (int)Math.Min(limit, (nuint)int.MaxValue))
                    .GetAwaiter().GetResult();
                return "[" + string.Join(",", states.Select(CoreJson.WriteState)) + "]";
            }, userData);
        }

        [UnmanagedCallersOnly]
        public static int Publish(IntPtr userData, byte* jobId, nuint jobIdLen, byte* ev, nuint evLen, void* output)
        {
            var id = Text(jobId, jobIdLen);
            var json = Text(ev, evLen);
            return Answer(output, b =>
            {
                using var doc = JsonDocument.Parse(json);
                var root = doc.RootElement;
                var name = root.TryGetProperty("event", out var e) ? e.GetString() ?? "" : "";
                object data = root.TryGetProperty("data", out var d) ? CoreJson.ToPlain(d) ?? new Dictionary<string, object>() : new Dictionary<string, object>();
                b._store.PublishEventAsync(id, new LiveEvent(name, data)).GetAwaiter().GetResult();
                return "";
            }, userData);
        }
    }

    // --- Errors ---

    private readonly record struct ErrorInfo(int Code, string Kind, string Message);

    private static ErrorInfo LastErrorJson()
    {
        var text = NativeMethods.Take(NativeMethods.octopus_last_error());
        if (string.IsNullOrEmpty(text)) return new ErrorInfo(0, "EngineError", "the core reported a failure without an error");
        using var doc = JsonDocument.Parse(text);
        var r = doc.RootElement;
        return new ErrorInfo(
            r.TryGetProperty("code", out var c) && c.TryGetInt32(out var ci) ? ci : 0,
            r.TryGetProperty("type", out var t) ? t.GetString() ?? "" : "",
            r.TryGetProperty("message", out var m) ? m.GetString() ?? "" : "");
    }

    internal static OctopusCoreException LastError(int status, ExecutionState? state = null)
    {
        var err = LastErrorJson();
        return new OctopusCoreException(status, err.Kind, err.Message, state);
    }

    private static void Check(int status)
    {
        if (status != NativeMethods.OK) throw LastError(status);
    }

    // --- Activities ---

    /// <summary>Runs the core's activity calls through the SDK's executor.</summary>
    private sealed class ActivityBridge
    {
        private readonly IActivityExecutor _executor;
        private readonly ConcurrentDictionary<string, ExceptionDispatchInfo> _failures = new();

        public ActivityBridge(IActivityExecutor executor) => _executor = executor;

        /// <summary>How the records an activity returns are written (D2).</summary>
        public Func<JsonSerializerOptions?>? ValueOptions { get; set; }

        /// <summary>The exception an activity of the job threw last, if any; forgets it.</summary>
        public ExceptionDispatchInfo? TakeFailure(string jobId) =>
            _failures.TryRemove(jobId, out var f) ? f : null;

        [UnmanagedCallersOnly]
        public static int Call(IntPtr userData, byte* name, nuint nameLen, byte* input, nuint inputLen, void* output)
        {
            string text;
            int status;
            try
            {
                if (GCHandle.FromIntPtr(userData).Target is not ActivityBridge bridge)
                {
                    text = "the engine was disposed";
                    status = 1;
                }
                else
                {
                    (status, text) = bridge.Run(
                        Encoding.UTF8.GetString(name, checked((int)nameLen)),
                        Encoding.UTF8.GetString(input, checked((int)inputLen)));
                }
            }
            catch (Exception ex)
            {
                (status, text) = (1, ex.Message);
            }
            var bytes = Encoding.UTF8.GetBytes(text);
            fixed (byte* p = bytes)
            {
                NativeMethods.octopus_out_write(output, p, (nuint)bytes.Length);
            }
            return status;
        }

        [UnmanagedCallersOnly]
        public static byte Has(IntPtr userData, byte* name, nuint nameLen)
        {
            try
            {
                return GCHandle.FromIntPtr(userData).Target is ActivityBridge bridge
                    && bridge._executor.HasActivity(Encoding.UTF8.GetString(name, checked((int)nameLen)))
                    ? (byte)1 : (byte)0;
            }
            catch
            {
                return 0;
            }
        }

        private (int, string) Run(string name, string inputJson)
        {
            var input = CoreJson.ParseObject(inputJson);
            // A step with timeout_seconds: the token is cancelled when its time is up, as
            // the core stops waiting for the call (the tutorial's D10). Up to 11.0.0 every
            // activity got CancellationToken.None, so an abandoned attempt ran on (a 504
            // order whose card was charged anyway).
            var left = NativeMethods.octopus_activity_time_left();
            using var timeout = left >= 0 ? new CancellationTokenSource(TimeSpan.FromSeconds(left)) : null;
            try
            {
                // The core's threads have no synchronization context, so blocking is safe here.
                var result = _executor.ExecuteActivityAsync(name, input, timeout?.Token ?? CancellationToken.None).GetAwaiter().GetResult();
                return (NativeMethods.OK, CoreJson.Write(result ?? new Dictionary<string, object>(), ValueOptions?.Invoke()));
            }
            catch (Exception) when (timeout?.IsCancellationRequested == true)
            {
                // The attempt's own time ran out: whatever the activity threw on seeing its
                // token (TaskCanceledException, say), it's the core's ActivityTimeout, 504,
                // as when the core stops waiting first (the tutorial's D25). Which of the
                // two came first was a race, and the activity's side answered 500.
                return (1, TimedOut(name, left));
            }
            catch (Exception ex)
            {
                if (input.TryGetValue("job_id", out var job) && job?.ToString() is { Length: > 0 } jobId)
                {
                    _failures[jobId] = ExceptionDispatchInfo.Capture(ex);
                }
                return (1, ErrorText(ex));
            }
        }

        /// <summary>The core's own error for an attempt past its <c>timeout_seconds</c>.</summary>
        internal static string TimedOut(string activity, double secondsGiven) =>
            $"[ActivityTimeout:504] Activity '{activity}' did not finish within {Math.Max(1, Math.Round(secondsGiven))}s.";

        /// <summary>
        /// The core's error form, <c>[Type,Base,...:code] message</c>: it then records
        /// the type and message apart, and an <c>exceptions</c> entry naming any base
        /// class matches (decision D14). Code 0 means no HTTP status.
        /// </summary>
        internal static string ErrorText(Exception ex)
        {
            var types = new List<string>();
            for (var t = ex.GetType(); t != null && t != typeof(object); t = t.BaseType) types.Add(t.Name);
            var code = 0;
            foreach (var prop in new[] { "StatusCode", "Code" })
            {
                var v = ex.GetType().GetProperty(prop)?.GetValue(ex);
                if (v is int i && i is >= 100 and < 600)
                {
                    code = i;
                    break;
                }
            }
            return $"[{string.Join(",", types)}:{code}] {ex.Message}";
        }
    }
}
