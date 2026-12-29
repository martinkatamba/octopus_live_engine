using System.Reflection;
using System.Runtime.InteropServices;

namespace Octopus.LiveEngine.Core;

/// <summary>A buffer the core allocated; free it with <see cref="NativeMethods.octopus_buf_free"/>.</summary>
[StructLayout(LayoutKind.Sequential)]
internal unsafe struct OctopusBuf
{
    public byte* Ptr;
    public nuint Len;
    public nuint Cap;
}

/// <summary>
/// The C <c>OctopusStateStore</c>: a host's state store, for
/// <see cref="NativeMethods.octopus_set_host_state_store"/>. Each field is an
/// unmanaged function pointer; see the comments for their signatures.
/// </summary>
[StructLayout(LayoutKind.Sequential)]
internal unsafe struct OctopusStateStore
{
    /// <summary><c>int (void*, byte* state, nuint, void* out)</c>.</summary>
    public void* Save;
    /// <summary><c>int (void*, byte* jobId, nuint, void* out)</c>.</summary>
    public void* Get;
    /// <summary><c>int (void*, byte* workflow, nuint, nuint limit, void* out)</c>.</summary>
    public void* List;
    /// <summary><c>int (void*, byte* jobId, nuint, byte* eventJson, nuint, void* out)</c>; may be null.</summary>
    public void* Publish;
}

/// <summary>
/// The core's C ABI (core/crates/octopus-ffi/include/octopus.h). Callbacks are
/// passed as unmanaged function pointers to <c>[UnmanagedCallersOnly]</c>
/// methods, so there are no delegates to keep alive.
/// </summary>
internal static unsafe partial class NativeMethods
{
    internal const string Library = "octopus_ffi";

    /// <summary>The contract this SDK was written against; see <c>CONTRACT_VERSION</c> in the core.</summary>
    internal const uint ExpectedContractVersion = 1;

    internal const int OK = 0;
    internal const int ErrArgument = 1;
    internal const int ErrNotFound = 2;
    internal const int ErrEngine = 3;
    internal const int ErrWorkflow = 4;
    internal const int ErrPanic = 5;
    internal const uint StateNoTracePayloads = 1;

    /// <summary>Overrides where the library is loaded from.</summary>
    internal const string LibraryEnvVar = "OCTOPUS_CORE_LIB";

    static NativeMethods()
    {
        NativeLibrary.SetDllImportResolver(typeof(NativeMethods).Assembly, Resolve);
    }

    private static string FileName =>
        OperatingSystem.IsWindows() ? "octopus_ffi.dll"
        : OperatingSystem.IsMacOS() ? "liboctopus_ffi.dylib"
        : "liboctopus_ffi.so";

    /// <summary>
    /// <c>OCTOPUS_CORE_LIB</c>, then the usual probing (a NuGet package's
    /// <c>runtimes/&lt;rid&gt;/native</c>), then a build in this repository's
    /// <c>core/target</c>, for development.
    /// </summary>
    private static IntPtr Resolve(string name, Assembly assembly, DllImportSearchPath? searchPath)
    {
        if (name != Library) return IntPtr.Zero;
        var fromEnv = Environment.GetEnvironmentVariable(LibraryEnvVar);
        if (!string.IsNullOrEmpty(fromEnv)) return NativeLibrary.Load(fromEnv);
        if (NativeLibrary.TryLoad(name, assembly, searchPath, out var handle)) return handle;
        // The newest build wins, so a fresh debug build isn't shadowed by an old release one.
        var builds = DevelopmentBuilds().Where(File.Exists).Distinct()
            .OrderByDescending(File.GetLastWriteTimeUtc);
        foreach (var candidate in builds)
        {
            if (NativeLibrary.TryLoad(candidate, out handle)) return handle;
        }
        return IntPtr.Zero;
    }

    private static IEnumerable<string> DevelopmentBuilds()
    {
        foreach (var start in new[] { AppContext.BaseDirectory, Directory.GetCurrentDirectory() })
        {
            for (var dir = new DirectoryInfo(start); dir != null; dir = dir.Parent)
            {
                foreach (var root in new[] { "core", Path.Combine("octopus_live_engine", "core") })
                {
                    foreach (var profile in new[] { "release", "debug" })
                    {
                        yield return Path.Combine(dir.FullName, root, "target", profile, FileName);
                    }
                }
            }
        }
    }

    [LibraryImport(Library)]
    internal static partial OctopusBuf octopus_core_version();

    [LibraryImport(Library)]
    internal static partial uint octopus_contract_version();

    [LibraryImport(Library)]
    internal static partial OctopusBuf octopus_last_error();

    [LibraryImport(Library)]
    internal static partial void octopus_buf_free(OctopusBuf buf);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial IntPtr octopus_engine_new(string? configJson);

    [LibraryImport(Library)]
    internal static partial void octopus_engine_free(IntPtr engine);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_register_blueprint(IntPtr engine, string blueprint);

    /// <summary><paramref name="call"/>: <c>int (void*, byte*, nuint, byte*, nuint, void*)</c>; <paramref name="has"/>: <c>bool (void*, byte*, nuint)</c>.</summary>
    [LibraryImport(Library)]
    internal static partial int octopus_set_activity_resolver(IntPtr engine, void* call, void* has, IntPtr userData);

    /// <summary>Keeps the engine's jobs in the host's store; a null <paramref name="store"/> goes back to memory.</summary>
    [LibraryImport(Library)]
    internal static partial int octopus_set_host_state_store(IntPtr engine, OctopusStateStore* store, IntPtr userData);

    [LibraryImport(Library)]
    internal static partial void octopus_out_write(void* outBuf, byte* bytes, nuint len);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_execute_endpoint(
        IntPtr engine, string workflow, long endpointIndex, string? route, string? method,
        string? inputJson, uint flags, out OctopusBuf output);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_initiate_async(IntPtr engine, string workflow, string? inputJson, uint flags, out OctopusBuf output);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_initiate_async_from(
        IntPtr engine, string workflow, string? route, string? method, string? inputJson, uint flags, out OctopusBuf output);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_signal(
        IntPtr engine, string jobId, string name, string? dataJson, string? byJson, uint flags, out OctopusBuf output);

    /// <summary>A paused job's answer (D24). Not in libraries before core 0.9.0.</summary>
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_paused_answer(
        IntPtr engine, string workflow, string jobId, string? outputJson, out OctopusBuf output);

    /// <summary><c>GET .../result/{job_id}</c> (D24). Not in libraries before core 0.9.0.</summary>
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_call_result(
        IntPtr engine, string workflow, string jobId, string? callerJson, out OctopusBuf output);

    /// <summary><c>POST .../signal/{job_id}</c> (D24). Not in libraries before core 0.9.0.</summary>
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_call_signal(
        IntPtr engine, string workflow, string jobId, string? name, string? dataJson, string? callerJson, out OctopusBuf output);

    /// <summary><c>POST .../webhook/{name}[/{job_id}]</c> with the raw body (D24). Not in libraries before core 0.9.0.</summary>
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_call_webhook(
        IntPtr engine, string workflow, string name, string? jobId, string? headersJson,
        byte* body, nuint bodyLen, out OctopusBuf output);

    /// <summary>The seconds the activity call on this thread has left (its step's <c>timeout_seconds</c>), negative for no limit. From core 0.18.0.</summary>
    [LibraryImport(Library)]
    internal static partial double octopus_activity_time_left();

    /// <summary>Keeps the jobs in one of the core's stores (<c>sqlite</c>, <c>redis</c>, ...) with its settings as JSON; it keeps waits. From core 0.18.0.</summary>
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_set_state_store(IntPtr engine, string storeType, string? configJson);

    /// <summary>Sets a value the core reads as an environment variable, over the process's; null forgets it. From core 0.18.0.</summary>
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_set_env(string name, string? value);

    /// <summary>The declared routes: <c>[{workflow_name, method, route, status_code, has_body, can_wait, ...}]</c>, in blueprint order; <c>can_wait</c> from core 0.18.0.</summary>
    [LibraryImport(Library)]
    internal static partial int octopus_declared_routes(IntPtr engine, out OctopusBuf output);

    /// <summary>What a declared route takes as files (D45): JSON null, or <c>{files, body_cap, request_body}</c>. Not in libraries before core 0.17.0.</summary>
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_route_files(
        IntPtr engine, string workflow, string method, string route, out OctopusBuf output);

    /// <summary>Takes a request's files (D45): <c>{"form": {fields, files, descriptors}}</c> or <c>{"refused": {status, headers, body}}</c>.</summary>
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_upload_take(
        IntPtr engine, string workflow, string method, string route, string? contentType,
        byte* body, nuint bodyLen, out OctopusBuf output);

    /// <summary>The answer to a body over a route's <c>body_cap</c> (D45).</summary>
    [LibraryImport(Library)]
    internal static partial int octopus_upload_too_large(ulong bodyCap, out OctopusBuf output);

    /// <summary>Where an uploaded file is kept (D45), as a JSON string; <see cref="ErrNotFound"/> once it's gone.</summary>
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_upload_path(string descriptorJson, out OctopusBuf output);

    /// <summary>Lets go of an uploaded file now (D45).</summary>
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_upload_discard(string descriptorJson);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_save_state(IntPtr engine, string stateJson);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_get_state(IntPtr engine, string jobId, uint flags, out OctopusBuf output);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_list_states(IntPtr engine, string? workflow, nuint limit, uint flags, out OctopusBuf output);

    /// <summary>The newest jobs as the job lists show them (D29). Not in libraries before core 0.6.0.</summary>
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_list_jobs(IntPtr engine, string? workflow, nuint limit, out OctopusBuf output);

    /// <summary><paramref name="callback"/>: <c>void (void*, byte*, nuint)</c>. Returns 0 on failure.</summary>
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial ulong octopus_subscribe_events(IntPtr engine, string jobId, void* callback, IntPtr userData);

    [LibraryImport(Library)]
    internal static partial void octopus_unsubscribe(IntPtr engine, ulong subscription);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_blueprint_middleware_new(IntPtr engine, string workflow, nuint index, out IntPtr middleware);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_blueprint_auth_check_new(IntPtr engine, string workflow, out nuint after, out IntPtr middleware);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_register_auth_middleware(IntPtr engine, string name, string? credential);

    [LibraryImport(Library)]
    internal static partial void octopus_middleware_free(IntPtr middleware);

    [LibraryImport(Library)]
    internal static partial int octopus_middleware_chain(IntPtr engine, out OctopusBuf output);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_middleware_before(IntPtr engine, nuint index, string requestJson, out OctopusBuf output);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_middleware_after(IntPtr engine, nuint index, string requestJson, string responseJson);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_middleware_run_before(IntPtr middleware, string requestJson, out OctopusBuf output);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_middleware_run_after(IntPtr middleware, string requestJson, string responseJson);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_client_ip(IntPtr engine, string? peer, string? forwardedFor, string? realIp, out OctopusBuf output);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_tooling_decision(IntPtr engine, string requestJson, out OctopusBuf output);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    [return: MarshalAs(UnmanagedType.U1)]
    internal static partial bool octopus_api_key_allows(IntPtr engine, string? header, string? query);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_compile_endpoint_diagram(
        IntPtr engine, string workflow, string? jobId, string? route, string? method, out OctopusBuf output);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial int octopus_visualizer_page(string routePrefix, string defaultDomain, string activityLanguage, out OctopusBuf output);

    [LibraryImport(Library)]
    internal static partial int octopus_start_worker(IntPtr engine);

    [LibraryImport(Library)]
    internal static partial int octopus_stop_worker(IntPtr engine);

    /// <summary>The buffer's bytes as UTF-8 text; frees the buffer.</summary>
    internal static string Take(OctopusBuf buf)
    {
        if (buf.Ptr == null) return string.Empty;
        try
        {
            return System.Text.Encoding.UTF8.GetString(buf.Ptr, checked((int)buf.Len));
        }
        finally
        {
            octopus_buf_free(buf);
        }
    }
}
