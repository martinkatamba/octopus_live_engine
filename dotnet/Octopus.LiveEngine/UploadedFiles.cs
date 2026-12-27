using System.Collections;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;
using Octopus.LiveEngine.Core;

namespace Octopus.LiveEngine;

/// <summary>
/// An uploaded file's descriptor (D43, D45): what a route with <c>files:</c> puts in the
/// job's data under the file's name, never the bytes. An activity reads the bytes with
/// <see cref="UploadedFiles.ReadBytes(object)"/>.
/// </summary>
public sealed class UploadedFile
{
    [JsonPropertyName("id")] public string Id { get; set; } = "";
    [JsonPropertyName("filename")] public string Filename { get; set; } = "";
    [JsonPropertyName("content_type")] public string ContentType { get; set; } = "";
    [JsonPropertyName("size")] public long Size { get; set; }
    [JsonPropertyName("sha256")] public string Sha256 { get; set; } = "";
}

/// <summary>
/// The file a descriptor names isn't kept any more: its <c>keep</c> ran out, the engine
/// closed, it was discarded, or it was uploaded to another process. A 410: it isn't
/// retried. Named as in Python and the core, so an <c>exceptions</c> entry naming
/// <c>UploadGone</c> matches on every SDK.
/// </summary>
public sealed class UploadGone : KeyNotFoundException
{
    public UploadGone(string message) : base(message) { }

    /// <summary>410 Gone.</summary>
    public int StatusCode => 410;
}

/// <summary>
/// Reading the files a route took (D45). A route with <c>files:</c> takes
/// <c>multipart/form-data</c>; each file is kept in a private temporary directory in this
/// process, for the file's <c>keep</c> (an hour by default), until <see cref="Discard"/>, or
/// until the engine closes. The job's data holds its descriptor: pass that (the dictionary,
/// a <see cref="JsonElement"/> or <see cref="JsonNode"/>, or an <see cref="UploadedFile"/>).
/// The descriptor must carry the file's <c>sha256</c> as well as its <c>id</c>.
/// </summary>
public static class UploadedFiles
{
    /// <summary>The file's bytes. Throws <see cref="UploadGone"/> once it isn't kept.</summary>
    public static byte[] ReadBytes(object descriptor)
    {
        var path = GetPath(descriptor);
        try
        {
            return File.ReadAllBytes(path);
        }
        catch (IOException)
        {
            throw new UploadGone($"the uploaded file '{Filename(descriptor)}' isn't kept any more");
        }
    }

    /// <summary>Where the file is kept, to open it yourself. Throws <see cref="UploadGone"/>
    /// once it isn't kept.</summary>
    public static string GetPath(object descriptor)
    {
        var path = CoreEngine.UploadPath(Json(descriptor), out var gone);
        if (path == null)
        {
            // The core's message is `[UploadGone,LookupError:410] ...`: the type is the
            // exception's own.
            var message = gone.StartsWith('[') && gone.IndexOf(']') is var end and > 0
                ? gone[(end + 1)..].Trim()
                : gone;
            throw new UploadGone(message);
        }
        return path;
    }

    /// <summary>Lets go of the file now, instead of when its <c>keep</c> runs out. A file
    /// that's gone already is no error.</summary>
    public static void Discard(object descriptor) => CoreEngine.UploadDiscard(Json(descriptor));

    internal static string Json(object descriptor) => descriptor switch
    {
        null => "{}",
        string s => s,
        JsonElement e => e.GetRawText(),
        JsonNode n => n.ToJsonString(),
        UploadedFile f => JsonSerializer.Serialize(f),
        IDictionary d => JsonSerializer.Serialize(ToStringKeys(d)),
        _ => JsonSerializer.Serialize(descriptor),
    };

    private static Dictionary<string, object?> ToStringKeys(IDictionary d)
    {
        var out_ = new Dictionary<string, object?>();
        foreach (DictionaryEntry kv in d) out_[kv.Key.ToString()!] = kv.Value;
        return out_;
    }

    private static string Filename(object descriptor)
    {
        try
        {
            return JsonNode.Parse(Json(descriptor))?["filename"]?.GetValue<string>() ?? "";
        }
        catch (Exception)
        {
            return "";
        }
    }
}
