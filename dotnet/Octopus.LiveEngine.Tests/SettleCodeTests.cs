using System.Net;
using System.Text;
using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Octopus.LiveEngine.Adapters.Outbound;
using Octopus.LiveEngine.Domain.Models;
using Xunit;

namespace Octopus.LiveEngine.Tests;

/// <summary>D29: a <c>settle</c> step's <c>status_code</c> is what a declared route answers,
/// a 204 goes out with no body, and the job lists report the code each job was answered
/// with and the step that settled it.</summary>
public class SettleCodeTests
{
    private const string Blueprint = """
        workflow_name: orders
        version: "1.0.0"
        api:
          - route: /api/v1/orders
            method: POST
            status_code: 201
            steps:
              - id: check_total
                condition:
                  field: total
                  operator: less_than_or_equal
                  value: 0
                  then_steps:
                    - id: mark
                      activity: Mark
                      is_output: true
                    - id: finish_zero_order
                      settle: true
                      status_code: 200
              - id: charge
                activity: Charge
                is_output: true
          - route: /api/v1/orders/cancel
            method: POST
            steps:
              - id: cancel
                activity: Mark
              - id: cancelled
                settle: true
                status_code: 204
          - route: /api/v1/orders/fail
            method: POST
            steps:
              - id: explode
                activity: Explode
        """;

    private static async Task<(WebApplication App, HttpClient Client)> Serve(bool hostStore = false)
    {
        var engine = new OctopusLiveEngine();
        if (hostStore) engine.SetStateStore(new InMemoryStateStore());
        engine.RegisterActivity("Mark", _ => new Dictionary<string, object> { ["marked"] = true });
        engine.RegisterActivity("Charge", _ => new Dictionary<string, object> { ["charged"] = true });
        engine.RegisterActivity("Explode", (Func<Dictionary<string, object>, Dictionary<string, object>>)(_ => throw new InvalidOperationException("boom")));
        var file = Path.Combine(Path.GetTempPath(), $"orders_{Guid.NewGuid():N}.yaml");
        await File.WriteAllTextAsync(file, Blueprint);
        try { engine.LoadBlueprintFile(file); } finally { File.Delete(file); }

        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        var app = builder.Build();
        engine.MountRoutes(app);
        await app.StartAsync();
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        return (app, new HttpClient { BaseAddress = new Uri(address) });
    }

    private static Task<HttpResponseMessage> Post(HttpClient client, string path, string body) =>
        client.PostAsync(path, new StringContent(body, Encoding.UTF8, "application/json"));

    /// <summary>The job's item in <c>/api/jobs</c> and <c>/api/visualizer/jobs</c>; both must agree.</summary>
    private static async Task<JsonElement> Listed(HttpClient client, string jobId)
    {
        var found = new List<JsonElement>();
        foreach (var path in new[] { "/api/jobs", "/api/visualizer/jobs", "/api/v1.0.0/orders/jobs" })
        {
            using var res = await client.GetAsync(path);
            Assert.Equal(HttpStatusCode.OK, res.StatusCode);
            var items = JsonDocument.Parse(await res.Content.ReadAsStringAsync()).RootElement;
            found.Add(items.EnumerateArray().Single(i => i.GetProperty("job_id").GetString() == jobId).Clone());
        }
        Assert.Equal(found[0].GetRawText(), found[1].GetRawText());
        Assert.Equal(found[0].GetRawText(), found[2].GetRawText());
        return found[0];
    }

    private static string JobId(HttpResponseMessage res) => res.Headers.GetValues("X-Job-ID").Single();

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task ASettledOrderAnswersWithTheSettleCodeAndIsListedSo(bool hostStore)
    {
        var (app, client) = await Serve(hostStore);
        await using var _ = app;
        using var __ = client;

        using (var res = await Post(client, "/api/v1/orders", """{"total":0}"""))
        {
            Assert.Equal(HttpStatusCode.OK, res.StatusCode);
            Assert.True(JsonDocument.Parse(await res.Content.ReadAsStringAsync()).RootElement.GetProperty("marked").GetBoolean());
            var item = await Listed(client, JobId(res));
            Assert.Equal(200, item.GetProperty("status_code").GetInt32());
            Assert.Equal("COMPLETED", item.GetProperty("status").GetString());
            Assert.Equal("finish_zero_order", item.GetProperty("settled_by").GetString());
            // The names this SDK listed before stay.
            Assert.Equal("/api/v1/orders", item.GetProperty("route_id").GetString());
            Assert.Equal("POST", item.GetProperty("route_method").GetString());
            Assert.True(item.TryGetProperty("execution_time_ms", out var _));
        }

        // A placed order: the route's 201, listed as 201 rather than 200.
        using (var res = await Post(client, "/api/v1/orders", """{"total":10}"""))
        {
            Assert.Equal(HttpStatusCode.Created, res.StatusCode);
            var item = await Listed(client, JobId(res));
            Assert.Equal(201, item.GetProperty("status_code").GetInt32());
            Assert.Equal(JsonValueKind.Null, item.GetProperty("settled_by").ValueKind);
        }

        // ?raw=1 answers with the same code.
        using (var res = await Post(client, "/api/v1/orders?raw=1", """{"total":0}"""))
        {
            Assert.Equal(HttpStatusCode.OK, res.StatusCode);
        }
    }

    [Fact]
    public async Task A204SettleAnswersWithNoBody()
    {
        var (app, client) = await Serve();
        await using var _ = app;
        using var __ = client;

        using var res = await Post(client, "/api/v1/orders/cancel", "{}");
        Assert.Equal(HttpStatusCode.NoContent, res.StatusCode);
        Assert.Empty(await res.Content.ReadAsByteArrayAsync());
        Assert.Null(res.Content.Headers.ContentType);
        var item = await Listed(client, JobId(res));
        Assert.Equal(204, item.GetProperty("status_code").GetInt32());
        Assert.Equal("cancelled", item.GetProperty("settled_by").GetString());
    }

    [Fact]
    public async Task AFailedJobIsListedWithTheCodeItWasAnsweredWith()
    {
        var (app, client) = await Serve();
        await using var _ = app;
        using var __ = client;

        using var res = await Post(client, "/api/v1/orders/fail", "{}");
        Assert.Equal(HttpStatusCode.InternalServerError, res.StatusCode);
        var item = await Listed(client, JobId(res));
        Assert.Equal(500, item.GetProperty("status_code").GetInt32());
        Assert.Equal("FAILED", item.GetProperty("status").GetString());
    }

    [Fact]
    public async Task ASettleCodeOutsideTwoHundredsIsRefusedAtLoad()
    {
        var engine = new OctopusLiveEngine();
        var file = Path.Combine(Path.GetTempPath(), $"bad_{Guid.NewGuid():N}.yaml");
        await File.WriteAllTextAsync(file, """
            workflow_name: bad_settle
            version: "1.0.0"
            api:
              - route: /api/v1/bad
                method: POST
                steps:
                  - id: stop
                    settle: true
                    status_code: 404
            """);
        try
        {
            // The core checks it as the blueprint loads, naming the step.
            var ex = Assert.ThrowsAny<Exception>(() => engine.LoadBlueprintFile(file));
            Assert.Contains("stop", ex.Message);
            Assert.Contains("200 to 299", ex.Message);
        }
        finally { File.Delete(file); }
    }

    [Fact]
    public async Task ACodeBuiltSettleStepCarriesItsCodeToTheCore()
    {
        var engine = new OctopusLiveEngine();
        engine.RegisterActivity("Mark", _ => new Dictionary<string, object> { ["marked"] = true });
        var endpoint = new ApiEndpointConfig
        {
            Route = "/api/v1/accept",
            Method = "POST",
            Steps =
            {
                new WorkflowStep { Id = "mark", Activity = "Mark" },
                new WorkflowStep { Id = "accepted", Settle = true, StatusCode = 202 },
            },
        };
        await engine.RegisterBlueprintAsync(new WorkflowBlueprint
        {
            WorkflowName = "accept",
            Version = "1.0.0",
            Api = { endpoint },
        });

        var state = await engine.Workflows.ExecuteEndpointSyncAsync(
            "accept", endpoint, endpoint.Route, endpoint.Method, new Dictionary<string, object>());
        Assert.Equal(202, state.StatusCode);
        // Read back from the core, the job keeps it.
        Assert.Equal(202, (await engine.Workflows.GetExecutionStateAsync(state.JobId))!.StatusCode);
    }
}
