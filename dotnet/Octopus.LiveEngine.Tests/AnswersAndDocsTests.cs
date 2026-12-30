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
using Octopus.LiveEngine.Domain.Services;
using Xunit;

namespace Octopus.LiveEngine.Tests;

/// <summary>
/// What the routes answer and what the API docs say: the .NET tutorial's D6 (a body
/// that isn't JSON), D7 (the global handler's details), D3 (the timeline's names), D2
/// (the app's JSON names), D19 (the docs' info) and D20 (a route that can wait).
/// </summary>
public class AnswersAndDocsTests
{
    public sealed record Quote(string Sku, int PriceCents);

    /// <summary>The route's answer: the quote, under <c>quote</c>.</summary>
    public sealed record QuoteAnswer(Quote Quote);

    private const string Shop = """
        workflow_name: shop
        error_handling:
          global_handler:
            activity: ReportIncident
            async: false
            code: 500
            message: "Something went wrong. We've been told."
        api:
          - route: /api/quote
            method: POST
            output_model: QuoteAnswer
            steps:
              - id: step_quote
                activity: PriceQuote
                is_output: true
          - route: /api/check
            method: POST
            steps:
              - id: step_check
                activity: CheckCart
          - route: /api/refund
            method: POST
            steps:
              - id: step_ask
                activity: PriceQuote
              - id: step_wait
                await_signal: approve_refund
        """;

    private sealed class Server : IAsyncDisposable
    {
        public required OctopusLiveEngine Engine { get; init; }
        public required WebApplication App { get; init; }
        public required HttpClient Client { get; init; }
        public int Priced;

        public async ValueTask DisposeAsync()
        {
            Client.Dispose();
            await App.DisposeAsync();
            await Engine.DisposeAsync();
        }

        public Task<HttpResponseMessage> Post(string path, string body, string contentType = "application/json") =>
            Client.PostAsync(path, new StringContent(body, Encoding.UTF8, contentType));

        public async Task<JsonNode> Json(HttpResponseMessage response) =>
            JsonNode.Parse(await response.Content.ReadAsStringAsync())!;
    }

    private static async Task<Server> Start(EngineOptions? options = null, Action<WebApplicationBuilder>? configure = null)
    {
        var engine = new OctopusLiveEngine(options: options);
        Server? server = null;
        engine.RegisterActivity("PriceQuote", _ =>
        {
            Interlocked.Increment(ref server!.Priced);
            return new Dictionary<string, object> { ["quote"] = new Quote("MUG-01", 1250) };
        });
        engine.RegisterActivity("CheckCart", (Func<Dictionary<string, object>, Dictionary<string, object>>)(_ =>
            throw new OctopusMiddlewareException("InvalidRequest", 400, "The cart is empty.",
                new Dictionary<string, object> { ["items"] = new List<object> { "At least one item." } })));
        engine.RegisterActivity("ReportIncident", _ => new Dictionary<string, object>());
        engine.RegisterModel<QuoteAnswer>("QuoteAnswer");
        var file = Path.Combine(Directory.CreateTempSubdirectory("octopus_docs_").FullName, "shop.yaml");
        File.WriteAllText(file, Shop);
        engine.LoadBlueprintFile(file);

        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        configure?.Invoke(builder);
        var app = builder.Build();
        engine.MountRoutes(app);
        await app.StartAsync();
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        server = new Server { Engine = engine, App = app, Client = new HttpClient { BaseAddress = new Uri(address) } };
        return server;
    }

    [Fact]
    public async Task A_body_that_isnt_json_is_a_400_and_starts_no_job()
    {
        await using var api = await Start();

        var answer = await api.Post("/api/quote", "{oops");
        Assert.Equal(HttpStatusCode.BadRequest, answer.StatusCode);
        var body = await api.Json(answer);
        Assert.Equal("MalformedJsonException", body["error"]!.GetValue<string>());
        Assert.Equal("Malformed JSON syntax in request body.", body["detail"]!.GetValue<string>());
        Assert.False(answer.Headers.Contains("X-Job-ID"));
        Assert.Equal(0, api.Priced);

        // A JSON array isn't an object either.
        Assert.Equal(HttpStatusCode.BadRequest, (await api.Post("/api/quote", "[1, 2]")).StatusCode);
        // A body another content type declares is left to the middlewares, as on Go and Rust.
        Assert.Equal(HttpStatusCode.OK, (await api.Post("/api/quote", "sku=MUG-01", "application/x-www-form-urlencoded")).StatusCode);
        Assert.Equal(HttpStatusCode.OK, (await api.Post("/api/quote", "")).StatusCode);
    }

    [Fact]
    public async Task The_global_handler_answers_without_the_errors_details()
    {
        await using var api = await Start();

        var answer = await api.Post("/api/check", "{}");
        var body = await api.Json(answer);
        Assert.Equal("Something went wrong. We've been told.", body["detail"]!.GetValue<string>());
        Assert.Empty(body["details"]!.AsObject());
    }

    [Fact]
    public async Task The_timeline_names_each_steps_fields_as_python_does()
    {
        await using var api = await Start();

        var answer = await api.Post("/api/quote", "{}");
        var jobId = answer.Headers.GetValues("X-Job-ID").First();
        var timeline = await api.Json(await api.Client.GetAsync($"/api/v1.0.0/shop/timeline/{jobId}"));
        var step = timeline["steps"]!.AsArray()[0]!.AsObject();
        Assert.Equal(
            new[] { "step_id", "activity", "status", "duration_ms", "attempts", "input", "output", "error", "started_at", "finished_at" },
            step.Select(p => p.Key).ToArray());
        Assert.Equal("step_quote", step["step_id"]!.GetValue<string>());
        Assert.Equal("PriceQuote", step["activity"]!.GetValue<string>());
    }

    [Fact]
    public async Task Activity_results_and_model_schemas_take_the_apps_json_names()
    {
        await using var api = await Start(configure: b => b.Services.ConfigureHttpJsonOptions(o =>
            o.SerializerOptions.PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower));

        var body = await api.Json(await api.Post("/api/quote", "{}"));
        Assert.Equal(1250, body["quote"]!["price_cents"]!.GetValue<int>());
        Assert.Equal("MUG-01", body["quote"]!["sku"]!.GetValue<string>());

        var docs = await api.Json(await api.Client.GetAsync("/openapi.json"));
        var props = docs["components"]!["schemas"]!["Quote"]!["properties"]!.AsObject();
        Assert.Equal(new[] { "sku", "price_cents" }, props.Select(p => p.Key).ToArray());
    }

    [Fact]
    public async Task The_engines_options_choose_the_json_names_over_the_apps()
    {
        await using var api = await Start(
            new EngineOptions { JsonSerializerOptions = new JsonSerializerOptions { PropertyNamingPolicy = JsonNamingPolicy.KebabCaseLower } },
            b => b.Services.ConfigureHttpJsonOptions(o => o.SerializerOptions.PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower));

        var body = await api.Json(await api.Post("/api/quote", "{}"));
        Assert.Equal(1250, body["quote"]!["price-cents"]!.GetValue<int>());
    }

    [Fact]
    public async Task By_default_results_and_schemas_are_both_camel_case()
    {
        await using var api = await Start();

        var body = await api.Json(await api.Post("/api/quote", "{}"));
        Assert.Equal(1250, body["quote"]!["priceCents"]!.GetValue<int>());
        var docs = await api.Json(await api.Client.GetAsync("/openapi.json"));
        Assert.NotNull(docs["components"]!["schemas"]!["Quote"]!["properties"]!["priceCents"]);
    }

    [Fact]
    public async Task The_docs_info_comes_from_the_engines_options()
    {
        await using var api = await Start(new EngineOptions
        {
            ApiDocs = new ApiDocsInfo
            {
                Title = "Mugs & Co. shop",
                Version = "2.3.0",
                Description = "Orders and refunds.",
                ContactName = "Shop team",
                ContactEmail = "shop@example.com",
            },
        });

        var info = (await api.Json(await api.Client.GetAsync("/openapi.json")))["info"]!;
        Assert.Equal("Mugs & Co. shop", info["title"]!.GetValue<string>());
        Assert.Equal("2.3.0", info["version"]!.GetValue<string>());
        Assert.Equal("Orders and refunds.", info["description"]!.GetValue<string>());
        Assert.Equal("shop@example.com", info["contact"]!["email"]!.GetValue<string>());
        var page = await api.Client.GetStringAsync("/docs");
        Assert.Contains("<title>Mugs &amp; Co. shop</title>", page);
    }

    [Fact]
    public async Task The_docs_say_a_route_can_wait_and_list_the_job_routes()
    {
        await using var api = await Start();

        var docs = await api.Json(await api.Client.GetAsync("/openapi.json"));
        var paths = docs["paths"]!.AsObject();
        var refund = paths["/api/refund"]!["post"]!["responses"]!.AsObject();
        Assert.Equal("#/components/schemas/PausedJob",
            refund["202"]!["content"]!["application/json"]!["schema"]!["$ref"]!.GetValue<string>());
        Assert.False(paths["/api/quote"]!["post"]!["responses"]!.AsObject().ContainsKey("202"));
        Assert.NotNull(docs["components"]!["schemas"]!["PausedJob"]!["properties"]!["status_url"]);
        foreach (var route in new[] { "result/{job_id}", "signal/{job_id}", "webhook/{name}", "webhook/{name}/{job_id}" })
        {
            Assert.True(paths.ContainsKey($"/api/v1.0.0/shop/{route}"), route);
        }

        // The route does answer 202 when it waits.
        Assert.Equal(HttpStatusCode.Accepted, (await api.Post("/api/refund", "{}")).StatusCode);
    }
}
