using System.ComponentModel.DataAnnotations;
using System.Net;
using System.Text;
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
/// The .NET tutorial's D4 (<c>input_model</c> and <c>output_model</c> checked nothing) and
/// D10 (a timed-out attempt wasn't cancelled).
/// </summary>
public class ModelsAndTimeoutsTests
{
    public sealed class QuoteRequest
    {
        [Required]
        public string? CartId { get; set; }

        [Required, MinLength(1, ErrorMessage = "At least one item.")]
        public List<CartItem>? Items { get; set; }
    }

    public sealed class CartItem
    {
        [Required]
        public string? Sku { get; set; }

        [Range(1, 99)]
        public int Qty { get; set; }
    }

    public sealed class Quote
    {
        [Required]
        public string? CartId { get; set; }

        public int TotalCents { get; set; }
    }

    private const string Shop = """
        workflow_name: shop
        api:
          - route: /api/quote
            method: POST
            input_model: QuoteRequest
            output_model: Quote
            steps:
              - id: step_quote
                activity: PriceQuote
                is_output: true
          - route: /api/broken-quote
            method: POST
            output_model: Quote
            steps:
              - id: step_quote
                activity: BrokenQuote
                is_output: true
          - route: /api/charge
            method: POST
            steps:
              - id: step_charge
                activity: Charge
                timeout_seconds: 1
          - route: /api/gateway
            method: POST
            steps:
              - id: step_gateway
                activity: SlowGateway
                timeout_seconds: 1
                exceptions:
                  - {exception: ActivityTimeout, code: 504, message: "The gateway is slow."}
          - route: /api/untimed
            method: POST
            steps:
              - id: step_untimed
                activity: Untimed
        """;

    private sealed class Server : IAsyncDisposable
    {
        public required OctopusLiveEngine Engine { get; init; }
        public required WebApplication App { get; init; }
        public required HttpClient Client { get; init; }
        public int Priced;
        public readonly TaskCompletionSource<bool> Cancelled = new(TaskCreationOptions.RunContinuationsAsynchronously);
        public readonly TaskCompletionSource<bool> UntimedCanCancel = new(TaskCreationOptions.RunContinuationsAsynchronously);

        public async ValueTask DisposeAsync()
        {
            Client.Dispose();
            await App.DisposeAsync();
            await Engine.DisposeAsync();
        }

        public Task<HttpResponseMessage> Post(string path, string body) =>
            Client.PostAsync(path, new StringContent(body, Encoding.UTF8, "application/json"));
    }

    private static async Task<Server> Start()
    {
        var engine = new OctopusLiveEngine();
        Server? server = null;
        engine.RegisterModel<QuoteRequest>("QuoteRequest");
        engine.RegisterModel<Quote>("Quote");
        engine.RegisterActivity("PriceQuote", input =>
        {
            Interlocked.Increment(ref server!.Priced);
            return new Dictionary<string, object> { ["cartId"] = input["cartId"], ["totalCents"] = 1250 };
        });
        engine.RegisterActivity("BrokenQuote", _ => new Dictionary<string, object> { ["totalCents"] = 1250 });
        engine.RegisterActivity("Charge", async (input, token) =>
        {
            try
            {
                await Task.Delay(TimeSpan.FromSeconds(10), token);
            }
            catch (OperationCanceledException)
            {
                server!.Cancelled.TrySetResult(true);
                throw;
            }
            return new Dictionary<string, object> { ["charged"] = true };
        });
        // Throws as soon as its token fires, as HttpClient does: the race the core's own
        // timeout used to lose (the tutorial's D25).
        engine.RegisterActivity("SlowGateway", async (input, token) =>
        {
            await Task.Delay(TimeSpan.FromSeconds(10), token);
            return new Dictionary<string, object>();
        });
        engine.RegisterActivity("Untimed", (input, token) =>
        {
            server!.UntimedCanCancel.TrySetResult(token.CanBeCanceled);
            return Task.FromResult(new Dictionary<string, object>());
        });
        var file = Path.Combine(Directory.CreateTempSubdirectory("octopus_models_").FullName, "shop.yaml");
        File.WriteAllText(file, Shop);
        engine.LoadBlueprintFile(file);

        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        var app = builder.Build();
        engine.MountRoutes(app);
        await app.StartAsync();
        var address = app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First();
        server = new Server { Engine = engine, App = app, Client = new HttpClient { BaseAddress = new Uri(address) } };
        return server;
    }

    private static List<(string Type, string Loc)> Errors(JsonNode body) =>
        body["detail"]!.AsArray()
            .Select(e => (e!["type"]!.GetValue<string>(), string.Join(".", e["loc"]!.AsArray().Select(p => p!.ToString()))))
            .ToList();

    [Fact]
    public async Task A_body_that_doesnt_fit_the_input_model_is_a_422_naming_the_fields()
    {
        await using var api = await Start();

        var missing = await api.Post("/api/quote", "{}");
        Assert.Equal(HttpStatusCode.UnprocessableEntity, missing.StatusCode);
        Assert.False(missing.Headers.Contains("X-Job-ID"));
        Assert.Equal(new[] { ("missing", "body.cartId"), ("missing", "body.items") },
            Errors(JsonNode.Parse(await missing.Content.ReadAsStringAsync())!));

        var empty = JsonNode.Parse(await (await api.Post("/api/quote", """{"cartId": "c1", "items": []}""")).Content.ReadAsStringAsync())!;
        Assert.Equal(new[] { ("too_short", "body.items") }, Errors(empty));
        Assert.Equal("At least one item.", empty["detail"]![0]!["msg"]!.GetValue<string>());

        var nested = await api.Post("/api/quote", """{"cartId": "c1", "items": [{"sku": "MUG-01", "qty": 0}]}""");
        Assert.Equal(new[] { ("range", "body.items.0.qty") }, Errors(JsonNode.Parse(await nested.Content.ReadAsStringAsync())!));

        var wrongType = await api.Post("/api/quote", """{"cartId": 5, "items": [{"sku": "MUG-01", "qty": 1}]}""");
        Assert.Equal(new[] { ("json_invalid", "body.cartId") }, Errors(JsonNode.Parse(await wrongType.Content.ReadAsStringAsync())!));
        Assert.Equal(0, api.Priced);

        var ok = await api.Post("/api/quote", """{"cartId": "c1", "items": [{"sku": "MUG-01", "qty": 2}]}""");
        Assert.Equal(HttpStatusCode.OK, ok.StatusCode);
        Assert.Equal(1, api.Priced);
    }

    [Fact]
    public async Task An_answer_that_doesnt_fit_the_output_model_fails_the_job_with_a_plain_500()
    {
        await using var api = await Start();

        var answer = await api.Post("/api/broken-quote", "{}");
        Assert.Equal(HttpStatusCode.InternalServerError, answer.StatusCode);
        var body = await answer.Content.ReadAsStringAsync();
        Assert.Equal("""{"detail":"Internal Server Error"}""", body);
        var jobId = answer.Headers.GetValues("X-Job-ID").First();
        var job = await api.Engine.StateStore.GetStateAsync(jobId);
        Assert.Equal(ExecutionStatus.FAILED, job!.Status);
        Assert.Equal("OutputModelError", job.ErrorType);
        Assert.Equal("The answer doesn't fit the route's output_model (Quote)", job.Error);
    }

    [Fact]
    public async Task A_timed_out_attempts_token_is_cancelled()
    {
        await using var api = await Start();

        var answer = await api.Post("/api/charge", "{}");
        Assert.True((int)answer.StatusCode >= 500, $"got {(int)answer.StatusCode}");
        // The token fires when the step's time is up, so the abandoned call stops.
        Assert.True(await api.Cancelled.Task.WaitAsync(TimeSpan.FromSeconds(5)));
    }

    [Fact]
    public async Task An_activity_that_stops_on_its_token_still_times_out_as_a_504()
    {
        await using var api = await Start();

        // The activity's TaskCanceledException and the core's own timeout come at the same
        // moment; whichever is first, the attempt is the core's ActivityTimeout.
        for (var i = 0; i < 5; i++)
        {
            var answer = await api.Post("/api/gateway", "{}");
            Assert.Equal(HttpStatusCode.GatewayTimeout, answer.StatusCode);
            Assert.Contains("The gateway is slow.", await answer.Content.ReadAsStringAsync());
        }
    }

    [Fact]
    public async Task A_step_without_a_time_limit_gets_a_token_that_never_fires()
    {
        await using var api = await Start();

        Assert.Equal(HttpStatusCode.OK, (await api.Post("/api/untimed", "{}")).StatusCode);
        Assert.False(await api.UntimedCanCancel.Task.WaitAsync(TimeSpan.FromSeconds(5)));
    }
}
