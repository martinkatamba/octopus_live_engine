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
}
