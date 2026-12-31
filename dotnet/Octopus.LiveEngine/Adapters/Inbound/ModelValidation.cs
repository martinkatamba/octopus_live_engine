using System.Collections;
using System.ComponentModel.DataAnnotations;
using System.Reflection;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace Octopus.LiveEngine.Adapters.Inbound;

/// <summary>
/// Checks a JSON value against a model registered with <c>RegisterModel&lt;T&gt;</c> (the
/// tutorial's D4): it must hold the model's required fields (the tutorial's D24), read as
/// the model with the engine's JSON options, and fit the model's DataAnnotations
/// (<c>[Required]</c>, <c>[Range]</c>, <c>[MinLength]</c>, ...), its nested models' too,
/// and <see cref="IValidatableObject"/>. The errors take Python's shape, pydantic's:
/// <c>{type, loc, msg, input}</c>, <c>loc</c> starting with <c>body</c> or
/// <c>response</c>.
/// </summary>
/// <remarks>
/// A field is required, as in pydantic, when the model can't be built without it: a
/// parameter of the constructor System.Text.Json uses that has no default value, a
/// <c>required</c> member, or one marked <c>[JsonRequired]</c>. A <c>[Required]</c>
/// property is required too, and must not be null.
/// </remarks>
internal static class ModelValidation
{
    private const int MaxDepth = 32;

    /// <summary>The error type of a model System.Text.Json can't build at all (the
    /// tutorial's D21): the app's mistake, never the client's.</summary>
    public const string ModelError = "model_error";

    public static List<Dictionary<string, object?>> Check(Type model, JsonElement value, JsonSerializerOptions options, string where) =>
        Check(model, value, options, where, out _);

    /// <summary>As <see cref="Check(Type, JsonElement, JsonSerializerOptions, string)"/>,
    /// giving the model read from the value when it fits (null when it doesn't).</summary>
    public static List<Dictionary<string, object?>> Check(Type model, JsonElement value, JsonSerializerOptions options, string where, out object? checkedModel)
    {
        checkedModel = null;
        var errors = new List<Dictionary<string, object?>>();
        var missing = new List<List<object>>();
        Present(model, value, new List<object> { where }, options, errors, missing, 0);
        object? instance;
        try
        {
            instance = value.Deserialize(model, options);
        }
        catch (JsonException ex)
        {
            // System.Text.Json refuses a missing `required` member too: already said.
            if (missing.Count == 0) errors.Add(Error("json_invalid", Loc(where, ex.Path), Reason(ex), null));
            return errors;
        }
        catch (Exception ex)
        {
            // A type System.Text.Json can't build ("Each parameter in the deserialization
            // constructor ..."), or one it doesn't support: no value fits it (D21).
            errors.Add(Error(ModelError, new List<object> { where }, $"{model.Name} can't be read: {ex.Message}", null));
            return errors;
        }
        if (instance == null)
        {
            errors.Add(Error("model_type", new List<object> { where }, $"Input should be an object ({model.Name})", null));
            return errors;
        }
        var found = new List<Dictionary<string, object?>>();
        Walk(instance, new List<object> { where }, options, found, 0);
        // A field that's missing is one error, not also its default's.
        errors.AddRange(found.Where(e => !missing.Any(m => StartsWith((List<object>)e["loc"]!, m))));
        if (errors.Count == 0) checkedModel = instance;
        return errors;
    }

    /// <summary>
    /// A form's text fields as JSON for <see cref="Check(Type, JsonElement, JsonSerializerOptions, string, out object?)"/>
    /// (the tutorial's D28). A form sends only text, so a field the model reads as a number
    /// or a bool is taken from text as pydantic does: <c>"3"</c> is 3, <c>"true"</c>,
    /// <c>"on"</c> or <c>"1"</c> is true. Anything else stays text, and the check says why
    /// it doesn't fit.
    /// </summary>
    public static JsonElement FormFields(Type model, System.Text.Json.Nodes.JsonObject fields, JsonSerializerOptions options)
    {
        var comparison = options.PropertyNameCaseInsensitive ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal;
        var props = model.GetProperties(BindingFlags.Public | BindingFlags.Instance)
            .Where(p => p.GetIndexParameters().Length == 0 && p.GetCustomAttribute<JsonIgnoreAttribute>() == null)
            .ToList();
        var form = new System.Text.Json.Nodes.JsonObject();
        foreach (var (name, node) in fields)
        {
            var text = node is System.Text.Json.Nodes.JsonValue v && v.TryGetValue<string>(out var s) ? s : null;
            var prop = props.FirstOrDefault(p => string.Equals(JsonName(p, options), name, comparison));
            var type = prop == null ? null : Nullable.GetUnderlyingType(prop.PropertyType) ?? prop.PropertyType;
            form[name] = text != null && type != null ? FromText(text, type) ?? node?.DeepClone() : node?.DeepClone();
        }
        return JsonSerializer.SerializeToElement(form);
    }

    // A form field's text as the number or bool the model reads it as, or null to keep it text.
    private static System.Text.Json.Nodes.JsonNode? FromText(string text, Type type)
    {
        var t = text.Trim();
        if (type == typeof(bool))
        {
            return t.ToLowerInvariant() switch
            {
                "true" or "1" or "on" or "yes" or "y" or "t" => System.Text.Json.Nodes.JsonValue.Create(true),
                "false" or "0" or "off" or "no" or "n" or "f" => System.Text.Json.Nodes.JsonValue.Create(false),
                _ => null,
            };
        }
        var integral = type == typeof(int) || type == typeof(long) || type == typeof(short) || type == typeof(byte)
            || type == typeof(uint) || type == typeof(ulong) || type == typeof(ushort) || type == typeof(sbyte);
        var real = type == typeof(double) || type == typeof(float) || type == typeof(decimal);
        if (!integral && !real) return null;
        if (!decimal.TryParse(t, System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out var n)) return null;
        if (integral && n != decimal.Truncate(n)) return null;
        return System.Text.Json.Nodes.JsonNode.Parse(n.ToString(System.Globalization.CultureInfo.InvariantCulture));
    }

    /// <summary>
    /// Why System.Text.Json can't read <paramref name="model"/> with these options, or null
    /// when it can. Mounting the routes asks it of each route's models (the tutorial's D21),
    /// so a model no answer can fit stops the app instead of failing after the work is done.
    /// </summary>
    public static string? CantRead(Type model, JsonSerializerOptions options)
    {
        try
        {
            JsonSerializer.Deserialize("{}", model, options);
            return null;
        }
        catch (JsonException)
        {
            return null;    // {} lacks something: the model itself is readable
        }
        catch (Exception ex)
        {
            return ex.Message;
        }
    }

    /// <summary>The JSON names of the fields a model can't be built without, and of its
    /// <c>[Required]</c> properties, in declaration order (the API docs' <c>required</c>).</summary>
    public static List<string> RequiredNames(Type model, JsonNamingPolicy? naming)
    {
        var names = new List<string>();
        foreach (var p in model.GetProperties(BindingFlags.Public | BindingFlags.Instance))
        {
            if (p.GetIndexParameters().Length > 0 || p.GetCustomAttribute<JsonIgnoreAttribute>() != null) continue;
            if (IsRequired(model, p) || p.GetCustomAttribute<RequiredAttribute>(true) != null) names.Add(JsonName(p, naming));
        }
        return names;
    }

    // Whether the model can't be built without the property: a constructor parameter
    // without a default, a `required` member, or [JsonRequired].
    private static bool IsRequired(Type model, PropertyInfo p)
    {
        if (p.GetCustomAttribute<JsonRequiredAttribute>(true) != null) return true;
        if (p.GetCustomAttributes().Any(a => a.GetType().FullName == "System.Runtime.CompilerServices.RequiredMemberAttribute")) return true;
        var ctor = JsonConstructor(model);
        return ctor != null && ctor.GetParameters().Any(a =>
            !a.HasDefaultValue && !a.IsOptional && string.Equals(a.Name, p.Name, StringComparison.OrdinalIgnoreCase));
    }

    // The constructor System.Text.Json builds the model with: the one marked
    // [JsonConstructor], else the public parameterless one, else the only public one.
    private static ConstructorInfo? JsonConstructor(Type model)
    {
        var all = model.GetConstructors(BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.Instance);
        var marked = all.FirstOrDefault(c => c.GetCustomAttribute<JsonConstructorAttribute>() != null);
        if (marked != null) return marked;
        var open = all.Where(c => c.IsPublic).ToList();
        if (open.Any(c => c.GetParameters().Length == 0) || model.IsValueType) return null;
        return open.Count == 1 ? open[0] : null;
    }

    // Each required field the value lacks, as pydantic's `missing`, in the nested models
    // and lists of models too.
    private static void Present(Type model, JsonElement value, List<object> loc, JsonSerializerOptions options,
        List<Dictionary<string, object?>> errors, List<List<object>> missing, int depth)
    {
        if (depth > MaxDepth || value.ValueKind != JsonValueKind.Object || !IsModel(model)) return;
        var comparison = options.PropertyNameCaseInsensitive ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal;
        foreach (var p in model.GetProperties(BindingFlags.Public | BindingFlags.Instance))
        {
            if (p.GetIndexParameters().Length > 0 || p.GetCustomAttribute<JsonIgnoreAttribute>() != null) continue;
            var name = JsonName(p, options);
            var here = new List<object>(loc) { name };
            JsonElement? field = null;
            foreach (var member in value.EnumerateObject())
            {
                if (string.Equals(member.Name, name, comparison)) { field = member.Value; break; }
            }
            if (field == null)
            {
                if (!IsRequired(model, p)) continue;
                errors.Add(Error("missing", here, "Field required", value.Clone()));
                missing.Add(here);
                continue;
            }
            var type = Nullable.GetUnderlyingType(p.PropertyType) ?? p.PropertyType;
            if (IsModel(type))
            {
                Present(type, field.Value, here, options, errors, missing, depth + 1);
            }
            else if (field.Value.ValueKind == JsonValueKind.Array && ItemType(type) is { } item && IsModel(item))
            {
                var i = 0;
                foreach (var element in field.Value.EnumerateArray())
                {
                    Present(item, element, new List<object>(here) { i }, options, errors, missing, depth + 1);
                    i++;
                }
            }
        }
    }

    private static Type? ItemType(Type t)
    {
        if (t.IsArray) return t.GetElementType();
        if (t == typeof(string) || !typeof(IEnumerable).IsAssignableFrom(t) || typeof(IDictionary).IsAssignableFrom(t)) return null;
        return t.IsGenericType ? t.GetGenericArguments()[0] : null;
    }

    private static bool StartsWith(List<object> loc, List<object> prefix) =>
        loc.Count >= prefix.Count && prefix.Select((x, i) => Equals(x, loc[i])).All(b => b);

    private static void Walk(object instance, List<object> loc, JsonSerializerOptions options, List<Dictionary<string, object?>> errors, int depth)
    {
        if (depth > MaxDepth) return;
        var type = instance.GetType();
        var context = new ValidationContext(instance);
        foreach (var p in type.GetProperties(BindingFlags.Public | BindingFlags.Instance))
        {
            if (p.GetIndexParameters().Length > 0 || p.GetCustomAttribute<JsonIgnoreAttribute>() != null) continue;
            var value = p.GetValue(instance);
            var here = new List<object>(loc) { JsonName(p, options) };
            context.MemberName = p.Name;
            context.DisplayName = JsonName(p, options);
            var failed = false;
            foreach (var attr in p.GetCustomAttributes<ValidationAttribute>(true))
            {
                var result = attr.GetValidationResult(value, context);
                if (result == ValidationResult.Success || result == null) continue;
                errors.Add(Error(Kind(attr), here, result.ErrorMessage ?? "Invalid value", value));
                failed = true;
                if (attr is RequiredAttribute) break;
            }
            if (failed || value == null) continue;
            if (IsModel(value.GetType()))
            {
                Walk(value, here, options, errors, depth + 1);
            }
            else if (value is IEnumerable items and not string and not IDictionary)
            {
                var i = 0;
                foreach (var item in items)
                {
                    if (item != null && IsModel(item.GetType())) Walk(item, new List<object>(here) { i }, options, errors, depth + 1);
                    i++;
                }
            }
        }
        if (instance is IValidatableObject self)
        {
            foreach (var result in self.Validate(new ValidationContext(instance)))
            {
                var members = result.MemberNames.ToList();
                if (members.Count == 0) members.Add("");
                foreach (var m in members)
                {
                    var here = new List<object>(loc);
                    var prop = m.Length > 0 ? type.GetProperty(m) : null;
                    if (prop != null) here.Add(JsonName(prop, options));
                    else if (m.Length > 0) here.Add(m);
                    errors.Add(Error("value_error", here, result.ErrorMessage ?? "Invalid value", null));
                }
            }
        }
    }

    // A class or record of the app's own: not a string, a collection or a framework type.
    private static bool IsModel(Type t) =>
        t.IsClass && t != typeof(string) && !typeof(IEnumerable).IsAssignableFrom(t)
        && t.Namespace?.StartsWith("System", StringComparison.Ordinal) != true;

    private static string JsonName(PropertyInfo p, JsonSerializerOptions options) => JsonName(p, options.PropertyNamingPolicy);

    private static string JsonName(PropertyInfo p, JsonNamingPolicy? naming) =>
        p.GetCustomAttribute<JsonPropertyNameAttribute>()?.Name
        ?? naming?.ConvertName(p.Name)
        ?? p.Name;

    // Pydantic's names where one fits.
    private static string Kind(ValidationAttribute attr) => attr switch
    {
        RequiredAttribute => "missing",
        RangeAttribute => "range",
        MinLengthAttribute => "too_short",
        MaxLengthAttribute => "too_long",
        StringLengthAttribute => "string_length",
        RegularExpressionAttribute => "string_pattern_mismatch",
        _ => "value_error",
    };

    // `$.items[0].qty` as ["body", "items", 0, "qty"].
    private static List<object> Loc(string where, string? path)
    {
        var loc = new List<object> { where };
        if (string.IsNullOrEmpty(path)) return loc;
        foreach (var part in path.TrimStart('$').Split('.', StringSplitOptions.RemoveEmptyEntries))
        {
            var name = part;
            var bracket = name.IndexOf('[');
            if (bracket < 0)
            {
                loc.Add(name);
                continue;
            }
            if (bracket > 0) loc.Add(name[..bracket]);
            foreach (var index in name[bracket..].Split(new[] { '[', ']' }, StringSplitOptions.RemoveEmptyEntries))
            {
                loc.Add(int.TryParse(index, out var n) ? n : index.Trim('\''));
            }
        }
        return loc;
    }

    // System.Text.Json's message, without the path and position it appends.
    private static string Reason(JsonException ex)
    {
        var msg = ex.Message;
        var cut = msg.IndexOf(" Path: ", StringComparison.Ordinal);
        return cut > 0 ? msg[..cut] : msg;
    }

    private static Dictionary<string, object?> Error(string type, List<object> loc, string msg, object? input) => new()
    {
        ["type"] = type,
        ["loc"] = loc,
        ["msg"] = msg,
        ["input"] = input,
    };
}
