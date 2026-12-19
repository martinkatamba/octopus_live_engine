using System.Net;
using System.Security.Cryptography;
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

/// <summary>D31: roles for API keys, keys a lookup activity finds, and no roles a
/// client sets itself, through the routes.</summary>
public class D31RolesTests
{
    // Partners call with API keys; /admin needs the admin role.
    private static string Blueprint(string keys, string activity = "") => $$"""
        workflow_name: partners
        version: "1.0.0"
        middlewares:
          - name: ResponseAuditMiddleware
            activity: Audit
            config: {fields: [route, client_id, roles]}
          - name: ApiKeyAuthMiddleware
        {{activity}}
            config:
              header_name: X-API-Key
        {{keys}}
          - name: RoleAuthorizationMiddleware
            includes: [/api/v1/partner/admin]
            config:
              required_roles: [admin]
        api:
          - route: /api/v1/partner/orders
            method: POST
            steps:
              - id: who
                activity: Who
                is_output: true
          - route: /api/v1/partner/admin
            method: POST
            steps:
              - id: who
                activity: Who
                is_output: true
        """;

    private const string StaticKeys = """
              api_keys:
                back-office: {key: k-2c71d0, roles: [admin]}
                web: k-7f3a9c
        """;

    private const string Lookup = "    activity: VerifyApiKey";

    private sealed class App : IAsyncDisposable
    {
        public readonly List<Dictionary<string, object>> Audits = new();
        public readonly List<Dictionary<string, object>> Lookups = new();
        private WebApplication? _app;
        private OctopusLiveEngine? _engine;
        public HttpClient Client = null!;

        public static async Task<App> StartAsync(string yaml, Func<Dictionary<string, object>, Dictionary<string, object>>? verify = null)
        {
            var app = new App();
            var engine = app._engine = new OctopusLiveEngine();
            engine.RegisterActivity("Audit", input =>
            {
                lock (app.Audits) app.Audits.Add(new Dictionary<string, object>(input));
                return new Dictionary<string, object>();
            });
            engine.RegisterActivity("Who", input =>
            {
                var output = new Dictionary<string, object>();
                foreach (var k in new[] { "_injected_auth", "_injected_client_id", "_injected_roles" })
                {
                    if (input.TryGetValue(k, out var v) && v != null) output[k] = v;
                }
                return output;
            });
            if (verify != null)
            {
                engine.RegisterActivity("VerifyApiKey", input =>
                {
                    lock (app.Lookups) app.Lookups.Add(new Dictionary<string, object>(input));
                    return verify(input);
                });
            }
            var file = Path.Combine(Path.GetTempPath(), $"d31_{Guid.NewGuid():N}.yaml");
            await File.WriteAllTextAsync(file, yaml);
            try { engine.LoadBlueprintFile(file); } finally { File.Delete(file); }

            var builder = WebApplication.CreateBuilder();
            builder.Logging.ClearProviders();
            builder.WebHost.UseUrls("http://127.0.0.1:0");
            app._app = builder.Build();
            engine.MountRoutes(app._app);
            await app._app.StartAsync();
            var address = app._app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
            app.Client = new HttpClient { BaseAddress = new Uri(address) };
            return app;
        }

        public async Task<(HttpStatusCode Code, JsonElement Body)> Post(string path, params (string, string)[] headers)
        {
            using var req = new HttpRequestMessage(HttpMethod.Post, path)
            {
                Content = new StringContent("{\"roles\":\"from-body\"}", Encoding.UTF8, "application/json"),
            };
            foreach (var (k, v) in headers) req.Headers.TryAddWithoutValidation(k, v);
            using var res = await Client.SendAsync(req);
            var text = await res.Content.ReadAsStringAsync();
            var body = string.IsNullOrEmpty(text) ? default : JsonDocument.Parse(text).RootElement.Clone();
            return (res.StatusCode, body);
        }

        public async ValueTask DisposeAsync()
        {
            Client.Dispose();
            if (_app != null) await _app.DisposeAsync();
            _engine?.Dispose();
        }
    }

    private static string Roles(JsonElement body) =>
        string.Join(",", body.GetProperty("_injected_roles").EnumerateArray().Select(r => r.GetString()));

    [Fact]
    public async Task ANamedKeysRolesPassTheRoleCheckAndReachActivities()
    {
        await using var app = await App.StartAsync(Blueprint(StaticKeys));
        var (code, body) = await app.Post("/api/v1/partner/admin", ("X-API-Key", "k-2c71d0"));
        Assert.Equal(HttpStatusCode.OK, code);
        Assert.Equal("back-office", body.GetProperty("_injected_client_id").GetString());
        Assert.Equal("admin", Roles(body));
        lock (app.Audits) Assert.Contains("admin", JsonSerializer.Serialize(app.Audits[^1]["roles"]));

        // A key without roles is refused, whatever header it sends.
        (code, _) = await app.Post("/api/v1/partner/admin", ("X-API-Key", "k-7f3a9c"), ("X-User-Roles", "admin"));
        Assert.Equal(HttpStatusCode.Forbidden, code);
        (code, body) = await app.Post("/api/v1/partner/orders", ("X-API-Key", "k-7f3a9c"));
        Assert.Equal(HttpStatusCode.OK, code);
        Assert.Equal("", Roles(body));
    }

    private static Dictionary<string, object> PartnerAcme(Dictionary<string, object> input)
    {
        var known = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes("k-91be42"))).ToLowerInvariant();
        if (Equals(input.GetValueOrDefault("key_sha256")?.ToString(), known))
            return new() { ["client_id"] = "partner-acme", ["roles"] = new List<object> { "admin" } };
        return new() { ["client_id"] = null! };
    }

    [Fact]
    public async Task ALookupActivityFindsKeysNoStaticKeyMatches()
    {
        await using var app = await App.StartAsync(Blueprint(StaticKeys, Lookup), PartnerAcme);
        var (code, body) = await app.Post("/api/v1/partner/admin", ("X-API-Key", "k-91be42"));
        Assert.Equal(HttpStatusCode.OK, code);
        Assert.Equal("partner-acme", body.GetProperty("_injected_client_id").GetString());
        Assert.Equal("admin", Roles(body));
        Dictionary<string, object> got;
        lock (app.Lookups) got = app.Lookups[0];
        Assert.Equal("X-API-Key", got["header"]?.ToString());
        Assert.Equal("/api/v1/partner/admin", got["route"]?.ToString());
        Assert.DoesNotContain("k-91be42", JsonSerializer.Serialize(got));

        // Static keys first; an unknown key is a wrong key.
        (code, _) = await app.Post("/api/v1/partner/orders", ("X-API-Key", "k-7f3a9c"));
        Assert.Equal(HttpStatusCode.OK, code);
        lock (app.Lookups) Assert.Single(app.Lookups);
        (code, body) = await app.Post("/api/v1/partner/orders", ("X-API-Key", "k-nope"));
        Assert.Equal(HttpStatusCode.Unauthorized, code);
        Assert.Equal("InvalidApiKeyException", body.GetProperty("error").GetString());
    }

    [Fact]
    public async Task AFailingLookupActivityAnswers503()
    {
        await using var app = await App.StartAsync(Blueprint("", Lookup),
            _ => throw new InvalidOperationException("database down"));
        var (code, body) = await app.Post("/api/v1/partner/orders", ("X-API-Key", "k-1"));
        Assert.Equal(HttpStatusCode.ServiceUnavailable, code);
        Assert.Equal("ApiKeyLookupFailed", body.GetProperty("error").GetString());
        Assert.DoesNotContain("database down", body.ToString());
    }
}
