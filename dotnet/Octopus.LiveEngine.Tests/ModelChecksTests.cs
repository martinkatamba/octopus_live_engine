using System.ComponentModel.DataAnnotations;
using System.Net;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Octopus.LiveEngine.Domain.Models;
using Xunit;

namespace Octopus.LiveEngine.Tests;

/// <summary>
/// The .NET tutorial's D21 (a model System.Text.Json can't build failed the answer after the
/// work was done), D22 (the steps got the raw body, not the checked model), D23 (the docs
/// listed neither the 422 nor the models' rules) and D24 (an answer missing the model's
/// fields passed the output check).
/// </summary>
public class ModelChecksTests
{
    public sealed record CartItem
    {
        private readonly string _sku = "";

        [Required, RegularExpression(@"^[A-Z]{3}-\d{2}$")]
        public string Sku { get => _sku; init => _sku = value?.Trim().ToUpperInvariant() ?? ""; }

        [Range(1, 99)]
        public int Qty { get; init; } = 1;
    }

    public sealed record CartRequest
    {
        [Required, MinLength(1)]
        public IReadOnlyList<CartItem> Items { get; init; } = null!;

        public string Country { get; init; } = "NL";

        [AllowedValues("standard", "gold")]
        public string Tier { get; init; } = "standard";
    }

    /// <summary>Positional: it can't be built without a cart ID and a total.</summary>
    public sealed record Quote(string CartId, int TotalCents, string Currency = "EUR");

    /// <summary>A constructor parameter no property matches: System.Text.Json can't build it.</summary>
    public sealed class Unbuildable(IReadOnlyList<string> items)
    {
        public int Count => items.Count;
    }

    private const string Shop = """
        workflow_name: shop
        api:
          - route: /api/cart
            method: POST
            input_model: CartRequest
            steps:
              - id: step_read
                activity: Echo
                is_output: true
          - route: /api/quote
            method: POST
            input_model: Quote
            output_model: Quote
            steps:
              - id: step_quote
                activity: Answer
                is_output: true
        """;

    private sealed class Server : IAsyncDisposable
    {
        public required OctopusLiveEngine Engine { get; init; }
        public required WebApplication App { get; init; }
        public required HttpClient Client { get; init; }
        public Dictionary<string, object> Answer = new();
        public Dictionary<string, object>? Seen;

        public async ValueTask DisposeAsync()
        {
            Client.Dispose();
            await App.DisposeAsync();
            await Engine.DisposeAsync();
        }

        public Task<HttpResponseMessage> Post(string path, string body) =>
            Client.PostAsync(path, new StringContent(body, Encoding.UTF8, "application/json"));
    }

    private static string Blueprint(string yaml)
    {
        var file = Path.Combine(Directory.CreateTempSubdirectory("octopus_model_checks_").FullName, "shop.yaml");
        File.WriteAllText(file, yaml);
        return file;
    }

    private static WebApplication App()
    {
        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        return builder.Build();
    }

    private static async Task<Server> Start()
    {
        var engine = new OctopusLiveEngine();
        Server? server = null;
        engine.RegisterModel<CartRequest>("CartRequest");
        engine.RegisterModel<Quote>("Quote");
        engine.RegisterActivity("Echo", input =>
        {
            server!.Seen = new Dictionary<string, object>(input);
            return new Dictionary<string, object> { ["ok"] = true };
        });
        engine.RegisterActivity("Answer", _ => server!.Answer);
        engine.LoadBlueprintFile(Blueprint(Shop));

        var app = App();
        engine.MountRoutes(app);
        await app.StartAsync();
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        server = new Server { Engine = engine, App = app, Client = new HttpClient { BaseAddress = new Uri(address) } };
        return server;
    }

    private static string Json(object? value) => JsonSerializer.Serialize(value);

    [Fact]
    public async Task The_steps_get_the_checked_model_with_its_defaults()
    {
        await using var api = await Start();

        var answer = await api.Post("/api/cart", """{"items": [{"sku": " mug-01 "}], "extra": "dropped"}""");
        Assert.Equal(HttpStatusCode.OK, answer.StatusCode);
        var seen = api.Seen!;
        // The setter's tidy SKU and the defaults, under the app's (camelCase) names.
        var item = JsonNode.Parse(Json(seen["items"]))!.AsArray().Single()!;
        Assert.Equal(("MUG-01", 1), ((string)item["sku"]!, (int)item["qty"]!));
        Assert.Equal(("NL", "standard"), ((string)seen["country"], (string)seen["tier"]));
        // A field the model doesn't declare is dropped, as Python's model_dump() drops it.
        Assert.False(seen.ContainsKey("extra"));
    }

    [Fact]
    public async Task A_field_the_model_cant_be_built_without_is_required()
    {
        await using var api = await Start();

        var answer = await api.Post("/api/quote", """{"totalCents": 1250}""");
        Assert.Equal(HttpStatusCode.UnprocessableEntity, answer.StatusCode);
        var error = JsonNode.Parse(await answer.Content.ReadAsStringAsync())!["detail"]!.AsArray().Single()!;
        Assert.Equal(("missing", """["body","cartId"]""", "Field required"),
            ((string)error["type"]!, error["loc"]!.ToJsonString(), (string)error["msg"]!));
    }

    [Fact]
    public async Task An_answer_missing_the_models_fields_fails_the_job()
    {
        await using var api = await Start();

        // The body as the answer: no totalCents, so it isn't a Quote.
        api.Answer = new Dictionary<string, object> { ["cartId"] = "c1" };
        var wrong = await api.Post("/api/quote", """{"cartId": "c1", "totalCents": 1}""");
        Assert.Equal(HttpStatusCode.InternalServerError, wrong.StatusCode);
        var job = await api.Engine.StateStore.GetStateAsync(wrong.Headers.GetValues("X-Job-ID").First());
        Assert.Equal((ExecutionStatus.FAILED, "OutputModelError"), (job!.Status, job.ErrorType));

        // A field with a default may be left out.
        api.Answer = new Dictionary<string, object> { ["cartId"] = "c1", ["totalCents"] = 1250 };
        var right = await api.Post("/api/quote", """{"cartId": "c1", "totalCents": 1}""");
        Assert.Equal(HttpStatusCode.OK, right.StatusCode);
    }

    [Fact]
    public async Task A_model_system_text_json_cant_build_stops_the_app_when_the_routes_mount()
    {
        var engine = new OctopusLiveEngine();
        engine.RegisterModel<CartRequest>("CartRequest");
        engine.RegisterModel<Unbuildable>("Quote");
        engine.RegisterActivity("Echo", _ => new Dictionary<string, object>());
        engine.RegisterActivity("Answer", _ => new Dictionary<string, object>());
        engine.LoadBlueprintFile(Blueprint(Shop));
        await using var app = App();

        var e = Assert.Throws<InvalidOperationException>(() => engine.MountRoutes(app));
        Assert.Contains("route POST /api/quote: input_model 'Quote' (Unbuildable) can't be read with System.Text.Json", e.Message);
        Assert.Contains("Each parameter in the deserialization constructor", e.Message);
        await engine.DisposeAsync();
    }

    [Fact]
    public async Task The_docs_list_the_422_and_the_models_rules()
    {
        await using var api = await Start();

        var docs = JsonNode.Parse(await api.Client.GetStringAsync("/openapi.json"))!;
        var responses = docs["paths"]!["/api/cart"]!["post"]!["responses"]!;
        Assert.Equal("#/components/schemas/HTTPValidationError",
            (string)responses["422"]!["content"]!["application/json"]!["schema"]!["$ref"]!);
        var schemas = docs["components"]!["schemas"]!;
        Assert.Equal("#/components/schemas/ValidationError", (string)schemas["HTTPValidationError"]!["properties"]!["detail"]!["items"]!["$ref"]!);

        var cart = schemas["CartRequest"]!;
        Assert.Equal("""["items"]""", cart["required"]!.ToJsonString());
        Assert.Equal(1, (int)cart["properties"]!["items"]!["minItems"]!);
        Assert.Equal("""["standard","gold"]""", cart["properties"]!["tier"]!["enum"]!.ToJsonString());

        var item = schemas["CartItem"]!["properties"]!;
        Assert.Equal((1, 99), ((int)item["qty"]!["minimum"]!, (int)item["qty"]!["maximum"]!));
        Assert.Equal(@"^[A-Z]{3}-\d{2}$", (string)item["sku"]!["pattern"]!);

        // Positional: what it can't be built without.
        Assert.Equal("""["cartId","totalCents"]""", schemas["Quote"]!["required"]!.ToJsonString());
    }
}
