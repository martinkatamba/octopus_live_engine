// Hello world for the OCTOPUS Live Engine.
//
//   dotnet run
//
// Then call it, and open the visualizer:
//
//   curl -X POST localhost:8001/api/v1/hello -H 'Content-Type: application/json' -d '{"name": "Ada"}'
//   open http://localhost:8001/visualizer?domain=hello_world

using System.Globalization;
using Octopus.LiveEngine;
using Octopus.LiveEngine.Adapters.Inbound;

var app = WebApplication.CreateBuilder(args).Build();
var engine = new OctopusLiveEngine();

// Activities are plain functions: a dictionary in, a dictionary out. The
// blueprint (hello_world.yaml) names them and decides the order they run in.
// What each returns is merged into the job's data, so later steps see it.

engine.RegisterActivity("CheckName", input =>
{
    var name = input.GetValueOrDefault("name")?.ToString()?.Trim();
    if (string.IsNullOrEmpty(name))
        throw new ArgumentException("name is required");
    return new Dictionary<string, object>
    {
        ["name"] = CultureInfo.InvariantCulture.TextInfo.ToTitleCase(name.ToLowerInvariant()),
    };
});

engine.RegisterActivity("Greeting", input =>
    new Dictionary<string, object> { ["greeting"] = $"Hello, {input["name"]}!" });

engine.RegisterActivity("VipGreeting", input =>
    new Dictionary<string, object> { ["greeting"] = $"Welcome back, {input["name"]}! Your usual table is ready." });

engine.RegisterActivity("Reply", input =>
    new Dictionary<string, object> { ["message"] = input["greeting"] });

engine.LoadBlueprintFile(Path.Combine(AppContext.BaseDirectory, "hello_world.yaml"));

// Your declared routes, plus the visualizer and job history.
app.MapLiveEndpoints(engine);
app.Run($"http://127.0.0.1:{Environment.GetEnvironmentVariable("PORT") ?? "8001"}");
