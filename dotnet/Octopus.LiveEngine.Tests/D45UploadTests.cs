using System.Net;
using System.Net.Http.Headers;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Xunit;

namespace Octopus.LiveEngine.Tests;

/// <summary>D45: a route with <c>files:</c> takes multipart/form-data on .NET, as in
/// Python (D43), with the retry rules of D44.</summary>
public class D45UploadTests
{
    private const string Blueprint = """
        workflow_name: photos
        version: "1.0.0"
        api:
          - route: /api/orders/{order_id}/photos
            method: POST
            status_code: 201
            files:
              - name: photo
                max_size: 1KB
                types: [image/png, text/plain]
              - name: extras
                required: false
                multiple: true
                max_count: 2
                max_size: 1KB
            steps:
              - id: attach
                activity: Attach
                is_output: true
        """;

    private sealed class Server : IAsyncDisposable
    {
        public required OctopusLiveEngine Engine { get; init; }
        public required WebApplication App { get; init; }
        public required HttpClient Client { get; init; }

        public async ValueTask DisposeAsync()
        {
            Client.Dispose();
            await App.DisposeAsync();
            await Engine.DisposeAsync();
        }
    }

    private static async Task<Server> Start()
    {
        var engine = new OctopusLiveEngine();
        engine.RegisterActivity("Attach", input =>
        {
            var text = Encoding.UTF8.GetString(UploadedFiles.ReadBytes(input["photo"]));
            return new Dictionary<string, object>
            {
                ["photo_text"] = text,
                ["order_id"] = input["order_id"],
                ["note"] = input.TryGetValue("note", out var n) ? n : "",
            };
        });
        var path = Path.Combine(Path.GetTempPath(), $"photos_{Guid.NewGuid():N}.yaml");
        await File.WriteAllTextAsync(path, Blueprint);
        try { engine.LoadBlueprintFile(path); } finally { File.Delete(path); }

        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        var app = builder.Build();
        engine.MountRoutes(app);
        await app.StartAsync();
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        var server = new Server { Engine = engine, App = app, Client = new HttpClient { BaseAddress = new Uri(address) } };
        return server;
    }

    private static MultipartFormDataContent Form(params (string Name, string File, string Type, string Text)[] files)
    {
        var form = new MultipartFormDataContent("d45-boundary");
        foreach (var (name, file, type, text) in files)
        {
            var part = new ByteArrayContent(Encoding.UTF8.GetBytes(text));
            part.Headers.ContentType = new MediaTypeHeaderValue(type);
            form.Add(part, name, file);
        }
        return form;
    }

    private static async Task<JsonNode> Body(HttpResponseMessage r) =>
        JsonNode.Parse(await r.Content.ReadAsStringAsync())!;

    [Fact]
    public async Task TheRouteRunsOnTheFormAndTheDataHoldsTheDescriptor()
    {
        await using var s = await Start();
        using var form = Form(("photo", "a.txt", "text/plain", "hello photo"));
        form.Add(new StringContent("first"), "note");
        form.Add(new StringContent("from-the-form"), "order_id");
        using var r = await s.Client.PostAsync("/api/orders/o-1/photos", form);
        Assert.Equal(HttpStatusCode.Created, r.StatusCode);
        var body = await Body(r);
        Assert.Equal("hello photo", body["photo_text"]!.GetValue<string>());
        // The path value wins over a field of the same name.
        Assert.Equal("o-1", body["order_id"]!.GetValue<string>());
        Assert.Equal("first", body["note"]!.GetValue<string>());

        var jobId = r.Headers.GetValues("X-Job-ID").Single();
        var state = await s.Engine.Workflows.GetExecutionStateAsync(jobId);
        var photo = JsonSerializer.SerializeToNode(state!.Data["photo"])!;
        Assert.Equal("a.txt", photo["filename"]!.GetValue<string>());
        Assert.Equal(11, photo["size"]!.GetValue<int>());
        Assert.Equal(Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes("hello photo"))).ToLowerInvariant(),
            photo["sha256"]!.GetValue<string>());
        Assert.Equal(32, photo["id"]!.GetValue<string>().Length);
        Assert.Empty(JsonSerializer.SerializeToNode(state.Data["extras"])!.AsArray());
        var listed = JsonSerializer.SerializeToNode(state.Data["_uploads"])!.AsArray();
        Assert.Equal(photo["id"]!.GetValue<string>(), listed.Single()!.GetValue<string>());

        // The bytes stay readable until discarded; then the file is gone (410).
        Assert.Equal("hello photo", Encoding.UTF8.GetString(UploadedFiles.ReadBytes(state.Data["photo"])));
        var path = UploadedFiles.GetPath(photo);
        Assert.True(File.Exists(path));
        UploadedFiles.Discard(photo);
        Assert.False(File.Exists(path));
        var gone = Assert.Throws<UploadGone>(() => UploadedFiles.ReadBytes(photo));
        Assert.Equal(410, gone.StatusCode);
        Assert.Contains("a.txt", gone.Message);
    }

    [Theory]
    [InlineData("gif", 415, "UnsupportedMediaTypeException")]
    [InlineData("missing", 400, "MissingFileException")]
    [InlineData("big", 413, "PayloadTooLargeException")]
    [InlineData("many", 400, "BadRequestException")]
    [InlineData("json", 415, "UnsupportedMediaTypeException")]
    public async Task AnUploadTheRouteCantTakeIsRefusedBeforeAJob(string kind, int code, string error)
    {
        await using var s = await Start();
        HttpContent content = kind switch
        {
            "gif" => Form(("photo", "a.gif", "image/gif", "GIF89a")),
            "missing" => Form(("extras", "b.txt", "text/plain", "x")),
            "big" => Form(("photo", "a.txt", "text/plain", new string('x', 1025))),
            "many" => Form(("photo", "a.txt", "text/plain", "x"), ("extras", "1.txt", "text/plain", "1"),
                ("extras", "2.txt", "text/plain", "2"), ("extras", "3.txt", "text/plain", "3")),
            _ => new StringContent("{}", Encoding.UTF8, "application/json"),
        };
        using var _ = content;
        using var r = await s.Client.PostAsync("/api/orders/o-1/photos", content);
        Assert.Equal(code, (int)r.StatusCode);
        Assert.False(r.Headers.Contains("X-Job-ID"));
        var body = await Body(r);
        Assert.Equal(code, body["status_code"]!.GetValue<int>());
        Assert.Equal(error, body["error"]!.GetValue<string>());
    }

    [Fact]
    public async Task ABodyOverTheCapIsRefusedUnread()
    {
        await using var s = await Start();
        // photo 1 KiB + extras 2 x 1 KiB + 1 MiB.
        var cap = 3 * 1024 + 1024 * 1024;
        using var content = new ByteArrayContent(new byte[cap + 1]);
        content.Headers.ContentType = MediaTypeHeaderValue.Parse("multipart/form-data; boundary=x");
        using var r = await s.Client.PostAsync("/api/orders/o-1/photos", content);
        Assert.Equal(HttpStatusCode.RequestEntityTooLarge, r.StatusCode);
        Assert.Contains($"({cap} bytes)", (await Body(r))["detail"]!.GetValue<string>());
    }

    [Fact]
    public async Task ARetriedUploadReplaysAndKeepsOnlyTheFirstFiles()
    {
        await using var s = await Start();
        async Task<HttpResponseMessage> Send(string text, string? formJobId = null, string? headerJobId = "files-d45")
        {
            var form = Form(("photo", "a.txt", "text/plain", text));
            if (formJobId != null) form.Add(new StringContent(formJobId), "job_id");
            var request = new HttpRequestMessage(HttpMethod.Post, "/api/orders/o-1/photos") { Content = form };
            if (headerJobId != null) request.Headers.Add("X-Job-ID", headerJobId);
            return await s.Client.SendAsync(request);
        }

        using var first = await Send("hello photo");
        Assert.Equal(HttpStatusCode.Created, first.StatusCode);
        var kept = await s.Engine.Workflows.GetExecutionStateAsync("files-d45");
        var keptPhoto = kept!.Data["photo"];
        var kept0 = Directory.GetFiles(Path.GetDirectoryName(UploadedFiles.GetPath(keptPhoto))!).Length;

        // The same upload again replays the job; its own copy isn't kept.
        using var again = await Send("hello photo");
        Assert.Equal(HttpStatusCode.Created, again.StatusCode);
        Assert.Equal("hello photo", (await Body(again))["photo_text"]!.GetValue<string>());
        Assert.Equal(kept0, Directory.GetFiles(Path.GetDirectoryName(UploadedFiles.GetPath(keptPhoto))!).Length);

        // A different file under the same job ID is refused; the first job's file stays.
        using var other = await Send("other photo");
        Assert.Equal(HttpStatusCode.UnprocessableEntity, other.StatusCode);
        Assert.Equal("JobIdReused", (await Body(other))["error"]!.GetValue<string>());
        Assert.Equal(kept0, Directory.GetFiles(Path.GetDirectoryName(UploadedFiles.GetPath(keptPhoto))!).Length);
        Assert.Equal("hello photo", Encoding.UTF8.GetString(UploadedFiles.ReadBytes(keptPhoto)));

        // The form's job_id is a candidate when no header is sent.
        using var byForm = await Send("form photo", formJobId: "files-d45-form", headerJobId: null);
        Assert.Equal(HttpStatusCode.Created, byForm.StatusCode);
        Assert.Equal("files-d45-form", byForm.Headers.GetValues("X-Job-ID").Single());
    }

    [Fact]
    public async Task AClientCantListUploads()
    {
        await using var s = await Start();
        using var form = Form(("photo", "a.txt", "text/plain", "hello photo"));
        form.Add(new StringContent("forged"), "_uploads");
        using var r = await s.Client.PostAsync("/api/orders/o-1/photos", form);
        Assert.Equal(HttpStatusCode.Created, r.StatusCode);
        var state = await s.Engine.Workflows.GetExecutionStateAsync(r.Headers.GetValues("X-Job-ID").Single());
        var listed = JsonSerializer.SerializeToNode(state!.Data["_uploads"])!.AsArray();
        Assert.NotEqual("forged", listed.Single()!.GetValue<string>());
    }

    [Fact]
    public async Task OpenApiShowsTheForm()
    {
        await using var s = await Start();
        var doc = JsonNode.Parse(await s.Client.GetStringAsync("/openapi.json"))!;
        var body = doc["paths"]!["/api/orders/{order_id}/photos"]!["post"]!["requestBody"]!;
        var form = body["content"]!["multipart/form-data"]!["schema"]!;
        Assert.Equal("binary", form["properties"]!["photo"]!["format"]!.GetValue<string>());
        Assert.Equal("array", form["properties"]!["extras"]!["type"]!.GetValue<string>());
        Assert.Contains("photo", form["required"]!.AsArray().Select(n => n!.GetValue<string>()));
    }

    [Fact]
    public async Task FilesOnAGetRouteAreRefusedWhenTheBlueprintLoads()
    {
        await using var engine = new OctopusLiveEngine();
        var path = Path.Combine(Path.GetTempPath(), $"bad_{Guid.NewGuid():N}.yaml");
        await File.WriteAllTextAsync(path, Blueprint.Replace("method: POST", "method: GET"));
        try
        {
            var ex = Assert.ThrowsAny<Exception>(() => engine.LoadBlueprintFile(path));
            Assert.Contains("files", ex.Message);
        }
        finally { File.Delete(path); }
    }
}
