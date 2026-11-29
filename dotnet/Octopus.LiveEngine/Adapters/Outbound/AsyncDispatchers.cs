using Octopus.LiveEngine.Domain.Ports;

namespace Octopus.LiveEngine.Adapters.Outbound;

/// <summary>
/// Runs a code-registered middleware's <c>mode: async</c> activities in the background,
/// in this process. Workflow steps' async activities run on the core (in-process, or on
/// Temporal when a blueprint configures it).
/// </summary>
public class InMemoryAsyncActivityDispatcher : IAsyncActivityDispatcher
{
    public void Dispatch(string activityName, Dictionary<string, object> payload, string jobId, string stepId, IActivityExecutor localExecutor)
    {
        if (string.IsNullOrWhiteSpace(activityName) || localExecutor == null) return;

        var payloadCopy = new Dictionary<string, object>(payload);
        Task.Run(async () =>
        {
            try
            {
                await localExecutor.ExecuteActivityAsync(activityName, payloadCopy);
            }
            catch (Exception ex)
            {
                Console.WriteLine($"⚡ [InMemoryAsyncDispatcher] Background activity '{activityName}' (job={jobId}, step={stepId}) failed: {ex.Message}");
            }
        });
    }

    public string GetDispatcherType() => "IN_MEMORY";
}
