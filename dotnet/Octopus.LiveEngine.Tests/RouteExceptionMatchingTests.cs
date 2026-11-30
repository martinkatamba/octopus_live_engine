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

/// <summary>D8 on a declared route: a step's <c>exceptions</c> entry matches the error's
/// type name, or a case-insensitive substring of its message.</summary>
public class RouteExceptionMatchingTests
{
    private const string Blueprint = """
        workflow_name: d8_route
        version: "1.0.0"
        api:
          - route: /api/v1/d8
            method: POST
            steps:
              - id: step_check
                activity: Check
                is_output: true
                exceptions:
                  - exception: Name Is Required
                    code: 400
                    message: Tell us your name
                  - exception: InvalidOperationException
                    code: 409
                    message: Conflict
        """;

    private static async Task<(WebApplication App, HttpClient Client)> Serve()
    {
        var engine = new OctopusLiveEngine();
        engine.RegisterActivity("Check", input =>
        {
            if (input.ContainsKey("conflict")) throw new InvalidOperationException("busy");
            if (!input.ContainsKey("name")) throw new ArgumentException("name is required");
            return new Dictionary<string, object> { ["ok"] = true };
        });
        var path = Path.Combine(Path.GetTempPath(), $"d8_route_{Guid.NewGuid():N}.yaml");
        await File.WriteAllTextAsync(path, Blueprint);
        engine.LoadBlueprintFile(path);
        File.Delete(path);

        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        var app = builder.Build();
        engine.MountRoutes(app);
        await app.StartAsync();
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        return (app, new HttpClient { BaseAddress = new Uri(address) });
    }

    private static async Task<(HttpStatusCode, string)> Post(HttpClient client, string body)
    {
        using var res = await client.PostAsync("/api/v1/d8", new StringContent(body, Encoding.UTF8, "application/json"));
        return (res.StatusCode, await res.Content.ReadAsStringAsync());
    }

    [Fact]
    public async Task AnEntryMatchesTheMessageOrTheTypeName()
    {
        var (app, client) = await Serve();
        await using var _ = app;
        using var __ = client;

        var (code, body) = await Post(client, "{}");
        Assert.Equal(HttpStatusCode.BadRequest, code);
        Assert.Contains("Tell us your name", body);

        (code, body) = await Post(client, """{"name": "ada", "conflict": true}""");
        Assert.Equal(HttpStatusCode.Conflict, code);
        Assert.Contains("Conflict", body);

        (code, body) = await Post(client, """{"name": "ada"}""");
        Assert.Equal(HttpStatusCode.OK, code);
        Assert.Contains("ok", body);
    }
}
