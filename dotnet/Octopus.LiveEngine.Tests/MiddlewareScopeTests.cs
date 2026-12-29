using System.Collections.Concurrent;
using System.Net;
using System.Text;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Xunit;

namespace Octopus.LiveEngine.Tests;

/// <summary>
/// Middlewares are the app's (D46): every blueprint's middleware runs where its paths
/// say, whichever workflow the route belongs to (the .NET tutorial's D14); a refused
/// request is seen by the middlewares before the one that refused it (D15); and a
/// <c>post-request</c> entry keeps to its <c>includes</c> (D16).
/// </summary>
public class MiddlewareScopeTests
{
    private const string Reports = """
        workflow_name: reports
        api:
          - route: /api/reports
            method: POST
            steps:
              - id: step_report
                activity: Report
                is_output: true
        """;

    private static string Shop(string middlewares) => $"""
        workflow_name: shop
        middlewares:
        {middlewares}
        api:
          - route: /api/orders
            method: POST
            steps:
              - id: step_order
                activity: Order
                is_output: true
          - route: /api/catalog
            method: GET
            steps:
              - id: step_catalog
                activity: Catalog
                is_output: true
        """;

    private sealed class Server : IAsyncDisposable
    {
        public required OctopusLiveEngine Engine { get; init; }
        public required WebApplication App { get; init; }
        public required HttpClient Client { get; init; }
        public required ConcurrentQueue<(string Route, int Status)> Audit { get; init; }
        public required ConcurrentQueue<string> Metered { get; init; }

        public async ValueTask DisposeAsync()
        {
            Client.Dispose();
            await App.DisposeAsync();
            await Engine.DisposeAsync();
        }

        public Task<HttpResponseMessage> Post(string path, string? key = null)
        {
            var req = new HttpRequestMessage(HttpMethod.Post, path) { Content = new StringContent("{}", Encoding.UTF8, "application/json") };
            if (key != null) req.Headers.Add("X-API-Key", key);
            return Client.SendAsync(req);
        }

        public Task<HttpResponseMessage> Get(string path) => Client.GetAsync(path);
    }

    private static async Task<Server> Start(params string[] blueprints)
    {
        var engine = new OctopusLiveEngine();
        var audit = new ConcurrentQueue<(string, int)>();
        var metered = new ConcurrentQueue<string>();
        foreach (var name in new[] { "Report", "Order", "Catalog" })
        {
            engine.RegisterActivity(name, _ => new Dictionary<string, object> { ["done"] = name });
        }
        engine.RegisterActivity("RecordAudit", input =>
        {
            audit.Enqueue((input["route"]?.ToString() ?? "", Convert.ToInt32(input["status_code"])));
            return new Dictionary<string, object>();
        });
        engine.RegisterActivity("MeterUsage", input =>
        {
            metered.Enqueue(input["route"]?.ToString() ?? "");
            return new Dictionary<string, object>();
        });
        var dir = Directory.CreateTempSubdirectory("octopus_mw_").FullName;
        try
        {
            for (var i = 0; i < blueprints.Length; i++) File.WriteAllText(Path.Combine(dir, $"bp{i}.yaml"), blueprints[i]);
            engine.LoadBlueprintsFromDirectory(dir);
        }
        finally
        {
            Directory.Delete(dir, recursive: true);
        }

        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        var app = builder.Build();
        engine.MountRoutes(app);
        await app.StartAsync();
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        return new Server
        {
            Engine = engine,
            App = app,
            Client = new HttpClient { BaseAddress = new Uri(address) },
            Audit = audit,
            Metered = metered,
        };
    }

    [Fact]
    public async Task A_blueprints_middleware_guards_another_workflows_route()
    {
        await using var api = await Start(Reports, Shop("""
              - name: ApiKeyAuthMiddleware
                includes: [/api/orders*, /api/reports*]
                config:
                  api_keys: [k1]
            """));

        Assert.Equal(HttpStatusCode.Unauthorized, (await api.Post("/api/reports")).StatusCode);
        Assert.Equal(HttpStatusCode.OK, (await api.Post("/api/reports", "k1")).StatusCode);
        Assert.Equal(HttpStatusCode.Unauthorized, (await api.Post("/api/orders")).StatusCode);
        Assert.Equal(HttpStatusCode.OK, (await api.Get("/api/catalog")).StatusCode);
    }

    [Fact]
    public async Task Two_blueprints_declaring_one_middleware_each_guard_their_own_paths()
    {
        var reports = Reports.Replace("api:\n", """
            middlewares:
              - name: ApiKeyAuthMiddleware
                includes: [/api/reports*]
                config:
                  api_keys: [k2]
            api:

            """);
        await using var api = await Start(reports, Shop("""
              - name: ApiKeyAuthMiddleware
                includes: [/api/orders*]
                config:
                  api_keys: [k1]
            """));

        Assert.Equal(HttpStatusCode.OK, (await api.Post("/api/orders", "k1")).StatusCode);
        Assert.Equal(HttpStatusCode.Unauthorized, (await api.Post("/api/orders", "k2")).StatusCode);
        Assert.Equal(HttpStatusCode.OK, (await api.Post("/api/reports", "k2")).StatusCode);
        Assert.Equal(HttpStatusCode.Unauthorized, (await api.Post("/api/reports", "k1")).StatusCode);
    }

    [Fact]
    public async Task An_audit_listed_first_records_a_refused_request()
    {
        await using var api = await Start(Shop("""
              - name: ResponseAuditMiddleware
                type: post-request
                activity: RecordAudit
                async: false
              - name: ApiKeyAuthMiddleware
                includes: [/api/orders*]
                config:
                  api_keys: [k1]
            """));

        Assert.Equal(HttpStatusCode.Unauthorized, (await api.Post("/api/orders")).StatusCode);
        Assert.Equal(HttpStatusCode.OK, (await api.Post("/api/orders", "k1")).StatusCode);
        Assert.Equal(new[] { ("/api/orders", 401), ("/api/orders", 200) }, api.Audit.ToArray());
    }

    [Fact]
    public async Task A_post_request_entry_keeps_to_its_includes()
    {
        await using var api = await Start(Shop("""
              - name: MeterPartnerUsage
                type: post-request
                activity: MeterUsage
                async: false
                includes: [/api/orders*]
            """));

        Assert.Equal(HttpStatusCode.OK, (await api.Get("/api/catalog")).StatusCode);
        Assert.Equal(HttpStatusCode.OK, (await api.Post("/api/orders")).StatusCode);
        Assert.Equal(new[] { "/api/orders" }, api.Metered.ToArray());
    }
}
