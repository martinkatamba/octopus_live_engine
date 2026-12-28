// Runs the conformance cases on the .NET SDK and prints the results as JSON.
//
//   dotnet run -- CASES_DIR
//
// The SDK runs on octopus-core through its C ABI and reports as "dotnet-core",
// which checks the binding as well as the core.

using System.Net.Http.Headers;
using System.Reflection;
using System.Reflection.Emit;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Octopus.LiveEngine;
using Octopus.LiveEngine.Adapters.Outbound;
using Octopus.LiveEngine.Core;
using Octopus.LiveEngine.Domain.Models;

var casesDir = args.Length > 0 ? args[0] : Path.Combine("..", "..", "cases");

// stdout carries the results only: what the engine logs goes to stderr.
var stdout = Console.Out;
Console.SetOut(Console.Error);

var results = new JsonObject();
foreach (var dir in Directory.GetDirectories(casesDir).Order(StringComparer.Ordinal))
{
    if (!File.Exists(Path.Combine(dir, "case.json"))) continue;
    JsonArray runs;
    try
    {
        runs = await Runner.RunCase(dir);
    }
    catch (Exception e)
    {
        runs = new JsonArray(new JsonObject { ["load_error"] = $"{e.GetType().Name}: {e.Message}" });
    }
    results[Path.GetFileName(dir)] = runs;
}
var report = new JsonObject
{
    ["engine"] = "dotnet-core",
    ["cases"] = results,
};
stdout.WriteLine(report.ToJsonString());
stdout.Flush();

static class Runner
{
    static readonly TimeSpan AsyncWait = TimeSpan.FromSeconds(5);

    // The state as the REST API's status route writes it: snake_case, the status as text.
    static readonly JsonSerializerOptions StateJson = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        Converters = { new JsonStringEnumConverter() },
    };

    static JsonNode? Dump(object? value) =>
        value == null ? null : JsonSerializer.SerializeToNode(value, value.GetType(), StateJson);

    public static async Task<JsonArray> RunCase(string dir)
    {
        var testCase = JsonNode.Parse(File.ReadAllText(Path.Combine(dir, "case.json")))!.AsObject();
        var workflow = testCase["workflow"]!.GetValue<string>();
        var shared = testCase["shared_engine"]?.GetValue<bool>() ?? false;
        foreach (var (name, value) in testCase["env"]?.AsObject() ?? new JsonObject())
        {
            Env.Set(name, value?.GetValue<string>() ?? "");
        }
        var runs = new JsonArray();
        var calls = new Calls();
        Live? live = null;
        // A case that restarts keeps its jobs in a store of the runner's, which
        // the next engine is given.
        var restarts = testCase["runs"]!.AsArray().Any(r =>
            new[] { "before", "then" }.Any(k => r?[k] is JsonArray a && a.Any(x => x?["restart"] != null)));

        foreach (var runNode in testCase["runs"]!.AsArray())
        {
            var run = runNode!.AsObject();
            if (live == null || !shared)
            {
                if (live != null) await live.DisposeAsync();
                live = null;
                calls = new Calls();
                var runCalls = calls;
                var store = restarts ? new InMemoryStateStore() : null;
                try
                {
                    live = new Live(() =>
                    {
                        var e = NewEngine(dir, testCase, runCalls);
                        if (store != null) e.SetStateStore(store);
                        return e;
                    });
                }
                catch (Exception e)
                {
                    runs.Add(new JsonObject { ["load_error"] = $"{e.GetType().Name}: {e.Message}" });
                    continue;
                }
            }
            var engine = live.Engine;
            var host = live.Host;

            if (run["diagram"]?.GetValue<bool>() == true)
            {
                runs.Add(new JsonObject { ["diagram"] = await Diagram(engine, workflow) });
                continue;
            }

            if (run["request"] is JsonObject startRequest)
            {
                // The job starts through the HTTP host, as a client would start it.
                var beforeStart = await ActAll(live, run, "before", "", calls);
                var http = await host!.Send(startRequest, "");
                var job = AnsweredJob(http);
                var startResult = new JsonObject
                {
                    ["http"] = http,
                    ["state"] = null,
                    ["stored"] = job == "" ? null : await StoredState(engine, job, false),
                    ["error"] = null,
                };
                calls.WriteTo(startResult);
                if (beforeStart != null) startResult["before"] = beforeStart;
                if (await ActAll(live, run, "then", job, calls) is { } thenStart) startResult["then"] = thenStart;
                runs.Add(startResult);
                continue;
            }

            var input = Plain.Object(run["input"]?.AsObject());
            var inputJobId = input.TryGetValue("job_id", out var ij) ? ij?.ToString() ?? "" : "";
            var before = await ActAll(live, run, "before", inputJobId, calls);
            JsonArray? events = null;
            Task? listener = null;
            using var stopListening = new CancellationTokenSource();
            if (run["events"]?.GetValue<bool>() == true)
            {
                events = new JsonArray();
                var jobId = input.TryGetValue("job_id", out var j) ? j?.ToString() ?? "" : "";
                listener = CollectEvents(engine, jobId, events, stopListening.Token);
                await Task.Delay(50); // subscribed before the run starts
            }

            JsonNode? state = null;
            string? error = null;
            var jobsBefore = await JobIds(engine, workflow);
            try
            {
                state = Dump(await engine.ExecuteSyncAsync(workflow, input));
            }
            catch (Exception e)
            {
                // A failed run throws (the activity's own exception, as .NET code
                // expects) after the engine has stored the job; its state is that job.
                error = $"{e.GetType().Name}: {e.Message}";
                var jobId = input.TryGetValue("job_id", out var given) && given is string s && s != ""
                    ? s
                    : (await JobIds(engine, workflow)).Except(jobsBefore).FirstOrDefault();
                if (jobId != null) state = Dump(await engine.Workflows.GetExecutionStateAsync(jobId));
            }

            JsonNode? stored = null;
            var stateJobId = state?["job_id"]?.GetValue<string>();
            if (!string.IsNullOrEmpty(stateJobId))
            {
                stored = await StoredState(engine, stateJobId, run["wait_async"]?.GetValue<bool>() ?? false);
            }

            if (listener != null)
            {
                // The stream ends at the job's last workflow event.
                await Task.WhenAny(listener, Task.Delay(1000));
                stopListening.Cancel();
                try { await listener; } catch (OperationCanceledException) { }
            }

            var result = new JsonObject
            {
                ["events"] = events,
                ["state"] = state,
                ["stored"] = stored,
                ["error"] = error,
            };
            calls.WriteTo(result);
            if (before != null) result["before"] = before;
            var runJob = string.IsNullOrEmpty(stateJobId) ? inputJobId : stateJobId;
            if (await ActAll(live, run, "then", runJob, calls) is { } then) result["then"] = then;
            runs.Add(result);
        }
        if (live != null) await live.DisposeAsync();
        return runs;
    }

    /// <summary>
    /// The run's engine and HTTP host. A restart replaces them with a new engine on the
    /// same state store, as after a process restart: no replay cache, no claims; call
    /// counts carry on.
    /// </summary>
    sealed class Live : IAsyncDisposable
    {
        private readonly Func<OctopusLiveEngine> _make;
        public OctopusLiveEngine Engine { get; private set; }
        public HttpHost Host { get; private set; }

        public Live(Func<OctopusLiveEngine> make)
        {
            _make = make;
            Engine = make();
            Host = new HttpHost(Engine);
        }

        public async Task Restart()
        {
            await DisposeAsync();
            Engine = _make();
            Host = new HttpHost(Engine);
        }

        public async ValueTask DisposeAsync()
        {
            await Host.DisposeAsync();
            Engine.Dispose();
        }
    }

    /// <summary>A run's <c>before</c> or <c>then</c> actions, in order (README: "Signals, time and HTTP").</summary>
    static async Task<JsonArray?> ActAll(Live live, JsonObject run, string key, string jobId, Calls calls)
    {
        if (run[key] is not JsonArray actions) return null;
        var results = new JsonArray();
        foreach (var action in actions)
        {
            results.Add(await Act(live, action!.AsObject(), jobId, calls));
        }
        return results;
    }

    static async Task<JsonObject> Act(Live live, JsonObject action, string jobId, Calls calls)
    {
        JsonObject result;
        if (action["restart"]?.GetValue<bool>() == true)
        {
            try
            {
                await live.Restart();
            }
            catch (Exception e)
            {
                return new JsonObject { ["load_error"] = $"{e.GetType().Name}: {e.Message}" };
            }
            result = new JsonObject
            {
                ["state"] = null,
                ["stored"] = jobId == "" ? null : await StoredState(live.Engine, jobId, false),
                ["error"] = null,
            };
            calls.WriteTo(result);
            return result;
        }
        var (engine, host) = (live.Engine, live.Host);
        if (action["request"] is JsonObject request)
        {
            var http = await host.Send(request, jobId);
            var settle = action["settle"]?.GetValue<bool>() ?? false;
            result = new JsonObject
            {
                ["http"] = http,
                ["state"] = null,
                ["stored"] = jobId == "" ? null : settle ? await SettledState(engine, jobId) : await StoredState(engine, jobId, false),
                ["error"] = null,
            };
        }
        else if (action["signal"] is JsonObject sig)
        {
            JsonNode? state = null;
            string? error = null;
            try
            {
                state = Dump(await engine.SignalAsync(
                    jobId,
                    sig["name"]?.GetValue<string>() ?? "",
                    Plain.Object(sig["data"]?.AsObject()),
                    Plain.Object(sig["by"]?.AsObject())));
            }
            catch (Exception e)
            {
                error = $"{e.GetType().Name}: {e.Message}";
                if (e is OctopusCoreException { State: { } failed }) state = Dump(failed);
            }
            result = new JsonObject
            {
                ["state"] = state,
                ["stored"] = await StoredState(engine, jobId, false),
                ["error"] = error,
            };
        }
        else if (action["advance_clock_s"] is { } secs)
        {
            // The engine's clock can't be moved: let the time pass.
            await Task.Delay(TimeSpan.FromSeconds(Math.Max(0, secs.GetValue<double>())));
            var stored = await SettledState(engine, jobId);
            result = new JsonObject
            {
                ["state"] = stored?.DeepClone(),
                ["stored"] = stored,
                ["error"] = null,
            };
        }
        else
        {
            return new JsonObject { ["unsupported"] = "this action" };
        }
        calls.WriteTo(result);
        return result;
    }

    /// <summary>The job an answer names in <c>X-Job-ID</c>.</summary>
    static string AnsweredJob(JsonObject http) =>
        http["headers"]?.AsObject()
            .FirstOrDefault(h => string.Equals(h.Key, "X-Job-ID", StringComparison.OrdinalIgnoreCase))
            .Value?.GetValue<string>() ?? "";

    /// <summary>The job once it is no longer AWAITING_SIGNAL, waiting up to 5 s.</summary>
    static async Task<JsonNode?> SettledState(OctopusLiveEngine engine, string jobId)
    {
        var deadline = DateTime.UtcNow + AsyncWait;
        while (true)
        {
            var st = await engine.Workflows.GetExecutionStateAsync(jobId);
            if (st == null || st.Status != ExecutionStatus.AWAITING_SIGNAL || DateTime.UtcNow > deadline) return Dump(st);
            await Task.Delay(20);
        }
    }

    static OctopusLiveEngine NewEngine(string dir, JsonObject testCase, Calls calls)
    {
        var engine = new OctopusLiveEngine(testCase["api_key"]?.GetValue<string>());
        try
        {
            engine.LoadBlueprintFile(Path.Combine(dir, "blueprint.yaml"));
            foreach (var (name, script) in testCase["activities"]!.AsObject())
            {
                var entries = script!.AsArray().Select(e => e!.AsObject()).ToList();
                engine.RegisterActivity(name, async (input, _) =>
                {
                    var n = calls.Record(name);
                    var entry = entries[Math.Min(n, entries.Count - 1)];
                    if (entry["delay_ms"] is { } delay) await Task.Delay(delay.GetValue<int>());
                    if (entry["fail"] is { } fail) throw TypedErrors.Make(entry, fail.GetValue<string>());
                    var output = new Dictionary<string, object>();
                    foreach (var (key, source) in entry["echo"]?.AsObject() ?? new JsonObject())
                    {
                        output[key] = input.TryGetValue(source!.GetValue<string>(), out var v) ? v : null!;
                    }
                    // D43, D45: the bytes of the file whose descriptor is in the source, as text.
                    foreach (var (key, source) in entry["read_file"]?.AsObject() ?? new JsonObject())
                    {
                        input.TryGetValue(source!.GetValue<string>(), out var descriptor);
                        output[key] = Encoding.UTF8.GetString(Octopus.LiveEngine.UploadedFiles.ReadBytes(descriptor!));
                    }
                    foreach (var (key, value) in Plain.Object(entry["return"]?.AsObject()))
                    {
                        output[key] = value;
                    }
                    return output;
                });
            }
            return engine;
        }
        catch
        {
            engine.Dispose();
            throw;
        }
    }

    /// <summary>The job as the state store holds it; with waitAsync, once no step is still ASYNC_DISPATCHED.</summary>
    static async Task<JsonNode?> StoredState(OctopusLiveEngine engine, string jobId, bool waitAsync)
    {
        var deadline = DateTime.UtcNow + AsyncWait;
        while (true)
        {
            ExecutionState? st;
            try
            {
                st = await engine.Workflows.GetExecutionStateAsync(jobId);
            }
            catch
            {
                return null;
            }
            if (st == null) return null;
            var pending = st.Traces.Any(t => t.Status == "ASYNC_DISPATCHED");
            if (!waitAsync || !pending || DateTime.UtcNow > deadline) return Dump(st);
            await Task.Delay(20);
        }
    }

    static async Task<HashSet<string>> JobIds(OctopusLiveEngine engine, string workflow) =>
        (await engine.Workflows.ListExecutionStatesAsync(workflow, 1000)).Select(s => s.JobId).ToHashSet();

    static async Task CollectEvents(OctopusLiveEngine engine, string jobId, JsonArray events, CancellationToken ct)
    {
        await foreach (var ev in engine.Workflows.StreamEventsAsync(jobId, ct))
        {
            lock (events)
            {
                events.Add(new JsonObject { ["event"] = ev.Event, ["data"] = Dump(ev.Data) });
            }
        }
    }

    /// <summary>The visualizer graph with nothing named: {"nodes": [node ids]}.</summary>
    static async Task<JsonObject> Diagram(OctopusLiveEngine engine, string workflow)
    {
        var ids = new JsonArray();
        try
        {
            var graph = Dump(await engine.CompileX6DiagramAsync(workflow));
            foreach (var node in graph?["nodes"]?.AsArray() ?? new JsonArray())
            {
                ids.Add(node?["id"]?.DeepClone());
            }
        }
        catch
        {
            // No graph: no nodes.
        }
        return new JsonObject { ["nodes"] = ids };
    }
}

/// <summary>
/// The engine's HTTP host, in this process on a loopback port, started at the first
/// request (the routes are mounted once the blueprint is loaded).
/// </summary>
sealed class HttpHost : IAsyncDisposable
{
    private readonly OctopusLiveEngine _engine;
    private WebApplication? _app;
    private HttpClient? _client;

    public HttpHost(OctopusLiveEngine engine) => _engine = engine;

    private async Task<HttpClient> Client()
    {
        if (_client != null) return _client;
        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        _app = builder.Build();
        _engine.MountRoutes(_app);
        await _app.StartAsync();
        var address = _app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        _client = new HttpClient { BaseAddress = new Uri(address) };
        return _client;
    }

    /// <summary>Sends a case's request and returns <c>{status, headers, body}</c>.</summary>
    public async Task<JsonObject> Send(JsonObject template, string jobId)
    {
        var request = WithJobId(template, jobId)!.AsObject();
        var url = request["path"]?.GetValue<string>() ?? "/";
        var query = (request["query"]?.AsObject() ?? new JsonObject())
            .Select(q => $"{Uri.EscapeDataString(q.Key)}={Uri.EscapeDataString(Text(q.Value))}")
            .ToList();
        if (query.Count > 0) url += "?" + string.Join("&", query);
        var method = new HttpMethod((request["method"]?.GetValue<string>() ?? "GET").ToUpperInvariant());
        using var message = new HttpRequestMessage(method, url);

        var headers = request["headers"]?.AsObject() ?? new JsonObject();
        byte[]? body = null;
        if (request["raw_body"] is { } raw) body = Encoding.UTF8.GetBytes(raw.GetValue<string>());
        else if (request["body"] is { } json) body = Encoding.UTF8.GetBytes(json.ToJsonString());
        if (body != null)
        {
            message.Content = new ByteArrayContent(body);
            if (request["raw_body"] == null) message.Content.Headers.ContentType = new MediaTypeHeaderValue("application/json");
        }
        foreach (var (name, value) in headers)
        {
            if (string.Equals(name, "Content-Type", StringComparison.OrdinalIgnoreCase))
            {
                if (message.Content != null) message.Content.Headers.ContentType = MediaTypeHeaderValue.Parse(Text(value));
                continue;
            }
            message.Headers.TryAddWithoutValidation(name, Text(value));
        }

        using var response = await (await Client()).SendAsync(message);
        var answerHeaders = new JsonObject();
        foreach (var (name, values) in response.Headers.Concat(response.Content.Headers))
        {
            answerHeaders[name] = string.Join(", ", values);
        }
        var text = await response.Content.ReadAsStringAsync();
        JsonNode? answerBody = null;
        if (text.Length > 0)
        {
            try
            {
                answerBody = JsonNode.Parse(text);
            }
            catch (JsonException)
            {
                answerBody = JsonValue.Create(text);
            }
        }
        return new JsonObject
        {
            ["status"] = (int)response.StatusCode,
            ["headers"] = answerHeaders,
            ["body"] = answerBody,
        };
    }

    private static string Text(JsonNode? v) =>
        v is JsonValue s && s.GetValueKind() == JsonValueKind.String ? s.GetValue<string>() : v?.ToJsonString() ?? "";

    /// <summary><c>{job_id}</c> replaced in every string.</summary>
    private static JsonNode? WithJobId(JsonNode? node, string jobId) => node switch
    {
        JsonObject o => new JsonObject(o.Select(kv => KeyValuePair.Create(kv.Key, WithJobId(kv.Value, jobId)))),
        JsonArray a => new JsonArray(a.Select(i => WithJobId(i, jobId)).ToArray()),
        JsonValue v when v.GetValueKind() == JsonValueKind.String => JsonValue.Create(v.GetValue<string>().Replace("{job_id}", jobId)),
        _ => node?.DeepClone(),
    };

    public async ValueTask DisposeAsync()
    {
        _client?.Dispose();
        if (_app != null)
        {
            await _app.StopAsync();
            await _app.DisposeAsync();
        }
    }
}

/// <summary>
/// Sets an environment variable the core can read: on Unix .NET keeps its own copy of
/// the environment, so the C library's is set too.
/// </summary>
static class Env
{
    public static void Set(string name, string value)
    {
        Environment.SetEnvironmentVariable(name, value);
        if (!OperatingSystem.IsWindows()) setenv(name, value, 1);
    }

    [DllImport("libc")]
    private static extern int setenv(string name, string value, int overwrite);
}

/// <summary>Each activity's call count, and every call in order.</summary>
sealed class Calls
{
    private readonly Dictionary<string, int> _counts = new();
    private readonly List<string> _sequence = new();

    public int Record(string name)
    {
        lock (this)
        {
            var n = _counts.GetValueOrDefault(name);
            _counts[name] = n + 1;
            _sequence.Add(name);
            return n;
        }
    }

    public void WriteTo(JsonObject result)
    {
        lock (this)
        {
            var counts = new JsonObject();
            foreach (var (k, v) in _counts) counts[k] = v;
            result["calls"] = counts;
            result["sequence"] = new JsonArray(_sequence.Select(s => (JsonNode?)s).ToArray());
        }
    }
}

/// <summary>JSON as the plain values an activity sees: long, double, string, bool, lists and dictionaries.</summary>
static class Plain
{
    public static Dictionary<string, object> Object(JsonObject? o)
    {
        var d = new Dictionary<string, object>();
        foreach (var (k, v) in o ?? new JsonObject()) d[k] = Value(v)!;
        return d;
    }

    static object? Value(JsonNode? n) => n switch
    {
        null => null,
        JsonObject o => Object(o),
        JsonArray a => a.Select(Value).ToList(),
        JsonValue v when v.GetValueKind() == JsonValueKind.String => v.GetValue<string>(),
        JsonValue v when v.GetValueKind() == JsonValueKind.True => true,
        JsonValue v when v.GetValueKind() == JsonValueKind.False => false,
        JsonValue v when v.TryGetValue<long>(out var l) => l,
        JsonValue v when v.GetValueKind() == JsonValueKind.Number => v.GetValue<double>(),
        _ => null,
    };
}

/// <summary>
/// The script's failure. With error_type, an exception of a class by that name
/// whose base classes are error_bases, most specific first (D14).
/// </summary>
static class TypedErrors
{
    private static readonly ModuleBuilder Module = AssemblyBuilder
        .DefineDynamicAssembly(new AssemblyName("ConformanceErrors"), AssemblyBuilderAccess.Run)
        .DefineDynamicModule("ConformanceErrors");
    private static readonly Dictionary<string, Type> Types = new();

    public static Exception Make(JsonObject entry, string message)
    {
        if (entry["error_type"] is not { } typeName) return new InvalidOperationException(message);
        var parent = typeof(Exception);
        var bases = entry["error_bases"]?.AsArray().Select(b => b!.GetValue<string>()).Reverse() ?? [];
        foreach (var name in bases.Append(typeName.GetValue<string>()))
        {
            parent = Define(name, parent);
        }
        return (Exception)Activator.CreateInstance(parent, message)!;
    }

    // A class named `name` deriving from `parent`, with a (string message) constructor.
    // Each (name, parent) pair gets its own namespace, so Type.Name stays `name`.
    private static Type Define(string name, Type parent)
    {
        lock (Types)
        {
            var key = $"{name}<{parent.FullName}";
            if (Types.TryGetValue(key, out var existing)) return existing;
            var tb = Module.DefineType($"E{Types.Count}.{name}", TypeAttributes.Public | TypeAttributes.Class, parent);
            var ctor = tb.DefineConstructor(MethodAttributes.Public, CallingConventions.Standard, [typeof(string)]);
            var il = ctor.GetILGenerator();
            il.Emit(OpCodes.Ldarg_0);
            il.Emit(OpCodes.Ldarg_1);
            il.Emit(OpCodes.Call, parent.GetConstructor(BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.Instance, [typeof(string)])!);
            il.Emit(OpCodes.Ret);
            var type = tb.CreateType();
            Types[key] = type;
            return type;
        }
    }
}
