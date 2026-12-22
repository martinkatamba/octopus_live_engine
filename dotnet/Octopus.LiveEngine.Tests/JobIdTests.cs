using System.Net;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Octopus.LiveEngine.Domain.Services;
using Xunit;

namespace Octopus.LiveEngine.Tests;

/// <summary>D16 over HTTP: a job started without a <c>job_id</c> gets <c>job_</c> and a
/// version 4 UUID.</summary>
public class JobIdTests
{
    private static readonly Regex D16 = new("^job_[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$");

    private const string Blueprint = """
        workflow_name: ids
        version: "1.0.0"
        steps:
          - id: step_hello
            activity: Hello
        api:
          - route: /api/ids/hello
            method: POST
            steps:
              - id: step_hello
                activity: Hello
                is_output: true
        """;

    [Fact]
    public void NewJobIdIsD16()
    {
        var ids = Enumerable.Range(0, 50).Select(_ => JobIds.NewJobId()).ToHashSet();
        Assert.Equal(50, ids.Count);
        Assert.All(ids, id => Assert.Matches(D16, id));
    }

    [Fact]
    public async Task HttpJobsWithoutAJobIdGetD16Ids()
    {
        var engine = new OctopusLiveEngine();
        engine.RegisterActivity("Hello", _ => new Dictionary<string, object> { ["hello"] = "world" });
        var path = Path.Combine(Path.GetTempPath(), $"ids_{Guid.NewGuid():N}.yaml");
        await File.WriteAllTextAsync(path, Blueprint);
        try { engine.LoadBlueprintFile(path); } finally { File.Delete(path); }

        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        var app = builder.Build();
        engine.MountRoutes(app);
        await app.StartAsync();
        await using var _ = app;
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        using var client = new HttpClient { BaseAddress = new Uri(address) };
        static StringContent Json(string body) => new(body, Encoding.UTF8, "application/json");

        // A declared route.
        using var routed = await client.PostAsync("/api/ids/hello", Json("{}"));
        Assert.Equal(HttpStatusCode.OK, routed.StatusCode);
        var routeId = routed.Headers.GetValues("X-Job-ID").Single();
        Assert.Matches(D16, routeId);

        // /initiate.
        using var initiated = await client.PostAsync("/api/v1.0.0/ids/initiate", Json("{}"));
        Assert.Equal(HttpStatusCode.Accepted, initiated.StatusCode);
        var initiatedId = JsonDocument.Parse(await initiated.Content.ReadAsStringAsync()).RootElement.GetProperty("job_id").GetString()!;
        Assert.Matches(D16, initiatedId);
        Assert.Equal(initiatedId, initiated.Headers.GetValues("X-Job-ID").Single());

        // The IDs are the stored jobs'.
        foreach (var id in new[] { routeId, initiatedId })
        {
            Domain.Models.ExecutionState? state = null;
            for (var i = 0; i < 50 && state == null; i++)
            {
                state = await engine.Workflows.GetExecutionStateAsync(id);
                if (state == null) await Task.Delay(20);
            }
            Assert.NotNull(state);
        }

        // A job_id the client sends is still used.
        using var own = await client.PostAsync("/api/ids/hello", Json("{\"job_id\": \"client-job-1\"}"));
        Assert.Equal("client-job-1", own.Headers.GetValues("X-Job-ID").Single());
    }

    private const string Orders = """
        workflow_name: orders
        version: "1.0.0"
        steps:
          - id: step_place
            activity: Place
        api:
          - route: /api/orders
            method: POST
            steps:
              - id: step_place
                activity: Place
                is_output: true
          - route: /api/orders/{order}
            method: PUT
            steps:
              - id: step_place
                activity: Place
                is_output: true
          - route: /api/refunds
            method: POST
            steps:
              - id: step_place
                activity: Place
                is_output: true
        """;

    private static async Task<(WebApplication App, HttpClient Client, OctopusLiveEngine Engine)> OrdersApp(string blueprint = Orders, Action<OctopusLiveEngine>? setup = null)
    {
        var engine = new OctopusLiveEngine();
        setup?.Invoke(engine);
        engine.RegisterActivity("Place", input =>
        {
            if (input.TryGetValue("item", out var item) && item?.ToString() == "boom")
            {
                throw new InvalidOperationException("out of stock");
            }
            return new Dictionary<string, object> { ["placed"] = input.TryGetValue("item", out var i) ? i : "" };
        });
        var path = Path.Combine(Path.GetTempPath(), $"orders_{Guid.NewGuid():N}.yaml");
        await File.WriteAllTextAsync(path, blueprint);
        try { engine.LoadBlueprintFile(path); } finally { File.Delete(path); }

        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        var app = builder.Build();
        engine.MountRoutes(app);
        await app.StartAsync();
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        return (app, new HttpClient { BaseAddress = new Uri(address) }, engine);
    }

    private static async Task<HttpResponseMessage> Send(HttpClient client, HttpMethod method, string path, string body, params (string Name, string Value)[] headers)
    {
        var req = new HttpRequestMessage(method, path) { Content = new StringContent(body, Encoding.UTF8, "application/json") };
        foreach (var (name, value) in headers) req.Headers.Add(name, value);
        return await client.SendAsync(req);
    }

    /// <summary>D32: a job ID comes from X-Job-ID or the body's job_id only.</summary>
    [Fact]
    public async Task TracingHeadersAndTheQueryNeverNameAJob()
    {
        var (app, client, _) = await OrdersApp();
        await using var _app = app;
        using var _client = client;

        foreach (var header in new[] { "X-Request-ID", "X-Correlation-ID" })
        {
            using var traced = await Send(client, HttpMethod.Post, "/api/orders", "{\"item\":\"tea\"}", (header, "trace-1"));
            Assert.Equal(HttpStatusCode.OK, traced.StatusCode);
            Assert.Matches(D16, traced.Headers.GetValues("X-Job-ID").Single());
        }

        using var queried = await Send(client, HttpMethod.Post, "/api/orders?job_id=query-1", "{\"item\":\"tea\"}");
        Assert.Equal(HttpStatusCode.OK, queried.StatusCode);
        Assert.Matches(D16, queried.Headers.GetValues("X-Job-ID").Single());

        using var executed = await Send(client, HttpMethod.Post, "/api/v1.0.0/orders/execute", "{\"item\":\"tea\"}", ("X-Request-ID", "trace-2"));
        Assert.Matches(D16, executed.Headers.GetValues("X-Job-ID").Single());

        using var initiated = await Send(client, HttpMethod.Post, "/api/v1.0.0/orders/initiate", "{\"item\":\"tea\"}", ("X-Correlation-ID", "trace-3"));
        Assert.Equal(HttpStatusCode.Accepted, initiated.StatusCode);
        Assert.Matches(D16, initiated.Headers.GetValues("X-Job-ID").Single());

        using var body = await Send(client, HttpMethod.Put, "/api/orders/o-1", "{\"item\":\"tea\",\"job_id\":\"body-1\"}");
        Assert.Equal("body-1", body.Headers.GetValues("X-Job-ID").Single());
    }

    /// <summary>D32: a repeat replays only the same request; others are refused, and the
    /// stored job is never overwritten.</summary>
    [Fact]
    public async Task ARepeatedJobIdReplaysOnlyTheSameRequest()
    {
        var (app, client, engine) = await OrdersApp();
        await using var _app = app;
        using var _client = client;
        var id = ("X-Job-ID", "order-7");

        using var first = await Send(client, HttpMethod.Post, "/api/orders", "{\"item\":\"tea\"}", id);
        Assert.Equal(HttpStatusCode.OK, first.StatusCode);
        var stored = await engine.Workflows.GetExecutionStateAsync("order-7");
        Assert.NotNull(stored);

        using var again = await Send(client, HttpMethod.Post, "/api/orders", "{\"item\":\"tea\"}", id, ("X-Forwarded-For", "10.9.9.9"));
        Assert.Equal(HttpStatusCode.OK, again.StatusCode);
        Assert.Contains("tea", await again.Content.ReadAsStringAsync());

        using var changed = await Send(client, HttpMethod.Post, "/api/orders", "{\"item\":\"coffee\"}", id);
        Assert.Equal((HttpStatusCode)422, changed.StatusCode);
        var refusal = JsonDocument.Parse(await changed.Content.ReadAsStringAsync()).RootElement;
        Assert.Equal("JobIdReused", refusal.GetProperty("error").GetString());
        Assert.Equal(JsonValueKind.Null, refusal.GetProperty("status").ValueKind);
        Assert.DoesNotContain("tea", refusal.GetRawText());
        Assert.False(changed.Headers.Contains("X-Execution-Status"));

        using var otherRoute = await Send(client, HttpMethod.Post, "/api/refunds", "{\"item\":\"tea\"}", id);
        Assert.Equal(HttpStatusCode.Conflict, otherRoute.StatusCode);
        Assert.Contains("JobIdInUse", await otherRoute.Content.ReadAsStringAsync());

        using var executed = await Send(client, HttpMethod.Post, "/api/v1.0.0/orders/execute", "{\"item\":\"tea\"}", id);
        Assert.Equal(HttpStatusCode.Conflict, executed.StatusCode);

        using var initiated = await Send(client, HttpMethod.Post, "/api/v1.0.0/orders/initiate", "{\"item\":\"tea\"}", id);
        Assert.Equal(HttpStatusCode.Conflict, initiated.StatusCode);
        Assert.Contains("JobIdInUse", await initiated.Content.ReadAsStringAsync());
        Assert.Equal("order-7", initiated.Headers.GetValues("X-Job-ID").Single());

        // The stored job is the first request's, untouched by the replay or the refusals.
        var after = await engine.Workflows.GetExecutionStateAsync("order-7");
        Assert.NotNull(after);
        Assert.Equal(stored!.ClientHost, after!.ClientHost);
        Assert.Equal(stored.DurationMs, after.DurationMs);
        Assert.Equal(stored.Status, after.Status);
        Assert.Equal("/api/orders", after.Route);
    }

    /// <summary>D32: a failed job's repeat replays its failure and leaves it stored as it was.</summary>
    [Fact]
    public async Task AFailedJobReplaysItsFailure()
    {
        var (app, client, engine) = await OrdersApp();
        await using var _app = app;
        using var _client = client;
        var id = ("X-Job-ID", "order-boom");

        using var first = await Send(client, HttpMethod.Post, "/api/orders", "{\"item\":\"boom\"}", id);
        Assert.Equal(HttpStatusCode.InternalServerError, first.StatusCode);
        var firstBody = JsonDocument.Parse(await first.Content.ReadAsStringAsync()).RootElement;
        var stored = await engine.Workflows.GetExecutionStateAsync("order-boom");
        Assert.NotNull(stored);

        using var again = await Send(client, HttpMethod.Post, "/api/orders", "{\"item\":\"boom\"}", id, ("X-Forwarded-For", "10.9.9.9"));
        Assert.Equal(HttpStatusCode.InternalServerError, again.StatusCode);
        var againBody = JsonDocument.Parse(await again.Content.ReadAsStringAsync()).RootElement;
        Assert.Equal(firstBody.GetProperty("error").GetString(), againBody.GetProperty("error").GetString());
        Assert.Equal(firstBody.GetProperty("detail").GetString(), againBody.GetProperty("detail").GetString());

        var after = await engine.Workflows.GetExecutionStateAsync("order-boom");
        Assert.Equal(stored!.ErrorType, after!.ErrorType);
        Assert.Equal(stored.ClientHost, after.ClientHost);
        Assert.Equal(stored.DurationMs, after.DurationMs);
    }

    /// <summary>D32: a middleware refusal naming another's job doesn't overwrite it.</summary>
    [Fact]
    public async Task ARefusedRequestLeavesTheNamedJobAlone()
    {
        // A middleware registered in code: its refusals are the SDK's, which store a
        // failed job (the core's built-ins store none).
        var (app, client, engine) = await OrdersApp(
            Orders + "\nmiddlewares:\n  - name: KeyGate\n",
            e => e.CustomMiddlewares["KeyGate"] = (_, executor, dispatcher) =>
                new ApiKeyAuthMiddleware(new[] { "k-1" }, null, null, null, executor, asyncDispatcher: dispatcher));
        await using var _app = app;
        using var _client = client;

        using var first = await Send(client, HttpMethod.Post, "/api/orders", "{\"item\":\"tea\"}", ("X-Job-ID", "order-9"), ("X-API-Key", "k-1"));
        Assert.Equal(HttpStatusCode.OK, first.StatusCode);
        using var refused = await Send(client, HttpMethod.Post, "/api/orders", "{\"item\":\"tea\"}", ("X-Job-ID", "order-9"));
        Assert.True((int)refused.StatusCode >= 400);
        await Task.Delay(100);

        var after = await engine.Workflows.GetExecutionStateAsync("order-9");
        Assert.Equal(Domain.Models.ExecutionStatus.COMPLETED, after!.Status);
    }
}
