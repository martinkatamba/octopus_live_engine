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

/// <summary>
/// Secrets and the job store set in code: the .NET tutorial's D13 (the core read its
/// secrets only from the native environment) and D17 (the store's file couldn't be set
/// in code). The values are the process's, so this class runs with the other one that
/// sets OCTOPUS_JWT_SECRET, never beside it.
/// </summary>
[Collection("OctopusJwtSecretEnv")]
public class SecretsAndStoreTests
{
    private const string Shop = """
        workflow_name: shop
        middlewares:
          - name: BearerAuthAndClaimsMiddleware
            includes: [/api/account*]
          - name: ApiKeyAuthMiddleware
            includes: [/api/partner*]
        api:
          - route: /api/account
            method: GET
            steps:
              - id: step_me
                activity: Me
                is_output: true
          - route: /api/partner
            method: GET
            steps:
              - id: step_me
                activity: Me
                is_output: true
          - route: /api/open
            method: GET
            steps:
              - id: step_me
                activity: Me
                is_output: true
        """;

    private static string B64(byte[] b) => Convert.ToBase64String(b).TrimEnd('=').Replace('+', '-').Replace('/', '_');

    private static string Token(string secret)
    {
        var claims = new Dictionary<string, object> { ["sub"] = "alice", ["exp"] = DateTimeOffset.UtcNow.AddMinutes(10).ToUnixTimeSeconds() };
        var input = B64(JsonSerializer.SerializeToUtf8Bytes(new Dictionary<string, string> { ["alg"] = "HS256", ["typ"] = "JWT" }))
            + "." + B64(JsonSerializer.SerializeToUtf8Bytes(claims));
        using var hmac = new HMACSHA256(Encoding.UTF8.GetBytes(secret));
        return input + "." + B64(hmac.ComputeHash(Encoding.UTF8.GetBytes(input)));
    }

    private static async Task<(OctopusLiveEngine Engine, WebApplication App, HttpClient Client)> Start(EngineOptions options, string blueprint = Shop)
    {
        var engine = new OctopusLiveEngine(options: options);
        engine.RegisterActivity("Me", _ => new Dictionary<string, object> { ["ok"] = true });
        var file = Path.Combine(Directory.CreateTempSubdirectory("octopus_secrets_").FullName, "shop.yaml");
        File.WriteAllText(file, blueprint);
        engine.LoadBlueprintFile(file);
        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        var app = builder.Build();
        engine.MountRoutes(app);
        await app.StartAsync();
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        return (engine, app, new HttpClient { BaseAddress = new Uri(address) });
    }

    private static async Task Stop((OctopusLiveEngine Engine, WebApplication App, HttpClient Client) api)
    {
        api.Client.Dispose();
        await api.App.DisposeAsync();
        await api.Engine.DisposeAsync();
    }

    private static Task<HttpResponseMessage> Get(HttpClient client, string path, string? header = null, string? value = null)
    {
        var req = new HttpRequestMessage(HttpMethod.Get, path);
        if (header != null) req.Headers.Add(header, value);
        return client.SendAsync(req);
    }

    [Fact]
    public async Task The_jwt_secret_and_api_keys_set_in_code_reach_the_core()
    {
        var api = await Start(new EngineOptions
        {
            JwtSecret = "secret-from-dotnet-config",
            ApiKeys = new Dictionary<string, string> { ["partner-acme"] = "k-91be42" },
        });
        try
        {
            Assert.Equal(HttpStatusCode.Unauthorized, (await Get(api.Client, "/api/account")).StatusCode);
            Assert.Equal(HttpStatusCode.OK,
                (await Get(api.Client, "/api/account", "Authorization", "Bearer " + Token("secret-from-dotnet-config"))).StatusCode);
            Assert.Equal(HttpStatusCode.Unauthorized,
                (await Get(api.Client, "/api/account", "Authorization", "Bearer " + Token("another-secret"))).StatusCode);

            Assert.Equal(HttpStatusCode.Unauthorized, (await Get(api.Client, "/api/partner")).StatusCode);
            Assert.Equal(HttpStatusCode.OK, (await Get(api.Client, "/api/partner", "X-API-Key", "k-91be42")).StatusCode);
            Assert.Equal(HttpStatusCode.OK, (await Get(api.Client, "/api/open")).StatusCode);
        }
        finally
        {
            await Stop(api);
            OctopusLiveEngine.SetCoreEnvironmentVariable("OCTOPUS_JWT_SECRET", null);
            OctopusLiveEngine.SetCoreEnvironmentVariable("OCTOPUS_API_KEYS", null);
        }
    }

    [Fact]
    public async Task A_value_set_with_dotnets_environment_alone_isnt_the_cores()
    {
        // What the tutorial found: .NET's own copy doesn't reach native code on Linux and
        // macOS, so a secret must come through the engine. Windows shares one environment.
        if (OperatingSystem.IsWindows()) return;
        Environment.SetEnvironmentVariable("OCTOPUS_JWT_SECRET", "only-in-dotnet");
        var api = await Start(new EngineOptions());
        try
        {
            Assert.Equal(HttpStatusCode.Unauthorized,
                (await Get(api.Client, "/api/account", "Authorization", "Bearer " + Token("only-in-dotnet"))).StatusCode);
            await Stop(api);
            // The middleware reads its secret when the blueprint loads.
            OctopusLiveEngine.SetCoreEnvironmentVariable("OCTOPUS_JWT_SECRET", "only-in-dotnet");
            api = await Start(new EngineOptions());
            Assert.Equal(HttpStatusCode.OK,
                (await Get(api.Client, "/api/account", "Authorization", "Bearer " + Token("only-in-dotnet"))).StatusCode);
        }
        finally
        {
            await Stop(api);
            Environment.SetEnvironmentVariable("OCTOPUS_JWT_SECRET", null);
            OctopusLiveEngine.SetCoreEnvironmentVariable("OCTOPUS_JWT_SECRET", null);
        }
    }

    [Fact]
    public async Task The_store_path_set_in_code_keeps_the_jobs_over_the_blueprints()
    {
        var dir = Directory.CreateTempSubdirectory("octopus_store_").FullName;
        var mine = Path.Combine(dir, "staging-jobs.sqlite");
        var blueprints = Path.Combine(dir, "blueprint-jobs.sqlite");
        var blueprint = Shop.Replace("api:\n", $"persistence:\n  store: sqlite\n  path: \"{blueprints}\"\napi:\n");
        var api = await Start(new EngineOptions { StorePath = mine }, blueprint);
        try
        {
            var answer = await Get(api.Client, "/api/open");
            Assert.Equal(HttpStatusCode.OK, answer.StatusCode);
            var jobId = answer.Headers.GetValues("X-Job-ID").First();
            Assert.True(File.Exists(mine), "no store at the path set in code");
            Assert.False(File.Exists(blueprints), "the blueprint's store was opened too");
            Assert.NotNull(await api.Engine.StateStore.GetStateAsync(jobId));
        }
        finally
        {
            await Stop(api);
            Directory.Delete(dir, recursive: true);
        }
    }
}
