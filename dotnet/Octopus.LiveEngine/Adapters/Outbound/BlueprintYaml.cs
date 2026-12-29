using System.Text;
using YamlDotNet.Core;
using YamlDotNet.Core.Events;
using YamlDotNet.RepresentationModel;

namespace Octopus.LiveEngine.Adapters.Outbound;

/// <summary>
/// A blueprint's YAML with its anchors and aliases expanded, for the readers that
/// don't follow them: the core's, and ours reading one route at a time.
/// </summary>
internal static class BlueprintYaml
{
    /// <summary>
    /// <paramref name="yaml"/> itself when it has no alias (<c>*name</c>) or merge key
    /// (<c>&lt;&lt;</c>); otherwise the same blueprint written out with each alias replaced by
    /// what its anchor names, and each merge key by the entries it brings (a key the
    /// mapping sets itself wins). Plain scalars are written as they were, so the core
    /// reads each value as it would have read the file.
    /// </summary>
    public static string ExpandAliases(string yaml)
    {
        if (!UsesAliases(yaml)) return yaml;
        var stream = new YamlStream();
        stream.Load(new StringReader(yaml));
        if (stream.Documents.Count == 0) return yaml;
        var root = stream.Documents[0].RootNode;
        var sb = new StringBuilder();
        switch (root)
        {
            case YamlMappingNode m:
                WriteMapping(sb, m, 0, new HashSet<YamlNode>(ReferenceEqualityComparer.Instance));
                break;
            case YamlSequenceNode s:
                WriteSequence(sb, s, 0, new HashSet<YamlNode>(ReferenceEqualityComparer.Instance));
                break;
            default:
                return yaml;
        }
        return sb.ToString();
    }

    // An alias, or a plain `<<` (a merge key; one used as a value is expanded too, harmlessly).
    private static bool UsesAliases(string yaml)
    {
        var parser = new Parser(new StringReader(yaml));
        while (parser.MoveNext())
        {
            if (parser.Current is AnchorAlias or Scalar { Value: "<<", Style: ScalarStyle.Plain }) return true;
        }
        return false;
    }

    private static List<(YamlNode Key, YamlNode Value)> Entries(YamlMappingNode m, ISet<YamlNode> open)
    {
        var own = new List<(YamlNode, YamlNode)>();
        var merged = new List<(YamlNode, YamlNode)>();
        var seen = new HashSet<string>(StringComparer.Ordinal);
        foreach (var (k, v) in m.Children)
        {
            if (k is YamlScalarNode { Value: "<<", Style: ScalarStyle.Plain or ScalarStyle.Any })
            {
                continue;
            }
            own.Add((k, v));
            if (k is YamlScalarNode ks) seen.Add(ks.Value ?? "");
        }
        foreach (var (k, v) in m.Children)
        {
            if (k is not YamlScalarNode { Value: "<<", Style: ScalarStyle.Plain or ScalarStyle.Any }) continue;
            var sources = v switch
            {
                YamlMappingNode one => new List<YamlNode> { one },
                YamlSequenceNode many => many.Children.ToList(),
                _ => throw new YamlException(v.Start, v.End, "a merge key (<<) takes a mapping or a list of mappings"),
            };
            // The first mapping listed wins over the ones after it.
            foreach (var source in sources)
            {
                if (source is not YamlMappingNode sm)
                {
                    throw new YamlException(source.Start, source.End, "a merge key (<<) takes a mapping or a list of mappings");
                }
                if (!open.Add(sm)) throw new YamlException(sm.Start, sm.End, "a merge key brings in the mapping it is in");
                foreach (var (mk, mv) in Entries(sm, open))
                {
                    var name = (mk as YamlScalarNode)?.Value ?? "";
                    if (seen.Add(name)) merged.Add((mk, mv));
                }
                open.Remove(sm);
            }
        }
        own.AddRange(merged);
        return own;
    }

    private static void WriteMapping(StringBuilder sb, YamlMappingNode m, int indent, ISet<YamlNode> open)
    {
        if (!open.Add(m)) throw new YamlException(m.Start, m.End, "an alias names a mapping it is inside");
        foreach (var (k, v) in Entries(m, open))
        {
            sb.Append(' ', indent).Append(Key(k)).Append(':');
            WriteValue(sb, v, indent, open);
        }
        open.Remove(m);
    }

    private static void WriteSequence(StringBuilder sb, YamlSequenceNode s, int indent, ISet<YamlNode> open)
    {
        if (!open.Add(s)) throw new YamlException(s.Start, s.End, "an alias names a list it is inside");
        foreach (var item in s.Children)
        {
            sb.Append(' ', indent).Append('-');
            switch (item)
            {
                case YamlMappingNode im when im.Children.Count > 0:
                {
                    if (!open.Add(im)) throw new YamlException(im.Start, im.End, "an alias names a mapping it is inside");
                    var entries = Entries(im, open);
                    if (entries.Count == 0)
                    {
                        sb.Append(" {}\n");
                    }
                    else
                    {
                        // `- key: value`, the entry's other keys under it.
                        for (var i = 0; i < entries.Count; i++)
                        {
                            var (k, v) = entries[i];
                            if (i == 0) sb.Append(' ');
                            else sb.Append(' ', indent + 2);
                            sb.Append(Key(k)).Append(':');
                            WriteValue(sb, v, indent + 2, open);
                        }
                    }
                    open.Remove(im);
                    break;
                }
                case YamlSequenceNode iseq when iseq.Children.Count > 0:
                    sb.Append('\n');
                    WriteSequence(sb, iseq, indent + 2, open);
                    break;
                default:
                    sb.Append(' ');
                    WriteInline(sb, item);
                    sb.Append('\n');
                    break;
            }
        }
        open.Remove(s);
    }

    // A value after `key:`, which is at `indent`.
    private static void WriteValue(StringBuilder sb, YamlNode v, int indent, ISet<YamlNode> open)
    {
        switch (v)
        {
            case YamlMappingNode m when m.Children.Count > 0:
                sb.Append('\n');
                WriteMapping(sb, m, indent + 2, open);
                break;
            case YamlSequenceNode s when s.Children.Count > 0:
                sb.Append('\n');
                WriteSequence(sb, s, indent + 2, open);
                break;
            default:
                sb.Append(' ');
                WriteInline(sb, v);
                sb.Append('\n');
                break;
        }
    }

    private static void WriteInline(StringBuilder sb, YamlNode v)
    {
        switch (v)
        {
            case YamlMappingNode:
                sb.Append("{}");
                break;
            case YamlSequenceNode:
                sb.Append("[]");
                break;
            case YamlScalarNode s:
                sb.Append(Scalar(s));
                break;
            default:
                sb.Append("null");
                break;
        }
    }

    private static string Key(YamlNode k) => k is YamlScalarNode s ? Scalar(s) : throw new YamlException(k.Start, k.End, "a key must be a plain value");

    // A plain scalar as written, so the core types it as it would have (true, 3, null...);
    // anything quoted or in a block (| or >) as a double-quoted string.
    private static string Scalar(YamlScalarNode s)
    {
        var value = s.Value ?? "";
        if (s.Style is ScalarStyle.Plain or ScalarStyle.Any && s.Tag.IsEmpty)
        {
            return value.Length == 0 ? "null" : value;
        }
        var sb = new StringBuilder("\"");
        foreach (var ch in value)
        {
            sb.Append(ch switch
            {
                '\\' => "\\\\",
                '"' => "\\\"",
                '\n' => "\\n",
                '\t' => "\\t",
                '\r' => "",
                _ => ch.ToString(),
            });
        }
        return sb.Append('"').ToString();
    }
}
