using System.Collections;
using System.ComponentModel.DataAnnotations;
using System.Reflection;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace Octopus.LiveEngine.Adapters.Inbound;

/// <summary>
/// Checks a JSON value against a model registered with <c>RegisterModel&lt;T&gt;</c> (the
/// tutorial's D4): it must read as the model with the engine's JSON options, and fit the
/// model's DataAnnotations (<c>[Required]</c>, <c>[Range]</c>, <c>[MinLength]</c>, ...), its
/// nested models' too, and <see cref="IValidatableObject"/>. The errors take Python's
/// shape, pydantic's: <c>{type, loc, msg, input}</c>, <c>loc</c> starting with
/// <c>body</c> or <c>response</c>.
/// </summary>
internal static class ModelValidation
{
    private const int MaxDepth = 32;

    public static List<Dictionary<string, object?>> Check(Type model, JsonElement value, JsonSerializerOptions options, string where)
    {
        var errors = new List<Dictionary<string, object?>>();
        object? instance;
        try
        {
            instance = value.Deserialize(model, options);
        }
        catch (JsonException ex)
        {
            errors.Add(Error("json_invalid", Loc(where, ex.Path), Reason(ex), null));
            return errors;
        }
        catch (NotSupportedException ex)
        {
            errors.Add(Error("json_invalid", new List<object> { where }, ex.Message, null));
            return errors;
        }
        if (instance == null)
        {
            errors.Add(Error("model_type", new List<object> { where }, $"Input should be an object ({model.Name})", null));
            return errors;
        }
        Walk(instance, new List<object> { where }, options, errors, 0);
        return errors;
    }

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

    private static string JsonName(PropertyInfo p, JsonSerializerOptions options) =>
        p.GetCustomAttribute<JsonPropertyNameAttribute>()?.Name
        ?? options.PropertyNamingPolicy?.ConvertName(p.Name)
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
