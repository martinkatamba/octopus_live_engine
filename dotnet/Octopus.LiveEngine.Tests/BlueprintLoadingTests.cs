using Microsoft.AspNetCore.Builder;
using Microsoft.Extensions.Logging;
using Xunit;

namespace Octopus.LiveEngine.Tests;

/// <summary>
/// Loading blueprints: a file the engine can't read fails the load, naming it; anchors
/// and aliases work across routes; engines can load at the same moment; and a route's
/// model must be registered (the .NET tutorial's D1, D5, D8, D9 and D11).
/// </summary>
public class BlueprintLoadingTests : IDisposable
{
    private readonly string _dir = Directory.CreateTempSubdirectory("octopus_bp_").FullName;

    public void Dispose() => Directory.Delete(_dir, recursive: true);

    private string Write(string name, string yaml)
    {
        var path = Path.Combine(_dir, name);
        File.WriteAllText(path, yaml);
        return path;
    }

    private const string Shop = """
        workflow_name: shop
        version: "1.0.0"
        api:
          - route: /api/quote
            method: POST
            steps:
              - &step_price
                id: step_price
                activity: Price
              - id: step_reply
                activity: Reply
                is_output: true
          - route: /api/orders
            method: POST
            steps:
              - *step_price
              - id: step_place
                activity: Place
                is_output: true
        """;

    private static OctopusLiveEngine ShopEngine()
    {
        var engine = new OctopusLiveEngine();
        engine.RegisterActivity("Price", input => new Dictionary<string, object> { ["price"] = 1250 });
        engine.RegisterActivity("Reply", input => new Dictionary<string, object> { ["quoted"] = input["price"] });
        engine.RegisterActivity("Place", input => new Dictionary<string, object> { ["placed_at"] = input["price"] });
        return engine;
    }

    [Fact]
    public async Task A_yaml_mistake_in_a_folder_fails_the_load_naming_the_file_and_line()
    {
        Write("good.yaml", "workflow_name: good\nsteps:\n  - id: a\n    activity: A\n");
        Write("shop.yaml", "workflow_name: shop\nsteps:\n  - id: a\n   activity: A\n");
        using var engine = new OctopusLiveEngine();

        var e = Assert.Throws<InvalidOperationException>(() => engine.LoadBlueprintsFromDirectory(_dir));
        Assert.Contains("shop.yaml", e.Message);
        Assert.Contains("line 4", e.Message);
        // All or nothing: the folder's good blueprint isn't added either.
        Assert.Empty(await engine.BlueprintRepo.ListBlueprintsAsync());
    }

    [Fact]
    public void A_yaml_mistake_in_a_file_fails_the_load_naming_it()
    {
        var path = Write("shop.yaml", "workflow_name: shop\napi: [\n");
        using var engine = new OctopusLiveEngine();

        var e = Assert.Throws<InvalidOperationException>(() => engine.LoadBlueprintFile(path));
        Assert.Contains("shop.yaml", e.Message);
    }

    [Fact]
    public void A_missing_folder_or_file_fails_the_load()
    {
        using var engine = new OctopusLiveEngine();

        var folder = Assert.Throws<DirectoryNotFoundException>(() => engine.LoadBlueprintsFromDirectory(Path.Combine(_dir, "nowhere")));
        Assert.Contains("nowhere", folder.Message);
        var file = Assert.Throws<FileNotFoundException>(() => engine.LoadBlueprintFile("no_such_blueprint.yaml"));
        Assert.Contains("no_such_blueprint.yaml", file.Message);
    }

    [Fact]
    public void A_file_without_a_workflow_name_fails_the_load()
    {
        Write("shop.yaml", "workflow_nme: shop\nsteps:\n  - id: a\n    activity: A\n");
        using var engine = new OctopusLiveEngine();

        var e = Assert.Throws<InvalidOperationException>(() => engine.LoadBlueprintsFromDirectory(_dir));
        Assert.Contains("shop.yaml", e.Message);
        Assert.Contains("workflow_name", e.Message);
    }

    [Fact]
    public async Task An_alias_can_name_an_anchor_in_another_route()
    {
        using var engine = ShopEngine();
        engine.LoadBlueprintFile(Write("shop.yaml", Shop));

        var bp = await engine.BlueprintRepo.GetBlueprintAsync("shop");
        Assert.Equal("step_price", bp!.Api[1].Steps[0].Id);
        // The core runs the shared step in the second route too.
        var orders = bp.Api[1];
        var state = await engine.ExecuteEndpointSyncAsync("shop", orders, orders.Route, orders.Method, new Dictionary<string, object>());
        Assert.Equal(1250L, Convert.ToInt64(state.Data["placed_at"]));
    }

    [Fact]
    public async Task A_merge_key_brings_in_the_entries_it_names()
    {
        const string yaml = """
            workflow_name: retries
            defaults: &retry
              retry_policy:
                max_attempts: 3
              timeout_seconds: 5
            steps:
              - id: step_charge
                activity: Charge
                <<: *retry
                timeout_seconds: 9
            """;
        using var engine = new OctopusLiveEngine();
        engine.RegisterActivity("Charge", input => new Dictionary<string, object> { ["charged"] = true });
        engine.LoadBlueprintFile(Write("retries.yaml", yaml));

        var step = (await engine.BlueprintRepo.GetBlueprintAsync("retries"))!.Steps[0];
        Assert.Equal("3", step.RetryPolicy!["max_attempts"].ToString());
        Assert.Equal(9, step.TimeoutSeconds);  // the step's own key wins
        var state = await engine.ExecuteSyncAsync("retries", new Dictionary<string, object>());
        Assert.Equal(true, state.Data["charged"]);
    }

    [Fact]
    public async Task Values_keep_their_types_when_aliases_are_expanded()
    {
        const string yaml = """
            workflow_name: types
            version: "2.0"
            steps:
              - &s
                id: step_a
                activity: A
                is_output: true
            api:
              - route: /api/a
                method: POST
                description: "Says: \"hi\" # not a comment"
                steps:
                  - *s
            """;
        using var engine = new OctopusLiveEngine();
        engine.RegisterActivity("A", input => new Dictionary<string, object> { ["ok"] = true });
        engine.LoadBlueprintFile(Write("types.yaml", yaml));

        var bp = (await engine.BlueprintRepo.GetBlueprintAsync("types"))!;
        Assert.Equal("2.0", bp.Version);
        Assert.True(bp.Api[0].Steps[0].IsOutput);
        Assert.Equal("Says: \"hi\" # not a comment", bp.Api[0].Description);
        var ep = bp.Api[0];
        var state = await engine.ExecuteEndpointSyncAsync("types", ep, ep.Route, ep.Method, new Dictionary<string, object>());
        Assert.Equal(true, state.Data["ok"]);
    }

    [Fact]
    public async Task Engines_loading_at_the_same_moment_all_load()
    {
        var path = Write("shop.yaml", Shop);
        var failures = 0;
        await Parallel.ForEachAsync(Enumerable.Range(0, 32), async (_, _) =>
        {
            await Task.Yield();
            try
            {
                using var engine = ShopEngine();
                engine.LoadBlueprintFile(path);
            }
            catch
            {
                Interlocked.Increment(ref failures);
            }
        });
        Assert.Equal(0, failures);
    }

    [Fact]
    public void A_route_model_nobody_registered_fails_mounting_the_routes()
    {
        const string yaml = """
            workflow_name: quotes
            api:
              - route: /api/quote
                method: POST
                input_model: QuoteRequst
                steps:
                  - id: a
                    activity: A
            """;
        using var engine = new OctopusLiveEngine();
        engine.RegisterModel<Dictionary<string, object>>("QuoteRequest");
        engine.LoadBlueprintFile(Write("quotes.yaml", yaml));

        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        var app = builder.Build();
        var e = Assert.Throws<InvalidOperationException>(() => engine.MountRoutes(app));
        Assert.Equal(
            "blueprint 'quotes', route POST /api/quote: input_model 'QuoteRequst' is not registered; " +
            "register it with engine.RegisterModel<T>(\"QuoteRequst\") before mounting the routes",
            e.Message);
    }
}
