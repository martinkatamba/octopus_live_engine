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

/// <summary>A middleware listed by bare name (<c>- CorrelationIdMiddleware</c>) is that
/// middleware with its defaults, beside entries written as mappings.</summary>
public class BareMiddlewareNameTests
{
    private const string Blueprint = """
        workflow_name: bare_mw
        version: "1.0.0"
        middlewares:
          - CorrelationIdMiddleware
          - name: RateLimitMiddleware
            limit: 1
        api:
          - route: /api/v1/bare
            method: POST
            steps:
              - id: step_echo
                activity: Echo
                is_output: true
        """;

    private static async Task<OctopusLiveEngine> Load()
    {
        var engine = new OctopusLiveEngine();
        engine.RegisterActivity("Echo", _ => new Dictionary<string, object> { ["ok"] = true });
        var path = Path.Combine(Path.GetTempPath(), $"bare_mw_{Guid.NewGuid():N}.yaml");
        await File.WriteAllTextAsync(path, Blueprint);
        try
        {
            engine.LoadBlueprintFile(path);
        }
        finally
        {
            File.Delete(path);
        }
        return engine;
    }

    [Fact]
    public async Task ABareNameLoadsBesideAMapping()
    {
        var engine = await Load();
        var bp = await engine.BlueprintRepo.GetBlueprintAsync("bare_mw");
        Assert.NotNull(bp);
        Assert.Equal(2, bp!.Middlewares.Count);
        Assert.Equal("CorrelationIdMiddleware", bp.Middlewares[0].Name);
        Assert.Equal("RateLimitMiddleware", bp.Middlewares[1].Name);
        Assert.Equal(1, bp.Middlewares[1].Limit);
    }

    [Fact]
    public async Task BothMiddlewaresRunOverHttp()
    {
        var engine = await Load();
        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        var app = builder.Build();
        engine.MountRoutes(app);
        await app.StartAsync();
        await using var _ = app;
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        using var client = new HttpClient { BaseAddress = new Uri(address) };

        using var first = await client.PostAsync("/api/v1/bare", new StringContent("{}", Encoding.UTF8, "application/json"));
        Assert.Equal(HttpStatusCode.OK, first.StatusCode);
        Assert.True(first.Headers.Contains("X-Correlation-ID"));

        using var second = await client.PostAsync("/api/v1/bare", new StringContent("{}", Encoding.UTF8, "application/json"));
        Assert.Equal(HttpStatusCode.TooManyRequests, second.StatusCode);
    }
}
