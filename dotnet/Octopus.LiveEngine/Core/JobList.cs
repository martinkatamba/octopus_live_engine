using System.Text.Json.Nodes;
using Octopus.LiveEngine.Domain.Models;

namespace Octopus.LiveEngine.Core;

/// <summary>The job lists' items (<c>/api/jobs</c>, <c>/api/visualizer/jobs</c>).</summary>
internal static class JobList
{
    /// <summary>The trace activity of the step that settled a job (the core's <c>SETTLE_ACTIVITY</c>).</summary>
    private const string SettleActivity = "terminate_settle";

    /// <summary>
    /// The core's items with the names this SDK listed before as well:
    /// <c>route_id</c>, <c>route_method</c> and <c>execution_time_ms</c>.
    /// </summary>
    public static string WithAliases(string json)
    {
        if (JsonNode.Parse(json) is not JsonArray items) return "[]";
        foreach (var node in items)
        {
            if (node is not JsonObject item) continue;
            item["route_id"] = item["route"]?.DeepClone();
            item["route_method"] = item["method"]?.DeepClone();
            item["execution_time_ms"] = item["duration_ms"]?.DeepClone();
        }
        return items.ToJsonString();
    }

    /// <summary>
    /// The items worked out here, for an octopus_ffi library older than
    /// <c>octopus_list_jobs</c>, as the core's <c>job_list_item</c> does.
    /// </summary>
    public static string FromStates(IEnumerable<ExecutionState> states)
    {
        var items = new JsonArray();
        foreach (var s in states)
        {
            var host = FirstNonEmpty(s.ClientHost, DataString(s, "client_host"), DataString(s, "client_ip")) ?? "127.0.0.1";
            items.Add(new JsonObject
            {
                ["job_id"] = s.JobId,
                ["workflow_name"] = s.WorkflowName,
                ["workflow"] = s.WorkflowName,
                ["status"] = s.Status.ToString(),
                ["status_code"] = StatusCode(s),
                ["settled_by"] = SettledBy(s),
                ["route"] = string.IsNullOrEmpty(s.Route) ? "-" : s.Route,
                ["method"] = string.IsNullOrEmpty(s.Method) ? "POST" : s.Method.ToUpperInvariant(),
                ["source_ip"] = host,
                ["client_host"] = host,
                ["duration_ms"] = s.DurationMs,
                ["started_at"] = s.StartedAt,
                ["finished_at"] = s.FinishedAt,
                ["error"] = s.Error,
                ["error_type"] = s.ErrorType,
            });
        }
        return items.ToJsonString();
    }

    /// <summary>The code the job was answered with; a job stored before D29 keeps the old rule.</summary>
    internal static int StatusCode(ExecutionState s)
    {
        if (s.StatusCode is int answered and > 0) return answered;
        return s.Status switch
        {
            ExecutionStatus.FAILED or ExecutionStatus.ROLLED_BACK => s.ErrorCode is int code and > 0 ? code : 500,
            ExecutionStatus.COMPLETED => 200,
            _ => 0,
        };
    }

    /// <summary>The settle step that ended a completed job, or null.</summary>
    internal static string? SettledBy(ExecutionState s) =>
        s.Status == ExecutionStatus.COMPLETED
            ? s.Traces.LastOrDefault(t => t.ActivityName == SettleActivity)?.StepId
            : null;

    private static string? DataString(ExecutionState s, string key) =>
        s.Data.TryGetValue(key, out var v) ? v?.ToString() : null;

    private static string? FirstNonEmpty(params string?[] values) =>
        values.FirstOrDefault(v => !string.IsNullOrEmpty(v));
}
