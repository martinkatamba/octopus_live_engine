using System.Text;
using Microsoft.AspNetCore.Http;
using Octopus.LiveEngine.Domain.Models;
using Octopus.LiveEngine.Domain.Services;

namespace Octopus.LiveEngine.Core;

/// <summary>A middleware that also acts once the handler has answered (a response audit, a cache).</summary>
public interface IPostResponseMiddleware
{
    Task ProcessPostAsync(HttpContext context, object? responseData, int statusCode, double durationMs, ExecutionState state);
}

/// <summary>
/// A built-in middleware run by the core (decision D11): the core makes the check,
/// applies the blueprint's <c>exceptions:</c> and runs their activities; this class
/// moves the request to it and applies its decision (headers, request context, or
/// the answer that stops the request).
/// </summary>
internal sealed class CoreMiddleware : IOctopusMiddleware, IPostResponseMiddleware
{
    // What middleware and handlers leave on the request, as the core names it: the
    // caller (D30) is auth, client_id and user_id, and its roles (D31), which the
    // role check reads.
    private static readonly string[] ContextKeys =
        { "auth_claims", "workflow_injections", "correlation_id", "job_id", "auth", "client_id", "user_id", "roles" };

    // The middleware's own handle, or else its link in the engine's chain.
    private readonly CoreMiddlewareHandle? _handle;
    private readonly int _link = -1;
    private readonly CorePipelineManager _pipeline;
    private const string RequestKey = "octopus_core_middleware_request";

    /// <summary>What a middleware that refused a request answered, for the ones before it (D15).</summary>
    internal const string RefusalBodyKey = "octopus_refusal_body";

    /// <summary>
    /// Set on a request to a route with <c>files</c>: no middleware is given its body, which
    /// the route reads itself, up to its cap (the tutorial's D29).
    /// </summary>
    internal const string FilesRouteKey = "octopus_files_route";

    // The body as text, once a middleware has read it, for the ones after it.
    private const string BodyKey = "octopus_core_middleware_body";

    // Whether this built-in checks the body: the payload check, under any of the names the
    // core gives it. The others decide on the headers, the path and the caller, so a
    // request they refuse is answered without reading its body (the tutorial's D29).
    private readonly bool _readsBody;

    public string Name { get; }

    internal CoreMiddleware(string name, CoreMiddlewareHandle handle, CorePipelineManager pipeline)
    {
        Name = name;
        _handle = handle;
        _pipeline = pipeline;
        _readsBody = Domain.Services.MiddlewareFactory.IsPayloadCheck(name);
    }

    /// <summary>The <paramref name="link"/>-th middleware of the engine's chain (every blueprint's).</summary>
    internal CoreMiddleware(string name, int link, CorePipelineManager pipeline)
    {
        Name = name;
        _link = link;
        _pipeline = pipeline;
        _readsBody = Domain.Services.MiddlewareFactory.IsPayloadCheck(name);
    }

    private string Before(string requestJson)
    {
        if (_handle == null) return _pipeline.Core.MiddlewareBefore(_link, requestJson);
        var status = NativeMethods.octopus_middleware_run_before(Ptr, requestJson, out var buf);
        var text = NativeMethods.Take(buf);
        GC.KeepAlive(_handle);
        if (status != NativeMethods.OK) throw CoreEngine.LastError(status);
        return text;
    }

    private void After(string requestJson, string responseJson)
    {
        if (_handle == null)
        {
            _pipeline.Core.MiddlewareAfter(_link, requestJson, responseJson);
            return;
        }
        var status = NativeMethods.octopus_middleware_run_after(Ptr, requestJson, responseJson);
        GC.KeepAlive(_handle);
        if (status != NativeMethods.OK) throw CoreEngine.LastError(status);
    }

    public async Task<bool> InvokeAsync(HttpContext context)
    {
        var request = await RequestAsync(context);
        var decision = CoreJson.ParseObject(Before(CoreJson.Write(request)));
        if (decision.TryGetValue("headers", out var h) && h is Dictionary<string, object> headers)
        {
            foreach (var (k, v) in headers) context.Response.Headers[k] = v?.ToString() ?? "";
        }
        if (decision.TryGetValue("respond", out var r) && r is Dictionary<string, object> respond)
        {
            context.Response.StatusCode = respond.TryGetValue("status", out var s) ? Convert.ToInt32(s) : 500;
            context.Response.ContentType = respond.TryGetValue("content_type", out var ct) ? ct?.ToString() : "application/json";
            var body = respond.TryGetValue("body", out var b) ? b?.ToString() ?? "" : "";
            context.Items[RefusalBodyKey] = body;
            await context.Response.WriteAsync(body);
            return false;
        }
        if (decision.TryGetValue("context", out var c) && c is Dictionary<string, object> values)
        {
            foreach (var (k, v) in values) context.Items[k] = v;
        }
        context.Items[RequestKey + ":" + Name + ":" + _link] = request;
        return true;
    }

    public Task ProcessPostAsync(HttpContext context, object? responseData, int statusCode, double durationMs, ExecutionState state)
    {
        if (context.Items[RequestKey + ":" + Name + ":" + _link] is not Dictionary<string, object> request) return Task.CompletedTask;
        // What the handler left on the request, as the core's `after` reads it.
        // The caller (D30) is what the auth middleware recorded.
        var ctx = Context(context);
        if (!string.IsNullOrEmpty(state.JobId)) ctx.TryAdd("job_id", state.JobId);
        request["context"] = ctx;
        var response = new Dictionary<string, object>
        {
            ["status"] = statusCode,
            ["body"] = responseData is string s ? s : CoreJson.Write(responseData),
            ["duration_ms"] = durationMs,
        };
        After(CoreJson.Write(request), CoreJson.Write(response));
        return Task.CompletedTask;
    }

    private IntPtr Ptr
    {
        get
        {
            ObjectDisposedException.ThrowIf(_handle!.IsClosed, this);
            return _handle.DangerousGetHandle();
        }
    }

    private static Dictionary<string, object> Context(HttpContext context)
    {
        var values = new Dictionary<string, object>();
        foreach (var key in ContextKeys)
        {
            if (context.Items.TryGetValue(key, out var v) && v != null) values[key] = v;
        }
        return values;
    }

    private async Task<Dictionary<string, object>> RequestAsync(HttpContext context)
    {
        var req = context.Request;
        var headers = new Dictionary<string, object>(StringComparer.OrdinalIgnoreCase);
        foreach (var (k, v) in req.Headers) headers[k] = v.ToString();
        var query = new Dictionary<string, object>();
        foreach (var (k, v) in req.Query) query[k] = v.Select(x => (object)(x ?? "")).ToList();

        var body = "";
        if (_readsBody && !context.Items.ContainsKey(FilesRouteKey)
            && (HttpMethods.IsPost(req.Method) || HttpMethods.IsPut(req.Method) || HttpMethods.IsPatch(req.Method)))
        {
            if (context.Items[BodyKey] is string read)
            {
                body = read;
            }
            else
            {
                // The handler reads the body again after the chain.
                req.EnableBuffering();
                using var reader = new StreamReader(req.Body, Encoding.UTF8, leaveOpen: true);
                body = await reader.ReadToEndAsync(context.RequestAborted);
                req.Body.Position = 0;
                context.Items[BodyKey] = body;
            }
        }

        return new Dictionary<string, object>
        {
            ["method"] = req.Method,
            ["path"] = req.Path.Value ?? "",
            ["headers"] = headers,
            ["query"] = query,
            ["client_ip"] = _pipeline.ClientIp(context),
            ["body"] = body,
            ["context"] = Context(context),
        };
    }
}
