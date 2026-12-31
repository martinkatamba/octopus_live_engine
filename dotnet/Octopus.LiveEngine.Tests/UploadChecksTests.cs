using System.ComponentModel.DataAnnotations;
using System.Net;
using System.Net.Http.Headers;
using System.Text;
using System.Text.Json.Nodes;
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
/// The .NET tutorial's third list, on file uploads: no middleware reads a body it doesn't
/// check, and a route with files reads its own no further than its cap (D29); a files
/// route's <c>input_model</c> checks the form's text fields and the docs list them (D28),
/// with the route's own refusals (D30).
/// </summary>
public class UploadChecksTests
{
    private const string Blueprint = """
        workflow_name: shop_photos
        version: "1.0.0"
        middlewares:
          - name: ApiKeyAuthMiddleware
            valid_keys: [shop-key]
            header_name: X-Shop-Key
          - name: PayloadValidationMiddleware
            max_body_size_bytes: 200
        api:
          - route: /api/photos
            method: POST
            status_code: 201
            input_model: PhotoNote
            files:
              - name: photo
                max_size: 2KB
                types: [image/png]
            steps:
              - id: attach
                activity: Attach
                is_output: true
          - route: /api/notes
            method: POST
            steps:
              - id: attach
                activity: Attach
                is_output: true
        """;

    public sealed record PhotoNote
    {
        [MaxLength(500)]
        public string Note { get; init; } = "";

        public int Copies { get; init; } = 1;

        public bool Gift { get; init; }

        [Required]
        public string? Sku { get; init; }
    }

    // Counts what the app reads of a request's body.
    private sealed class CountingStream(Stream inner) : Stream
    {
        public long BytesRead;
        public override bool CanRead => true;
        public override bool CanSeek => false;
        public override bool CanWrite => false;
        public override long Length => throw new NotSupportedException();
        public override long Position { get => throw new NotSupportedException(); set => throw new NotSupportedException(); }
        public override void Flush() { }
        public override int Read(byte[] buffer, int offset, int count)
        {
            var n = inner.Read(buffer, offset, count);
            BytesRead += n;
            return n;
        }
        public override async ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default)
        {
            var n = await inner.ReadAsync(buffer, cancellationToken);
            BytesRead += n;
            return n;
        }
        public override Task<int> ReadAsync(byte[] buffer, int offset, int count, CancellationToken cancellationToken) =>
            ReadAsync(buffer.AsMemory(offset, count), cancellationToken).AsTask();
        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();
        public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();
    }

    private sealed class Server : IAsyncDisposable
    {
        public required OctopusLiveEngine Engine { get; init; }
        public required WebApplication App { get; init; }
        public required HttpClient Client { get; init; }
        public readonly List<Dictionary<string, object>> Inputs = new();
        public long LastRead;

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
        engine.RegisterModel<PhotoNote>("PhotoNote");
        Server? server = null;
        engine.RegisterActivity("Attach", input =>
        {
            server!.Inputs.Add(new Dictionary<string, object>(input));
            return new Dictionary<string, object> { ["ok"] = true };
        });
        var path = Path.Combine(Path.GetTempPath(), $"shop_photos_{Guid.NewGuid():N}.yaml");
        await File.WriteAllTextAsync(path, Blueprint);
        try { engine.LoadBlueprintFile(path); } finally { File.Delete(path); }

        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        var app = builder.Build();
        app.Use(async (HttpContext ctx, RequestDelegate next) =>
        {
            var counted = new CountingStream(ctx.Request.Body);
            ctx.Request.Body = counted;
            await next(ctx);
            server!.LastRead = counted.BytesRead;
        });
        engine.MountRoutes(app);
        await app.StartAsync();
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        server = new Server { Engine = engine, App = app, Client = new HttpClient { BaseAddress = new Uri(address) } };
        return server;
    }

    private static MultipartFormDataContent Form(int photoBytes, params (string Name, string Value)[] fields)
    {
        var form = new MultipartFormDataContent("upload-checks");
        var part = new ByteArrayContent(new byte[photoBytes]);
        part.Headers.ContentType = new MediaTypeHeaderValue("image/png");
        form.Add(part, "photo", "mug.png");
        foreach (var (name, value) in fields) form.Add(new StringContent(value), name);
        return form;
    }

    private static async Task<HttpResponseMessage> Send(Server s, string route, HttpContent content, bool key = true)
    {
        var request = new HttpRequestMessage(HttpMethod.Post, route) { Content = content };
        if (key) request.Headers.Add("X-Shop-Key", "shop-key");
        return await s.Client.SendAsync(request);
    }

    private static async Task<JsonNode> Body(HttpResponseMessage r) =>
        JsonNode.Parse(await r.Content.ReadAsStringAsync())!;

    [Fact]
    public async Task A_caller_with_no_credentials_is_refused_without_reading_the_photo()
    {
        await using var s = await Start();
        using var form = Form(1500, ("sku", "mug-01"));
        using var r = await Send(s, "/api/photos", form, key: false);
        Assert.Equal(HttpStatusCode.Unauthorized, r.StatusCode);
        Assert.Equal(0, s.LastRead);
        Assert.Empty(s.Inputs);
    }

    [Fact]
    public async Task A_body_over_the_routes_cap_is_refused_unread_even_with_credentials()
    {
        await using var s = await Start();
        // photo 2 KiB + 1 MiB for the text fields.
        var cap = 2 * 1024 + 1024 * 1024;
        using var content = new ByteArrayContent(new byte[cap + 1]);
        content.Headers.ContentType = MediaTypeHeaderValue.Parse("multipart/form-data; boundary=x");
        using var r = await Send(s, "/api/photos", content);
        Assert.Equal(HttpStatusCode.RequestEntityTooLarge, r.StatusCode);
        Assert.Equal(0, s.LastRead);
    }

    [Fact]
    public async Task The_payload_check_reads_a_json_body_but_not_a_files_routes()
    {
        await using var s = await Start();
        // On a JSON route the payload check reads the body and refuses one over its 200 bytes.
        using var big = new StringContent("{\"note\": \"" + new string('x', 300) + "\"}", Encoding.UTF8, "application/json");
        using var refused = await Send(s, "/api/notes", big);
        Assert.Equal(HttpStatusCode.RequestEntityTooLarge, refused.StatusCode);
        Assert.True(s.LastRead > 0);

        // A route with files reads its own body, up to what its files allow: a 1.5 KB photo
        // is taken although the payload check's limit is 200 bytes.
        using var form = Form(1500, ("sku", "mug-01"));
        using var taken = await Send(s, "/api/photos", form);
        Assert.Equal(HttpStatusCode.Created, taken.StatusCode);
        Assert.Single(s.Inputs);
    }

    [Fact]
    public async Task The_input_model_checks_the_forms_fields_before_any_job()
    {
        await using var s = await Start();
        using var form = Form(10, ("sku", "mug-01"), ("note", new string('n', 501)));
        using var r = await Send(s, "/api/photos", form);
        Assert.Equal(HttpStatusCode.UnprocessableEntity, r.StatusCode);
        Assert.False(r.Headers.Contains("X-Job-ID"));
        var error = (await Body(r))["detail"]!.AsArray().Single()!;
        Assert.Equal("too_long", error["type"]!.GetValue<string>());
        Assert.Equal(new[] { "body", "note" }, error["loc"]!.AsArray().Select(x => x!.GetValue<string>()));
        Assert.Empty(s.Inputs);

        using var noSku = Form(10, ("note", "hi"));
        using var missing = await Send(s, "/api/photos", noSku);
        Assert.Equal(HttpStatusCode.UnprocessableEntity, missing.StatusCode);
        Assert.Equal("sku", (await Body(missing))["detail"]![0]!["loc"]![1]!.GetValue<string>());

        using var notANumber = Form(10, ("sku", "mug-01"), ("copies", "two"));
        using var wrong = await Send(s, "/api/photos", notANumber);
        Assert.Equal(HttpStatusCode.UnprocessableEntity, wrong.StatusCode);
        Assert.Empty(s.Inputs);
    }

    [Fact]
    public async Task The_steps_get_the_checked_model_with_its_defaults_and_the_file()
    {
        await using var s = await Start();
        using var form = Form(10, ("sku", "mug-01"), ("copies", "3"), ("gift", "on"), ("extra", "dropped"));
        using var r = await Send(s, "/api/photos", form);
        Assert.Equal(HttpStatusCode.Created, r.StatusCode);
        var input = s.Inputs.Single();
        Assert.Equal("mug-01", input["sku"]?.ToString());
        Assert.Equal(3L, Convert.ToInt64(input["copies"]));
        Assert.Equal(true, input["gift"]);
        Assert.Equal("", input["note"]?.ToString());
        Assert.False(input.ContainsKey("extra"));
        Assert.Equal(10, UploadedFiles.ReadBytes(input["photo"]).Length);
    }

    [Fact]
    public async Task The_docs_list_the_forms_fields_and_the_routes_refusals()
    {
        await using var s = await Start();
        var docs = JsonNode.Parse(await s.Client.GetStringAsync("/openapi.json"))!;
        var op = docs["paths"]!["/api/photos"]!["post"]!;
        var schema = op["requestBody"]!["content"]!["multipart/form-data"]!["schema"]!;
        var properties = schema["properties"]!.AsObject().Select(p => p.Key).ToList();
        Assert.Equal(new[] { "note", "copies", "gift", "sku", "photo" }, properties);
        Assert.Equal(500, schema["properties"]!["note"]!["maxLength"]!.GetValue<int>());
        var required = schema["required"]!.AsArray().Select(x => x!.GetValue<string>()).ToList();
        Assert.Equal(new[] { "sku", "photo" }, required);

        var responses = op["responses"]!;
        foreach (var code in new[] { "400", "413", "415" })
        {
            Assert.Equal("#/components/schemas/UploadRefused",
                responses[code]!["content"]!["application/json"]!["schema"]!["$ref"]!.GetValue<string>());
        }
        Assert.Equal("#/components/schemas/HTTPValidationError",
            responses["422"]!["content"]!["application/json"]!["schema"]!["$ref"]!.GetValue<string>());
        var refused = docs["components"]!["schemas"]!["UploadRefused"]!;
        Assert.Equal(new[] { "error", "detail", "status_code" },
            refused["required"]!.AsArray().Select(x => x!.GetValue<string>()));

        // A JSON route lists none of them.
        var notes = docs["paths"]!["/api/notes"]!["post"]!["responses"]!;
        Assert.Null(notes["415"]);
    }
}
