using System.Net;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Octopus.LiveEngine.Core;
using Octopus.LiveEngine.Domain.Models;
using Xunit;

namespace Octopus.LiveEngine.Tests;

/// <summary>D24: waiting for a signal through the routes. The paused answer, the
/// lookup, a person's signal, a webhook's, and a signal sent from code.</summary>
public class D24SignalTests
{
    private const string Expenses = """
        workflow_name: expenses
        version: "1.0.0"
        api:
          - route: /api/v1/expenses
            method: POST
            steps:
              - id: ask
                activity: Ask
                is_output: true
              - id: wait
                await_signal: manager_approval
              - id: pay
                activity: Pay
        steps:
          - id: ask
            activity: Ask
          - id: wait
            await_signal: manager_approval
          - id: pay
            activity: Pay
        """;

    // Callers authenticate with API keys; only a manager may approve.
    private const string Managers = """
        workflow_name: approvals
        version: "1.0.0"
        middlewares:
          - name: ApiKeyAuthMiddleware
            config:
              header_name: X-API-Key
              api_keys:
                staff: k-staff
                boss: {key: k-boss, roles: [manager]}
        steps:
          - id: ask
            activity: Ask
          - id: wait
            await_signal:
              name: approval
              source: human
              roles: [manager]
          - id: pay
            activity: Pay
        """;

    private const string HmacEnv = "OCTOPUS_DOTNET_TEST_HMAC";

    private const string Carrier = $$"""
        workflow_name: shipments
        version: "1.0.0"
        api:
          - route: /api/v1/quote
            method: POST
            steps:
              - id: ask
                activity: Ask
        steps:
          - id: ask
            activity: Ask
          - id: wait
            await_signal:
              name: delivered
              source: webhook
              verify:
                hmac_sha256: {header: X-Signature, secret_env: {{HmacEnv}}}
          - id: pay
            activity: Pay
        """;

    private sealed class App : IAsyncDisposable
    {
        public int Paid;
        public OctopusLiveEngine Engine = null!;
        private WebApplication? _app;
        public HttpClient Client = null!;

        public static async Task<App> StartAsync(string yaml, string? apiKey = null)
        {
            var app = new App();
            var engine = app.Engine = new OctopusLiveEngine(apiKey);
            engine.RegisterActivity("Ask", _ => new Dictionary<string, object> { ["asked"] = true });
            engine.RegisterActivity("Pay", _ =>
            {
                Interlocked.Increment(ref app.Paid);
                return new Dictionary<string, object> { ["paid"] = true };
            });
            var file = Path.Combine(Path.GetTempPath(), $"d24_{Guid.NewGuid():N}.yaml");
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

        public async Task<(HttpStatusCode Code, JsonElement Body, HttpResponseMessage Res)> Send(
            HttpMethod method, string path, string? body = null, params (string, string)[] headers)
        {
            var req = new HttpRequestMessage(method, path);
            if (body != null) req.Content = new StringContent(body, Encoding.UTF8, "application/json");
            foreach (var (k, v) in headers) req.Headers.TryAddWithoutValidation(k, v);
            var res = await Client.SendAsync(req);
            var text = await res.Content.ReadAsStringAsync();
            var json = string.IsNullOrEmpty(text) ? default : JsonDocument.Parse(text).RootElement.Clone();
            return (res.StatusCode, json, res);
        }

        public async Task<ExecutionState> Settled(string jobId)
        {
            var deadline = DateTime.UtcNow.AddSeconds(5);
            while (true)
            {
                var st = await Engine.Workflows.GetExecutionStateAsync(jobId);
                if (st!.Status != ExecutionStatus.AWAITING_SIGNAL || DateTime.UtcNow > deadline) return st;
                await Task.Delay(20);
            }
        }

        public async ValueTask DisposeAsync()
        {
            Client.Dispose();
            if (_app != null) await _app.DisposeAsync();
            Engine.Dispose();
        }
    }

    private static string Text(JsonElement body, string key) => body.GetProperty(key).GetString() ?? "";

    [Fact]
    public async Task APausedRouteAnswers202AndAPersonsSignalResumesIt()
    {
        await using var app = await App.StartAsync(Expenses, apiKey: "k");
        var key = ("X-API-Key", "k");

        var (code, body, res) = await app.Send(HttpMethod.Post, "/api/v1/expenses", "{\"amount\": 120}", key);
        Assert.Equal(HttpStatusCode.Accepted, code);
        var jobId = Text(body, "job_id");
        var url = $"/api/v1.0.0/expenses/result/{jobId}";
        Assert.Equal(url, res.Headers.Location?.ToString());
        Assert.Equal(url, Text(body, "status_url"));
        Assert.Equal("AWAITING_SIGNAL", Text(body, "status"));
        Assert.Equal("manager_approval", Text(body, "waiting_for"));
        Assert.True(body.GetProperty("output").GetProperty("asked").GetBoolean());
        Assert.DoesNotContain("/signal/", body.GetRawText());

        // The lookup needs the key, and answers 202 while the job waits.
        Assert.Equal(HttpStatusCode.Unauthorized, (await app.Send(HttpMethod.Get, url)).Code);
        Assert.Equal(HttpStatusCode.Accepted, (await app.Send(HttpMethod.Get, url, null, key)).Code);

        var signal = $"/api/v1.0.0/expenses/signal/{jobId}?signal=manager_approval";
        Assert.Equal(HttpStatusCode.Unauthorized, (await app.Send(HttpMethod.Post, signal, "{}")).Code);
        Assert.Equal(HttpStatusCode.Conflict,
            (await app.Send(HttpMethod.Post, $"/api/v1.0.0/expenses/signal/{jobId}?signal=other", "{}", key)).Code);
        Assert.Equal(HttpStatusCode.BadRequest, (await app.Send(HttpMethod.Post, signal, "not json", key)).Code);
        Assert.Equal(0, app.Paid);

        (code, body, _) = await app.Send(HttpMethod.Post, signal, "{\"approved\": true}", key);
        Assert.Equal(HttpStatusCode.OK, code);
        Assert.Equal("COMPLETED", Text(body, "status"));
        Assert.Equal(1, app.Paid);
        Assert.Equal(HttpStatusCode.OK, (await app.Send(HttpMethod.Get, url, null, key)).Code);
        Assert.Equal(HttpStatusCode.NotFound,
            (await app.Send(HttpMethod.Get, "/api/v1.0.0/expenses/result/no-such-job", null, key)).Code);

        // /execute pauses the same way.
        (code, body, _) = await app.Send(HttpMethod.Post, "/api/v1.0.0/expenses/execute", "{}", key);
        Assert.Equal(HttpStatusCode.Accepted, code);
        Assert.Equal("manager_approval", Text(body, "waiting_for"));
    }

    [Fact]
    public async Task AWaitWithRolesTakesItsSignalFromThemOnly()
    {
        await using var app = await App.StartAsync(Managers);
        var (code, body, _) = await app.Send(HttpMethod.Post, "/api/v1.0.0/approvals/execute", "{}", ("X-API-Key", "k-staff"));
        Assert.Equal(HttpStatusCode.Accepted, code);
        var signal = $"/api/v1.0.0/approvals/signal/{Text(body, "job_id")}";

        Assert.Equal(HttpStatusCode.Forbidden,
            (await app.Send(HttpMethod.Post, signal, "{}", ("X-API-Key", "k-staff"))).Code);
        Assert.Equal(0, app.Paid);
        (code, body, _) = await app.Send(HttpMethod.Post, signal, "{\"ok\": true}", ("X-API-Key", "k-boss"));
        Assert.Equal(HttpStatusCode.OK, code);
        Assert.Equal("COMPLETED", Text(body, "status"));
        Assert.Equal(1, app.Paid);
    }

    [Fact]
    public async Task ASignedWebhookOnTheJobsOwnUrlResumesItOnce()
    {
        NativeEnv.Set(HmacEnv, "carrier-secret");
        await using var app = await App.StartAsync(Carrier);

        // A route with no wait: the job keeps its webhook URLs, and the answer doesn't show them.
        var (code, body, _) = await app.Send(HttpMethod.Post, "/api/v1/quote?raw=1", "{\"job_id\": \"quote-1\"}");
        Assert.Equal(HttpStatusCode.OK, code);
        Assert.True(body.GetProperty("data").GetProperty("asked").GetBoolean());
        Assert.DoesNotContain("_signal_paths", body.GetRawText());
        Assert.True((await app.Engine.Workflows.GetExecutionStateAsync("quote-1"))!.Data.ContainsKey("_signal_paths"));

        (code, body, _) = await app.Send(HttpMethod.Post, "/api/v1.0.0/shipments/execute", "{}");
        Assert.Equal(HttpStatusCode.Accepted, code);
        var jobId = Text(body, "job_id");
        var job = await app.Engine.Workflows.GetExecutionStateAsync(jobId);
        var paths = Assert.IsType<Dictionary<string, object>>(job!.Data["_signal_paths"]);
        var hook = Assert.IsType<string>(paths["delivered"]);
        Assert.Equal($"/api/v1.0.0/shipments/webhook/delivered/{jobId}", hook);

        const string raw = "{\"status\":  \"delivered\"}";
        var signature = "sha256=" + Convert.ToHexString(
            HMACSHA256.HashData(Encoding.UTF8.GetBytes("carrier-secret"), Encoding.UTF8.GetBytes(raw))).ToLowerInvariant();

        Assert.Equal(HttpStatusCode.Unauthorized,
            (await app.Send(HttpMethod.Post, hook, raw, ("X-Signature", "sha256=00"))).Code);
        (code, body, _) = await app.Send(HttpMethod.Post, hook, raw, ("X-Signature", signature));
        Assert.Equal(HttpStatusCode.Accepted, code);
        Assert.Equal("accepted", Text(body, "status"));
        Assert.Equal(jobId, Text(body, "job_id"));

        var done = await app.Settled(jobId);
        Assert.Equal(ExecutionStatus.COMPLETED, done.Status);
        Assert.Equal(1, app.Paid);

        (code, body, _) = await app.Send(HttpMethod.Post, hook, raw, ("X-Signature", signature));
        Assert.Equal(HttpStatusCode.OK, code);
        Assert.Equal("already_received", Text(body, "status"));
        Assert.Equal(1, app.Paid);
    }

    [Fact]
    public async Task SignalAsyncResumesAJobFromCode()
    {
        await using var app = await App.StartAsync(Expenses);
        var state = await app.Engine.ExecuteSyncAsync("expenses", new Dictionary<string, object> { ["job_id"] = "exp-1" });
        Assert.Equal(ExecutionStatus.AWAITING_SIGNAL, state.Status);

        await Assert.ThrowsAsync<OctopusWorkflowException>(() => app.Engine.SignalAsync("exp-1", "other"));
        Assert.Equal(0, app.Paid);

        state = await app.Engine.SignalAsync("exp-1", "manager_approval",
            new Dictionary<string, object> { ["approved"] = true },
            new Dictionary<string, object> { ["user"] = "ana" });
        Assert.Equal(ExecutionStatus.COMPLETED, state.Status);
        Assert.Equal(1, app.Paid);
        var signal = Assert.IsType<Dictionary<string, object>>(state.Data["signal"]);
        Assert.Equal("manager_approval", signal["name"]);
    }

    /// <summary>The core reads the C library's environment, which .NET on Unix doesn't set.</summary>
    private static class NativeEnv
    {
        public static void Set(string name, string value)
        {
            Environment.SetEnvironmentVariable(name, value);
            if (!OperatingSystem.IsWindows()) setenv(name, value, 1);
        }

        [DllImport("libc")]
        private static extern int setenv(string name, string value, int overwrite);
    }
}
