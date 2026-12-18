using System.Net;
using System.Text;
using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.AspNetCore.Http;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Octopus.LiveEngine.Domain.Models;
using Octopus.LiveEngine.Domain.Services;
using Xunit;

namespace Octopus.LiveEngine.Tests;

/// <summary>D30: who called, and how. The caller in the audit and in activities, and
/// <c>auth: any</c>, through the routes.</summary>
public class D30CallerTests
{
    private const string Secret = "change-me";

    // decisions.md, D30 "Either credential", with an audit.
    private static string Blueprint(string auth, string auditConfig = "") => $$"""
        workflow_name: checkout
        version: "1.0.0"
        {{auth}}
        middlewares:
          - name: ResponseAuditMiddleware
            activity: Audit
        {{auditConfig}}
          - name: BearerAuthAndClaimsMiddleware
            includes: [/api/v1/checkout/*, /api/v1/account/*]
            excludes: [/api/v1/checkout/quote]
            config: {jwt_secret: {{Secret}}}
          - name: ApiKeyAuthMiddleware
            includes: [/api/v1/checkout/*, /api/v1/partner/*]
            config:
              api_keys: {partner-acme: k-91be42}
        steps:
          - id: who
            activity: Who
        api:
          - route: /api/v1/checkout/orders
            method: POST
            steps:
              - id: who
                activity: Who
                is_output: true
          - route: /api/v1/checkout/quote
            method: POST
            steps:
              - id: who
                activity: Who
                is_output: true
          - route: /api/v1/catalog
            method: GET
            steps:
              - id: who
                activity: Who
                is_output: true
        """;

    private static string Token(Dictionary<string, object> claims)
    {
        static string B64(byte[] b) => Convert.ToBase64String(b).TrimEnd('=').Replace('+', '-').Replace('/', '_');
        var head = B64(Encoding.UTF8.GetBytes("{\"alg\":\"HS256\",\"typ\":\"JWT\"}"));
        var body = B64(JsonSerializer.SerializeToUtf8Bytes(claims));
        using var hmac = new System.Security.Cryptography.HMACSHA256(Encoding.UTF8.GetBytes(Secret));
        var sig = B64(hmac.ComputeHash(Encoding.UTF8.GetBytes($"{head}.{body}")));
        return $"Bearer {head}.{body}.{sig}";
    }

    private sealed class App : IAsyncDisposable
    {
        public readonly List<Dictionary<string, object>> Audits = new();
        public readonly List<Dictionary<string, object>> Inputs = new();
        private WebApplication? _app;
        public HttpClient Client = null!;

        public static async Task<App> StartAsync(string yaml, Action<OctopusLiveEngine>? setup = null)
        {
            var app = new App();
            var engine = new OctopusLiveEngine();
            engine.RegisterActivity("Audit", input =>
            {
                lock (app.Audits) app.Audits.Add(new Dictionary<string, object>(input));
                return new Dictionary<string, object>();
            });
            engine.RegisterActivity("Who", input =>
            {
                lock (app.Inputs) app.Inputs.Add(new Dictionary<string, object>(input));
                var output = new Dictionary<string, object>();
                foreach (var k in new[] { "_injected_auth", "_injected_client_id", "client_id", "auth" })
                {
                    if (input.TryGetValue(k, out var v) && v != null) output[k] = v;
                }
                return output;
            });
            setup?.Invoke(engine);
            var file = Path.Combine(Path.GetTempPath(), $"d30_{Guid.NewGuid():N}.yaml");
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

        public async Task<(HttpStatusCode Code, JsonElement Body)> Call(HttpMethod method, string path, params (string, string)[] headers)
        {
            using var req = new HttpRequestMessage(method, path);
            if (method != HttpMethod.Get)
                req.Content = new StringContent("{\"client_id\":\"from-body\"}", Encoding.UTF8, "application/json");
            foreach (var (k, v) in headers) req.Headers.TryAddWithoutValidation(k, v);
            using var res = await Client.SendAsync(req);
            var text = await res.Content.ReadAsStringAsync();
            var body = string.IsNullOrEmpty(text) ? default : JsonDocument.Parse(text).RootElement.Clone();
            return (res.StatusCode, body);
        }

        public Task<(HttpStatusCode Code, JsonElement Body)> Post(string path, params (string, string)[] headers) =>
            Call(HttpMethod.Post, path, headers);

        public Dictionary<string, object> LastAudit()
        {
            lock (Audits) return Audits[^1];
        }

        public async ValueTask DisposeAsync()
        {
            Client.Dispose();
            if (_app != null) await _app.DisposeAsync();
        }
    }

    private static string? Text(Dictionary<string, object> d, string key) =>
        d.TryGetValue(key, out var v) ? v?.ToString() : null;

    [Fact]
    public async Task TheAuditRecordsTheCallerAndNoCustomerTier()
    {
        await using var app = await App.StartAsync(Blueprint(""));
        var jwt = Token(new() { ["sub"] = "u-1", ["customer_tier"] = "GOLD" });
        var (code, _) = await app.Post("/api/v1/checkout/orders", ("X-API-Key", "k-91be42"), ("Authorization", jwt));
        Assert.Equal(HttpStatusCode.OK, code);
        var audit = app.LastAudit();
        Assert.Equal(
            new[] { "auth", "client_id", "duration_ms", "job_id", "method", "route", "status_code", "user_id" },
            audit.Keys.OrderBy(k => k, StringComparer.Ordinal).ToArray());
        // Under all, both ran; the API key middleware came last.
        Assert.Equal("api_key", Text(audit, "auth"));
        Assert.Equal("partner-acme", Text(audit, "client_id"));
        Assert.Equal("u-1", Text(audit, "user_id"));
        Assert.StartsWith("job_", Text(audit, "job_id"));
    }

    [Fact]
    public async Task AuditFieldsDeclareThePayload()
    {
        await using var app = await App.StartAsync(Blueprint("auth: any",
            "    config:\n      fields: [route, client_id, \"claim:customer_tier\", \"header:X-Request-ID\", \"query:channel\"]"));
        var jwt = Token(new() { ["sub"] = "u-1", ["customer_tier"] = "GOLD" });
        await app.Post("/api/v1/checkout/orders?channel=web", ("Authorization", jwt), ("X-Request-ID", "r-9"));
        var audit = app.LastAudit();
        Assert.Equal(5, audit.Count);
        Assert.Equal("GOLD", Text(audit, "customer_tier"));
        Assert.Equal("r-9", Text(audit, "X-Request-ID"));
        Assert.Equal("web", Text(audit, "channel"));
        Assert.Null(Text(audit, "client_id"));
    }

    [Fact]
    public async Task AuthAnyTakesEitherCredential()
    {
        await using var app = await App.StartAsync(Blueprint("auth: any"));
        var jwt = ("Authorization", Token(new() { ["sub"] = "u-1" }));
        var key = ("X-API-Key", "k-91be42");

        var none = await app.Post("/api/v1/checkout/orders");
        Assert.Equal(HttpStatusCode.Unauthorized, none.Code);
        Assert.Equal(
            "Authentication required: send an Authorization bearer token or an X-API-Key header",
            none.Body.GetProperty("detail").GetString());

        var byKey = await app.Post("/api/v1/checkout/orders", key);
        Assert.Equal(HttpStatusCode.OK, byKey.Code);
        // Activities get the caller as _injected_* only.
        Assert.Equal("api_key", byKey.Body.GetProperty("_injected_auth").GetString());
        Assert.Equal("partner-acme", byKey.Body.GetProperty("_injected_client_id").GetString());
        Assert.Equal("from-body", byKey.Body.GetProperty("client_id").GetString());
        Assert.False(byKey.Body.TryGetProperty("auth", out _));

        var byJwt = await app.Post("/api/v1/checkout/orders", jwt);
        Assert.Equal(HttpStatusCode.OK, byJwt.Code);
        Assert.Equal("jwt", byJwt.Body.GetProperty("_injected_auth").GetString());
        Assert.Equal("u-1", Text(app.LastAudit(), "user_id"));

        Assert.Equal(HttpStatusCode.BadRequest, (await app.Post("/api/v1/checkout/orders", jwt, key)).Code);

        var quote = await app.Post("/api/v1/checkout/quote", jwt);
        Assert.Equal(HttpStatusCode.Unauthorized, quote.Code);
        Assert.Equal("Authentication required: send an X-API-Key header", quote.Body.GetProperty("detail").GetString());
        Assert.Equal(HttpStatusCode.OK, (await app.Post("/api/v1/checkout/quote", key)).Code);
        Assert.Equal(HttpStatusCode.OK, (await app.Call(HttpMethod.Get, "/api/v1/catalog")).Code);
        Assert.Equal(HttpStatusCode.Unauthorized, (await app.Post("/api/v1/checkout/orders", ("X-API-Key", "nope"))).Code);
    }

    [Fact]
    public async Task ExecuteGivesActivitiesTheCaller()
    {
        await using var app = await App.StartAsync(Blueprint("auth: any").Replace(
            "    includes: [/api/v1/checkout/*, /api/v1/partner/*]\n", ""));
        var (code, body) = await app.Post("/api/v1.0.0/checkout/execute", ("X-API-Key", "k-91be42"));
        Assert.Equal(HttpStatusCode.OK, code);
        Dictionary<string, object> input;
        lock (app.Inputs) input = app.Inputs[^1];
        Assert.Equal("api_key", Text(input, "_injected_auth"));
        Assert.Equal("partner-acme", Text(input, "_injected_client_id"));
        Assert.Equal("from-body", Text(input, "client_id"));
        // The answer is the job's data, which never shows injected values.
        Assert.DoesNotContain("_injected_auth", body.ToString());
    }

    private sealed class SessionAuth : IOctopusMiddleware
    {
        public Task<bool> InvokeAsync(HttpContext context)
        {
            if (context.Request.Headers.Cookie.ToString() == "session=s-1")
            {
                context.Items["auth"] = "session";
                context.Items["user_id"] = "u-7";
            }
            return Task.FromResult(true);
        }
    }

    [Fact]
    public async Task ACustomMiddlewareRegisteredAsAuthTakesPart()
    {
        const string yaml = """
            workflow_name: session
            version: "1.0.0"
            auth: any
            middlewares:
              - name: SessionAuth
            api:
              - route: /api/v1/me
                method: GET
                steps:
                  - id: who
                    activity: Who
                    is_output: true
            """;
        await using var app = await App.StartAsync(yaml, engine =>
            engine.RegisterCustomMiddleware("SessionAuth", (_, _, _) => new SessionAuth(), auth: true, credential: "a session cookie"));
        var refused = await app.Call(HttpMethod.Get, "/api/v1/me");
        Assert.Equal(HttpStatusCode.Unauthorized, refused.Code);
        Assert.Equal("Authentication required: send a session cookie", refused.Body.GetProperty("detail").GetString());
        var ok = await app.Call(HttpMethod.Get, "/api/v1/me", ("Cookie", "session=s-1"));
        Assert.Equal(HttpStatusCode.OK, ok.Code);
        Assert.Equal("session", ok.Body.GetProperty("_injected_auth").GetString());
    }

    [Fact]
    public async Task D30SettingsAreCheckedAtLoad()
    {
        var engine = new OctopusLiveEngine();
        var file = Path.Combine(Path.GetTempPath(), $"d30_{Guid.NewGuid():N}.yaml");
        await File.WriteAllTextAsync(file, Blueprint("auth: either"));
        try
        {
            var err = Assert.ThrowsAny<Exception>(() => engine.LoadBlueprintFile(file));
            Assert.Contains("auth must be all or any", err.Message);
        }
        finally { File.Delete(file); }
    }
}
