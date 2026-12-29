using System.Collections.Concurrent;
using Octopus.LiveEngine.Domain.Models;
using Octopus.LiveEngine.Domain.Ports;
using YamlDotNet.Core;
using YamlDotNet.Serialization;
using YamlDotNet.Serialization.NamingConventions;

namespace Octopus.LiveEngine.Adapters.Outbound;

public class ApiEndpointsYamlConverter : IYamlTypeConverter
{
    // Each route is read by the deserializer reading the file (rootDeserializer), not
    // by one of our own: a deserializer kept in a static field was shared by every
    // engine in the process, and YamlDotNet's caches aren't safe to share.
    public bool Accepts(Type type) => type == typeof(List<ApiEndpointConfig>);

    public object? ReadYaml(IParser parser, Type type, ObjectDeserializer rootDeserializer)
    {
        if (parser.TryConsume<YamlDotNet.Core.Events.SequenceStart>(out _))
        {
            var list = new List<ApiEndpointConfig>();
            while (!parser.TryConsume<YamlDotNet.Core.Events.SequenceEnd>(out _))
            {
                if (rootDeserializer(typeof(ApiEndpointConfig)) is ApiEndpointConfig item) list.Add(item);
            }
            return list;
        }

        if (parser.TryConsume<YamlDotNet.Core.Events.MappingStart>(out _))
        {
            var list = new List<ApiEndpointConfig>();
            while (!parser.TryConsume<YamlDotNet.Core.Events.MappingEnd>(out _))
            {
                var key = parser.Consume<YamlDotNet.Core.Events.Scalar>().Value;
                if (key == "endpoints" || key == "routes")
                {
                    if (parser.TryConsume<YamlDotNet.Core.Events.SequenceStart>(out _))
                    {
                        while (!parser.TryConsume<YamlDotNet.Core.Events.SequenceEnd>(out _))
                        {
                            if (rootDeserializer(typeof(ApiEndpointConfig)) is ApiEndpointConfig item) list.Add(item);
                        }
                    }
                }
                else
                {
                    parser.SkipThisAndNestedEvents();
                }
            }
            return list;
        }

        parser.SkipThisAndNestedEvents();
        return new List<ApiEndpointConfig>();
    }

    // Only reads: the engine writes blueprints out without these converters.
    public void WriteYaml(IEmitter emitter, object? value, Type type, ObjectSerializer serializer)
    {
    }
}

/// <summary>
/// Reads <c>middlewares:</c>, where an entry is a mapping or a bare name:
/// <c>- CorrelationIdMiddleware</c> is <c>- name: CorrelationIdMiddleware</c>
/// with the defaults.
/// </summary>
public class MiddlewaresYamlConverter : IYamlTypeConverter
{
    public bool Accepts(Type type) => type == typeof(List<MiddlewareConfig>);

    public object? ReadYaml(IParser parser, Type type, ObjectDeserializer rootDeserializer)
    {
        var list = new List<MiddlewareConfig>();
        if (!parser.TryConsume<YamlDotNet.Core.Events.SequenceStart>(out _))
        {
            parser.SkipThisAndNestedEvents();
            return list;
        }
        while (!parser.TryConsume<YamlDotNet.Core.Events.SequenceEnd>(out _))
        {
            if (parser.TryConsume<YamlDotNet.Core.Events.Scalar>(out var name))
            {
                list.Add(new MiddlewareConfig { Name = name.Value.Trim() });
                continue;
            }
            if (rootDeserializer(typeof(MiddlewareConfig)) is MiddlewareConfig item) list.Add(item);
        }
        return list;
    }

    // Only reads: the engine writes blueprints out without these converters.
    public void WriteYaml(IEmitter emitter, object? value, Type type, ObjectSerializer serializer)
    {
    }
}

public class YamlBlueprintRepository : IBlueprintRepository
{
    private readonly ConcurrentDictionary<string, WorkflowBlueprint> _blueprints = new();
    private readonly IDeserializer _deserializer;
    // The YAML each blueprint loaded from a file was written in, for the core.
    private readonly System.Runtime.CompilerServices.ConditionalWeakTable<WorkflowBlueprint, string> _sources = new();

    /// <summary>The YAML <paramref name="blueprint"/> was loaded from, or null when it was built in code.</summary>
    public string? GetSource(WorkflowBlueprint blueprint) =>
        _sources.TryGetValue(blueprint, out var text) ? text : null;

    public YamlBlueprintRepository()
    {
        _deserializer = new DeserializerBuilder()
            .WithNamingConvention(UnderscoredNamingConvention.Instance)
            .WithTypeConverter(new ApiEndpointsYamlConverter())
            .WithTypeConverter(new MiddlewaresYamlConverter())
            .IgnoreUnmatchedProperties()
            .Build();
    }

    public Task SaveBlueprintAsync(WorkflowBlueprint blueprint, CancellationToken cancellationToken = default)
    {
        if (blueprint != null)
        {
            blueprint.NormalizeEndpoints();
            if ((blueprint.Steps == null || blueprint.Steps.Count == 0) && blueprint.Api != null && blueprint.Api.Count > 0 && blueprint.Api[0].Steps != null && blueprint.Api[0].Steps.Count > 0)
            {
                blueprint.Steps = blueprint.Api[0].Steps;
            }
            _blueprints[blueprint.WorkflowName] = blueprint;
        }
        return Task.CompletedTask;
    }

    public Task<WorkflowBlueprint?> GetBlueprintAsync(string workflowName, CancellationToken cancellationToken = default)
    {
        _blueprints.TryGetValue(workflowName, out var bp);
        return Task.FromResult(bp);
    }

    public Task<IReadOnlyList<WorkflowBlueprint>> ListBlueprintsAsync(CancellationToken cancellationToken = default)
    {
        IReadOnlyList<WorkflowBlueprint> list = _blueprints.Values.ToList();
        return Task.FromResult(list);
    }

    // One load at a time per repository: a deserializer isn't safe to share between threads.
    private readonly object _loadLock = new();

    /// <summary>
    /// Loads every <c>*.yaml</c> and <c>*.yml</c> blueprint in <paramref name="directoryPath"/>.
    /// Throws when the folder doesn't exist, or when a file can't be read as a blueprint,
    /// naming the file (and the line, for a YAML mistake); then none of the folder's
    /// blueprints is added.
    /// </summary>
    public void LoadFromDirectory(string directoryPath)
    {
        if (!Directory.Exists(directoryPath))
        {
            throw new DirectoryNotFoundException(
                $"There is no blueprint folder at '{Path.GetFullPath(directoryPath)}'.");
        }

        var files = Directory.GetFiles(directoryPath, "*.yaml")
            .Concat(Directory.GetFiles(directoryPath, "*.yml"))
            .OrderBy(f => f, StringComparer.Ordinal)
            .ToList();

        lock (_loadLock)
        {
            // All or nothing: a folder with one bad file adds none of its blueprints.
            var loaded = files.Select(f => Parse(f, File.ReadAllText(f))).ToList();
            foreach (var (bp, text) in loaded) Add(bp, text);
        }
    }

    /// <summary>
    /// Loads the blueprint in <paramref name="filePath"/>: the path as given, else under the
    /// app's folder or the working directory, or one of their parents. Throws when there is
    /// no such file, or when it can't be read as a blueprint, naming the file (and the line,
    /// for a YAML mistake).
    /// </summary>
    public void LoadFromFile(string filePath)
    {
        var resolvedPath = Resolve(filePath)
            ?? throw new FileNotFoundException(
                $"There is no blueprint file '{filePath}': not at that path, nor under the app's folder " +
                $"({AppContext.BaseDirectory}), the working directory ({Directory.GetCurrentDirectory()}) or their parents.",
                filePath);

        lock (_loadLock)
        {
            var (bp, text) = Parse(resolvedPath, File.ReadAllText(resolvedPath));
            Add(bp, text);
        }
    }

    private static string? Resolve(string filePath)
    {
        if (File.Exists(filePath)) return filePath;
        var baseCombined = Path.Combine(AppContext.BaseDirectory, filePath);
        if (File.Exists(baseCombined)) return baseCombined;
        foreach (var start in new[] { AppContext.BaseDirectory, Directory.GetCurrentDirectory() })
        {
            for (var cur = new DirectoryInfo(start); cur != null; cur = cur.Parent)
            {
                var candidate = Path.Combine(cur.FullName, filePath);
                if (File.Exists(candidate)) return candidate;
            }
        }
        return null;
    }

    /// <summary>
    /// The blueprint in <paramref name="yaml"/>, read from <paramref name="file"/>, and the YAML
    /// the core is given for it: the file's own, or with its anchors expanded when it uses
    /// any (the core's reader has none).
    /// </summary>
    private (WorkflowBlueprint Blueprint, string Text) Parse(string file, string yaml)
    {
        string text;
        WorkflowBlueprint? bp;
        try
        {
            text = BlueprintYaml.ExpandAliases(yaml);
            bp = _deserializer.Deserialize<WorkflowBlueprint>(text);
        }
        catch (YamlException ex)
        {
            // The line is the file's: aliases are found, and expanded, on the file's own text.
            var where = ex.Start.Line > 0 ? $", line {ex.Start.Line}" : "";
            var reason = ex.InnerException is { } inner && ex.Message.StartsWith("(Line", StringComparison.Ordinal)
                ? inner.Message
                : ex.Message;
            throw new InvalidOperationException($"Blueprint file '{file}'{where}: {reason}", ex);
        }
        if (bp == null || string.IsNullOrWhiteSpace(bp.WorkflowName))
        {
            throw new InvalidOperationException(
                $"Blueprint file '{file}' has no workflow_name, so it isn't a blueprint the engine can run.");
        }
        return (bp, text);
    }

    private void Add(WorkflowBlueprint bp, string text)
    {
        if ((bp.Steps == null || bp.Steps.Count == 0) && bp.Api != null && bp.Api.Count > 0 && bp.Api[0].Steps != null && bp.Api[0].Steps.Count > 0)
        {
            bp.Steps = bp.Api[0].Steps;
        }
        _blueprints[bp.WorkflowName] = bp;
        _sources.AddOrUpdate(bp, text);
    }
}


