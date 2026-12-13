namespace Octopus.LiveEngine.Domain.Services;

/// <summary>Job IDs (decision D16).</summary>
public static class JobIds
{
    /// <summary><c>job_</c> and a random version 4 UUID. Job IDs are opaque: nothing may parse them.</summary>
    public static string NewJobId() => $"job_{Guid.NewGuid()}";
}
