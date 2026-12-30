using System.Text;
using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.AspNetCore.Http;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Xunit;

namespace Octopus.LiveEngine.Tests;

/// <summary>
/// D47: on a declared route, ?raw=1 answers with the job's data and step traces only
/// for a caller the tooling rule lets in. Anyone else gets the route's normal answer,
/// as without ?raw (the tutorial's D27: any caller could read what the route hides).
/// </summary>
public class RawNeedsToolingTests
{
    private const string Blueprint = @"workflow_name: orders
version: ""1.0.0""
api:
  - route: /api/orders
    method: POST
    steps:
      - id: reserve
        activity: Reserve
      - id: confirm
        activity: Confirm
        is_output: true
";

    private const string Remote = "203.0.113.9";

    private static async Task<(WebApplication App, HttpClient Client, OctopusLiveEngine Engine)> Serve(
        string? apiKey = null, EngineOptions? options = null)
    {
        options ??= new EngineOptions();
        // The test client is local; through a trusted proxy it stands for a remote one.
        options.TrustedProxies.Add("127.0.0.1");
        var octopus = new OctopusLiveEngine(apiKey, options: options);
        var path = Path.Combine(Directory.CreateTempSubdirectory("octopus-raw-").FullName, "orders.yaml");
        await File.WriteAllTextAsync(path, Blueprint);
        octopus.LoadBlueprintFile(path);
        octopus.RegisterActivity("Reserve", _ => new Dictionary<string, object> { ["reservation_id"] = "res-1", ["stock_left"] = 7 });
        octopus.RegisterActivity("Confirm", _ => new Dictionary<string, object> { ["order_id"] = "o-1" });

        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        var app = builder.Build();
        octopus.MountRoutes(app);
        await app.StartAsync();
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        return (app, new HttpClient { BaseAddress = new Uri(address) }, octopus);
    }

    private static async Task<bool> IsRaw(HttpClient client, string? forwardedFor = null, string? key = null, string? staff = null)
    {
        using var req = new HttpRequestMessage(HttpMethod.Post, "/api/orders?raw=1")
        {
            Content = new StringContent("{}", Encoding.UTF8, "application/json"),
        };
        if (forwardedFor != null) req.Headers.Add("X-Forwarded-For", forwardedFor);
        if (key != null) req.Headers.Add("X-API-Key", key);
        if (staff != null) req.Headers.Add("X-Staff", staff);
        using var res = await client.SendAsync(req);
        var text = await res.Content.ReadAsStringAsync();
        Assert.True(res.IsSuccessStatusCode, text);
        using var doc = JsonDocument.Parse(text);
        if (doc.RootElement.TryGetProperty("traces", out _)) return true;
        // The normal answer: the output step's, and nothing the route hides.
        Assert.Equal("o-1", doc.RootElement.GetProperty("order_id").GetString());
        Assert.DoesNotContain("stock_left", text);
        Assert.DoesNotContain("res-1", text);
        return false;
    }

    private static async Task Stop((WebApplication App, HttpClient Client, OctopusLiveEngine Engine) s)
    {
        s.Client.Dispose();
        await s.App.DisposeAsync();
        s.Engine.Dispose();
    }

    [Fact]
    public async Task A_caller_the_tooling_rule_refuses_gets_the_normal_answer()
    {
        var s = await Serve();
        try
        {
            Assert.False(await IsRaw(s.Client, forwardedFor: Remote));
        }
        finally { await Stop(s); }
    }

    [Fact]
    public async Task A_caller_the_tooling_rule_lets_in_gets_the_raw_answer()
    {
        var local = await Serve();
        try { Assert.True(await IsRaw(local.Client)); }
        finally { await Stop(local); }

        var keyed = await Serve("k");
        try { Assert.True(await IsRaw(keyed.Client, forwardedFor: Remote, key: "k")); }
        finally { await Stop(keyed); }

        var open = await Serve(options: new EngineOptions { Tooling = ToolingAccess.Open });
        try { Assert.True(await IsRaw(open.Client, forwardedFor: Remote)); }
        finally { await Stop(open); }
    }

    [Fact]
    public async Task With_the_tooling_disabled_no_one_gets_the_raw_answer()
    {
        var s = await Serve(options: new EngineOptions { Tooling = ToolingAccess.Disabled });
        try { Assert.False(await IsRaw(s.Client)); }
        finally { await Stop(s); }
    }

    [Fact]
    public async Task A_tooling_authorizer_decides_the_raw_answer()
    {
        var s = await Serve(options: new EngineOptions
        {
            ToolingAuthorizer = ctx => ctx.Request.Headers["X-Staff"] == "yes",
        });
        try
        {
            Assert.True(await IsRaw(s.Client, forwardedFor: Remote, staff: "yes"));
            Assert.False(await IsRaw(s.Client));
        }
        finally { await Stop(s); }
    }
}
