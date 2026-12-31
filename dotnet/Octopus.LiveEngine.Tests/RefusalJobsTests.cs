using System.Net;
using System.Text;
using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Xunit;

namespace Octopus.LiveEngine.Tests;

/// <summary>
/// D48: a request a middleware refuses is a job of its own (job-mw-...), with the
/// guard's error and code, listed with the other jobs. The answer carries its ID, and
/// the audit listed first records it (the tutorial's D12).
/// </summary>
public class RefusalJobsTests
{
    private const string Blueprint = @"workflow_name: shop
version: ""1.0.0""
middlewares:
  - name: ResponseAuditMiddleware
    activity: Audit
  - name: ApiKeyAuthMiddleware
    includes: [/api/orders*]
    config:
      api_keys: [k1]
api:
  - route: /api/orders
    method: POST
    steps:
      - id: order
        activity: Order
        is_output: true
";

    [Fact]
    public async Task A_refusal_is_a_job_of_its_own()
    {
        var audits = new List<Dictionary<string, object>>();
        var octopus = new OctopusLiveEngine();
        var path = Path.Combine(Directory.CreateTempSubdirectory("octopus-refusal-").FullName, "shop.yaml");
        await File.WriteAllTextAsync(path, Blueprint);
        octopus.LoadBlueprintFile(path);
        octopus.RegisterActivity("Order", _ => new Dictionary<string, object> { ["ok"] = true });
        octopus.RegisterActivity("Audit", input =>
        {
            lock (audits) audits.Add(input);
            return new Dictionary<string, object>();
        });

        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        await using var app = builder.Build();
        octopus.MountRoutes(app);
        await app.StartAsync();
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        using var client = new HttpClient { BaseAddress = new Uri(address) };

        async Task<HttpResponseMessage> Order(string? key)
        {
            var req = new HttpRequestMessage(HttpMethod.Post, "/api/orders")
            {
                Content = new StringContent("{}", Encoding.UTF8, "application/json"),
            };
            if (key != null) req.Headers.Add("X-API-Key", key);
            return await client.SendAsync(req);
        }

        using var refused = await Order("wrong");
        Assert.Equal(HttpStatusCode.Unauthorized, refused.StatusCode);
        var jobId = refused.Headers.GetValues("X-Job-ID").Single();
        Assert.StartsWith("job-mw-", jobId);

        // The audit listed first saw the refusal, with its job.
        for (var i = 0; i < 100 && audits.Count == 0; i++) await Task.Delay(20);
        lock (audits)
        {
            var audit = Assert.Single(audits);
            Assert.Equal(jobId, audit["job_id"]?.ToString());
        }

        // Listed with the other jobs, failed with the guard's error and code.
        var jobs = await client.GetStringAsync("/api/v1.0.0/shop/jobs");
        using (var doc = JsonDocument.Parse(jobs))
        {
            var listed = doc.RootElement.EnumerateArray().Where(j => j.GetProperty("job_id").GetString() == jobId).ToList();
            var job = Assert.Single(listed);
            Assert.Equal("FAILED", job.GetProperty("status").GetString());
            Assert.Equal(401, job.GetProperty("status_code").GetInt32());
            Assert.Equal("/api/orders", job.GetProperty("route").GetString());
        }
        var status = await client.GetStringAsync($"/api/v1.0.0/shop/status/{jobId}");
        using (var doc = JsonDocument.Parse(status))
        {
            Assert.Equal("FAILED", doc.RootElement.GetProperty("status").GetString());
            Assert.Equal("ingress_guards", doc.RootElement.GetProperty("current_step_id").GetString());
        }

        // Each refusal is a job of its own; a request let through is the route's job.
        using var again = await Order(null);
        Assert.NotEqual(jobId, again.Headers.GetValues("X-Job-ID").Single());
        using var ok = await Order("k1");
        Assert.Equal(HttpStatusCode.OK, ok.StatusCode);
        var okId = ok.Headers.GetValues("X-Job-ID").Single();
        Assert.DoesNotContain("job-mw-", okId);

        // The tutorial's D31: the refusal's diagram draws the guards failed, though the
        // guard has no exceptions entry; the request let through draws them passed.
        async Task<string?> GuardsDrawn(string id)
        {
            var graph = await client.GetStringAsync($"/api/v1.0.0/shop/diagram/x6?job_id={id}&route=/api/orders&method=POST");
            using var doc = JsonDocument.Parse(graph);
            return doc.RootElement.GetProperty("nodes").EnumerateArray()
                .Single(n => n.GetProperty("id").GetString() == "node__ingress_guards")
                .GetProperty("data").GetProperty("status").GetString();
        }
        Assert.Equal("FAILED", await GuardsDrawn(jobId));
        Assert.Equal("COMPLETED", await GuardsDrawn(okId));

        await app.StopAsync();
        octopus.Dispose();
    }
}
