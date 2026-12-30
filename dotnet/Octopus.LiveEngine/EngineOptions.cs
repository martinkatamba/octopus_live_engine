using System.Net;
using System.Text.Json;
using Microsoft.AspNetCore.Http;

namespace Octopus.LiveEngine;

/// <summary>Who may use the tooling routes: the visualizer, job history, timelines, live streams, diagrams and the API docs.</summary>
public enum ToolingAccess
{
    /// <summary>The default: clients on this machine only, unless an API key is configured (then the key is required).</summary>
    LocalOnly,
    /// <summary>The engine's API key is required; with no key configured, every request is refused.</summary>
    ApiKey,
    /// <summary>Anyone (the behaviour before 2026-11-22).</summary>
    Open,
    /// <summary>The tooling routes answer 404.</summary>
    Disabled,
}

/// <summary>Decides whether a request may use the tooling routes; it replaces the <see cref="EngineOptions.Tooling"/> rule.</summary>
public delegate bool ToolingAuthorizer(HttpContext context);

/// <summary>How the engine serves its routes. The defaults are the secure ones.</summary>
public sealed class EngineOptions
{
    /// <summary>Who may use the tooling routes; see <see cref="ToolingAccess"/>.</summary>
    public ToolingAccess Tooling { get; set; } = ToolingAccess.LocalOnly;

    /// <summary>When set, it alone decides access to the tooling routes (unless they are disabled).</summary>
    public ToolingAuthorizer? ToolingAuthorizer { get; set; }

    /// <summary>
    /// Proxies (addresses or CIDR ranges) whose <c>X-Forwarded-For</c> / <c>X-Real-IP</c>
    /// name the client. Empty (the default): the TCP peer is the client, so no one
    /// can pick their own IP.
    /// </summary>
    public List<string> TrustedProxies { get; set; } = new();

    /// <summary>
    /// Also accept the engine's API key as <c>?api_key=</c>. Off by default: the key is
    /// read from the <c>X-API-Key</c> header only, since URLs end up in logs and
    /// browser history (D28). Go's and Rust's <c>AllowAPIKeyInQuery</c> do the same.
    /// </summary>
    public bool AllowApiKeyInQuery { get; set; }

    /// <summary>
    /// How the engine writes your objects (the tutorial's D2): the records and other
    /// objects an activity returns, and the field names of the models registered with
    /// <c>RegisterModel&lt;T&gt;</c> in the API docs. Null (the default): the app's own
    /// JSON options (<c>ConfigureHttpJsonOptions</c>) once the routes are mounted, else
    /// <see cref="JsonSerializerDefaults.Web"/> (camelCase). Up to 11.0.0 activity
    /// results kept their C# names and the docs used camelCase whatever the app set.
    /// </summary>
    public JsonSerializerOptions? JsonSerializerOptions { get; set; }

    /// <summary>
    /// The secret that signs the bearer tokens a <c>BearerAuthAndClaimsMiddleware</c> without
    /// its own <c>jwt_secret</c> checks: the core's <c>OCTOPUS_JWT_SECRET</c>, set in code (the
    /// tutorial's D13). Null: the environment's.
    /// </summary>
    public string? JwtSecret { get; set; }

    /// <summary>
    /// The named API keys an <c>ApiKeyAuthMiddleware</c> without its own <c>api_keys</c>
    /// takes, name to key: the core's <c>OCTOPUS_API_KEYS</c>, set in code (D13). A key can't
    /// hold <c>,</c>, <c>:</c> or <c>|</c>. Null: the environment's.
    /// </summary>
    public IDictionary<string, string>? ApiKeys { get; set; }

    /// <summary>
    /// Values the core reads as environment variables, set in code (D13): a webhook wait's
    /// <c>secret_env</c>, <c>OCTOPUS_API_KEYS</c> with roles, <c>REDIS_URL</c>, ... Up to
    /// 11.0.0 the core read only the native environment, so on Linux and macOS a value set
    /// with <c>Environment.SetEnvironmentVariable</c> was never seen. Like environment
    /// variables they are the process's: an engine made later with other values replaces
    /// them. <see cref="JwtSecret"/> and <see cref="ApiKeys"/> win over the same names here.
    /// </summary>
    public IDictionary<string, string> Environment { get; set; } = new Dictionary<string, string>();

    /// <summary>
    /// The SQLite file that keeps the jobs and their waits, over every blueprint's
    /// <c>persistence:</c> (the tutorial's D17), as Python's <c>sqlite_path=</c>. Null: the
    /// blueprints decide. Don't open this file in the app's process (with
    /// <c>Microsoft.Data.Sqlite</c>, say): two SQLite libraries in one process don't see
    /// each other's locks, which can corrupt it (D18). Read the jobs through
    /// <see cref="OctopusLiveEngine.StateStore"/> (<c>GetStateAsync</c>,
    /// <c>ListStatesAsync</c>), which asks the core, or open the file from another process.
    /// </summary>
    public string? StorePath { get; set; }

    internal IEnumerable<(string Name, string Value)> CoreEnvironment()
    {
        var values = new Dictionary<string, string>(Environment);
        if (JwtSecret != null) values["OCTOPUS_JWT_SECRET"] = JwtSecret;
        if (ApiKeys != null)
        {
            values["OCTOPUS_API_KEYS"] = string.Join(",", ApiKeys.Select(k => $"{k.Key}={k.Value}"));
        }
        return values.Select(kv => (kv.Key, kv.Value));
    }

    /// <summary>
    /// What <c>/openapi.json</c> says about your API (the tutorial's D19): its title,
    /// version, description and contact. Up to 11.0.0 it always named the engine.
    /// </summary>
    public ApiDocsInfo ApiDocs { get; set; } = new();

    internal string ToolingName => Tooling switch
    {
        ToolingAccess.ApiKey => "api_key",
        ToolingAccess.Open => "open",
        ToolingAccess.Disabled => "disabled",
        _ => "local",
    };
}

/// <summary>The API docs' <c>info</c>: <see cref="EngineOptions.ApiDocs"/>.</summary>
public sealed class ApiDocsInfo
{
    /// <summary>The docs' title, also the <c>/docs</c> page's.</summary>
    public string Title { get; set; } = "OCTOPUS Live Engine API";

    /// <summary>Your API's version.</summary>
    public string Version { get; set; } = "1.0.0";

    /// <summary>What the API is for; markdown. None by default.</summary>
    public string? Description { get; set; }

    /// <summary>Who to contact about the API, all optional.</summary>
    public string? ContactName { get; set; }

    /// <inheritdoc cref="ContactName"/>
    public string? ContactEmail { get; set; }

    /// <inheritdoc cref="ContactName"/>
    public string? ContactUrl { get; set; }
}

/// <summary>Whether a client IP is this machine's, for the core's tooling access rule.</summary>
internal static class AccessRules
{
    public static bool IsLoopback(string ip) =>
        ip == "localhost" || (IPAddress.TryParse(ip, out var a) && IPAddress.IsLoopback(a.IsIPv4MappedToIPv6 ? a.MapToIPv4() : a));
}
