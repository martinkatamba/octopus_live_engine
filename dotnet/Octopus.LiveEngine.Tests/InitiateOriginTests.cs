using System.Net;
using System.Text;
using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Octopus.LiveEngine.Domain.Models;
using Xunit;

namespace Octopus.LiveEngine.Tests;

/// <summary>A job started by <c>POST /initiate</c> records its route, method and client,
/// as a declared route's job does, from start to finish.</summary>
public class InitiateOriginTests
{
    private const string Blueprint = """
        workflow_name: origin
        version: "1.0.0"
        steps:
          - id: step_hello
            activity: Hello
        """;

    private const string Path = "/api/v1.0.0/origin/initiate";

    [Fact]
    public async Task InitiateRecordsRouteMethodAndClient()
    {
        var release = new ManualResetEventSlim();
        var engine = new OctopusLiveEngine();
        engine.RegisterActivity("Hello", _ =>
        {
            release.Wait(TimeSpan.FromSeconds(5));
            return new Dictionary<string, object> { ["hello"] = "world" };
        });
        var file = System.IO.Path.Combine(System.IO.Path.GetTempPath(), $"origin_{Guid.NewGuid():N}.yaml");
        await File.WriteAllTextAsync(file, Blueprint);
        try { engine.LoadBlueprintFile(file); } finally { File.Delete(file); }

        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        var app = builder.Build();
        engine.MountRoutes(app);
        await app.StartAsync();
        await using var _ = app;
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        using var client = new HttpClient { BaseAddress = new Uri(address) };

        using var res = await client.PostAsync(Path, new StringContent("{}", Encoding.UTF8, "application/json"));
        Assert.Equal(HttpStatusCode.Accepted, res.StatusCode);
        var jobId = JsonDocument.Parse(await res.Content.ReadAsStringAsync()).RootElement.GetProperty("job_id").GetString()!;

        // While the run waits in its activity, and once it has finished.
        var st = await engine.Workflows.GetExecutionStateAsync(jobId);
        Assert.NotNull(st);
        Assert.Equal((Path, "POST", "127.0.0.1"), (st!.Route, st.Method, st.ClientHost));
        release.Set();
        for (var i = 0; i < 150 && st!.Status == ExecutionStatus.RUNNING; i++)
        {
            await Task.Delay(20);
            st = await engine.Workflows.GetExecutionStateAsync(jobId);
        }
        Assert.Equal(ExecutionStatus.COMPLETED, st!.Status);
        Assert.Equal((Path, "POST", "127.0.0.1"), (st.Route, st.Method, st.ClientHost));
        // It records the 202 the request was answered with (D29).
        Assert.Equal(202, st.StatusCode);

        // Started from code, a job has no route or method.
        var plain = await engine.InitiateAsync("origin", new Dictionary<string, object>());
        Assert.True(string.IsNullOrEmpty(plain.Route) && string.IsNullOrEmpty(plain.Method));
    }
}
