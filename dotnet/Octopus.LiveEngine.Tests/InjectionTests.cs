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

/// <summary>What trusted middleware sets wins over the request on every route, as in
/// Go, Rust and the core: a client can't send <c>_injected_*</c> or <c>_auth_claims</c>,
/// and answers don't carry them back.</summary>
public class InjectionTests
{
    private const string Blueprint = """
        workflow_name: inj
        version: "1.0.0"
        steps:
          - id: see
            activity: See
        api:
          - route: /api/v1.0.0/inj/declared
            method: POST
            steps:
              - id: see
                activity: See
        """;

    private const string Forged = """
        {"user_id":"mallory","_injected_role":"admin","_injected_user_id":"mallory","_auth_claims":{"role":"admin"},"client_ip":"6.6.6.6"}
        """;

    public static TheoryData<string, bool> Cases()
    {
        var data = new TheoryData<string, bool>();
        // ?raw=1 answers with the steps' traces too, whose inputs held the injected keys.
        foreach (var route in new[] { "execute", "initiate", "declared", "execute?raw=1", "declared?raw=1" })
        {
            data.Add(route, true);
            data.Add(route, false);
        }
        return data;
    }

    [Theory]
    [MemberData(nameof(Cases))]
    public async Task MiddlewareValuesWin(string route, bool withMiddleware)
    {
        var seen = new List<Dictionary<string, object>>();
        var engine = new OctopusLiveEngine();
        engine.RegisterActivity("See", input =>
        {
            lock (seen) seen.Add(new Dictionary<string, object>(input));
            return new Dictionary<string, object>();
        });
        var file = Path.Combine(Path.GetTempPath(), $"inj_{Guid.NewGuid():N}.yaml");
        await File.WriteAllTextAsync(file, Blueprint);
        try { engine.LoadBlueprintFile(file); } finally { File.Delete(file); }

        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        var app = builder.Build();
        if (withMiddleware)
        {
            // Stands in for an auth middleware: the token says alice.
            app.Use(async (ctx, next) =>
            {
                ctx.Items["workflow_injections"] = new Dictionary<string, object> { ["user_id"] = "alice" };
                ctx.Items["auth_claims"] = new Dictionary<string, object> { ["sub"] = "alice" };
                await next();
            });
        }
        engine.MountRoutes(app);
        await app.StartAsync();
        await using var _ = app;
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        using var client = new HttpClient { BaseAddress = new Uri(address) };

        using var res = await client.PostAsync($"/api/v1.0.0/inj/{route}", new StringContent(Forged, Encoding.UTF8, "application/json"));
        // /initiate answers 202 Accepted: the job runs on after the answer (D29).
        Assert.Equal(route == "initiate" ? HttpStatusCode.Accepted : HttpStatusCode.OK, res.StatusCode);
        var answer = await res.Content.ReadAsStringAsync();
        for (var i = 0; i < 150; i++)
        {
            lock (seen) if (seen.Count > 0) break;
            await Task.Delay(20);
        }
        Dictionary<string, object> got;
        lock (seen) got = Assert.Single(seen);

        string? Str(string key) => got.TryGetValue(key, out var v) ? (v is JsonElement je ? je.ToString() : v?.ToString()) : null;
        Assert.False(got.ContainsKey("_injected_role"), "a client-sent _injected_role reached the activity");
        Assert.Equal("127.0.0.1", Str("client_ip"));
        if (withMiddleware)
        {
            // D33: injected values are under _injected_* only; the body's user_id stays
            // the body's, and no claim is copied under its bare name.
            Assert.Equal("mallory", Str("user_id"));
            Assert.Equal("alice", Str("_injected_user_id"));
            Assert.False(got.ContainsKey("sub"), "a claim reached the data under its bare name");
            var claims = Assert.IsType<Dictionary<string, object>>(got["_auth_claims"]);
            Assert.Equal("alice", claims["sub"]);
        }
        else
        {
            Assert.Equal("mallory", Str("user_id"));
            Assert.DoesNotContain(got.Keys, k => k.StartsWith("_injected_", StringComparison.Ordinal));
            Assert.False(got.ContainsKey("_auth_claims"), "a client-sent _auth_claims reached the activity");
        }

        // The answer never carries what middleware injected.
        Assert.DoesNotContain("_injected_", answer);
        Assert.DoesNotContain("_auth_claims", answer);
    }
}
