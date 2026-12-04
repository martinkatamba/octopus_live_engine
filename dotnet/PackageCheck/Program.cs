// The README's hello world, on the installed package: it must load the core's
// library, take both sides of the branch, turn a missing name into a 400 (an
// `exceptions` entry matched by the error's message, new in 2.0.1) and serve the
// visualizer. Exits non-zero otherwise.
using System.Net.Http.Json;
using System.Text.Json;
using Octopus.LiveEngine;
using Octopus.LiveEngine.Adapters.Inbound;

var blueprint = Path.Combine(Path.GetTempPath(), $"hello_world-{Environment.ProcessId}.yaml");
File.WriteAllText(blueprint, """
    workflow_name: hello_world
    version: "1.0.0"
    api:
      - route: /api/v1/hello
        method: POST
        steps:
          - id: step_check_name
            activity: CheckName
            exceptions:
              - exception: name is required
                code: 400
                message: 'Tell us your name: send {"name": "..."}'
          - id: step_pick_greeting
            condition:
              field: vip
              operator: equals
              value: true
              then_steps:
                - id: step_vip_greeting
                  activity: VipGreeting
              else_steps:
                - id: step_greeting
                  activity: Greeting
          - id: step_reply
            activity: Reply
            is_output: true
    """);

var builder = WebApplication.CreateBuilder(args);
builder.Logging.ClearProviders();
builder.WebHost.UseUrls("http://127.0.0.1:0");
var app = builder.Build();
var engine = new OctopusLiveEngine();

engine.RegisterActivity("CheckName", input =>
{
    var name = input.GetValueOrDefault("name")?.ToString()?.Trim();
    if (string.IsNullOrEmpty(name))
        throw new ArgumentException("name is required");
    return new Dictionary<string, object> { ["name"] = name };
});

engine.RegisterActivity("Greeting", input =>
    new Dictionary<string, object> { ["greeting"] = $"Hello, {input["name"]}!" });

engine.RegisterActivity("VipGreeting", input =>
    new Dictionary<string, object> { ["greeting"] = $"Welcome back, {input["name"]}! Your usual table is ready." });

engine.RegisterActivity("Reply", input =>
    new Dictionary<string, object> { ["message"] = input["greeting"] });

engine.LoadBlueprintFile(blueprint);
app.MapLiveEndpoints(engine);
await app.StartAsync();

var failures = new List<string>();
try
{
    var url = app.Urls.First();
    using var http = new HttpClient { BaseAddress = new Uri(url) };

    async Task Expect(object request, int status, string text)
    {
        var res = await http.PostAsJsonAsync("/api/v1/hello", request);
        var body = await res.Content.ReadAsStringAsync();
        Console.WriteLine($"POST /api/v1/hello {JsonSerializer.Serialize(request)}: {(int)res.StatusCode} {body}");
        if ((int)res.StatusCode != status || !body.Contains(text))
            failures.Add($"{JsonSerializer.Serialize(request)}: expected {status} with \"{text}\", got {(int)res.StatusCode} {body}");
    }

    await Expect(new { name = "Ada" }, 200, "Hello, Ada!");
    await Expect(new { name = "Ada", vip = true }, 200, "Welcome back, Ada!");
    await Expect(new { }, 400, "Tell us your name");

    var viz = await http.GetAsync("/visualizer?domain=hello_world");
    Console.WriteLine($"GET /visualizer: {(int)viz.StatusCode}");
    if (!viz.IsSuccessStatusCode) failures.Add($"visualizer answered {(int)viz.StatusCode}");
}
finally
{
    await app.StopAsync();
    engine.Dispose();
    File.Delete(blueprint);
}

foreach (var f in failures) Console.Error.WriteLine($"FAIL: {f}");
Console.WriteLine(failures.Count == 0 ? "package check passed" : "package check failed");
return failures.Count == 0 ? 0 : 1;
