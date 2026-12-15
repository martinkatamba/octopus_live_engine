using System.Net;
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

    internal string ToolingName => Tooling switch
    {
        ToolingAccess.ApiKey => "api_key",
        ToolingAccess.Open => "open",
        ToolingAccess.Disabled => "disabled",
        _ => "local",
    };
}

/// <summary>Whether a client IP is this machine's, for the core's tooling access rule.</summary>
internal static class AccessRules
{
    public static bool IsLoopback(string ip) =>
        ip == "localhost" || (IPAddress.TryParse(ip, out var a) && IPAddress.IsLoopback(a.IsIPv4MappedToIPv6 ? a.MapToIPv4() : a));
}
