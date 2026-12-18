using Microsoft.Win32.SafeHandles;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace Synap.Client;

internal sealed class SessionHandle : SafeHandleZeroOrMinusOneIsInvalid
{
    public SessionHandle() : base(true) { }

    protected override bool ReleaseHandle()
    {
        NativeMethods.Close(handle);
        return true;
    }
}

internal sealed class WatchHandle : SafeHandleZeroOrMinusOneIsInvalid
{
    public WatchHandle() : base(true) { }

    protected override bool ReleaseHandle()
    {
        NativeMethods.Unwatch(handle);
        return true;
    }
}

internal static partial class NativeMethods
{
    private const string Library = "synap_native";

    [LibraryImport(Library, EntryPoint = "synap_engine_version")]
    internal static partial nint EngineVersion();

    [LibraryImport(Library, EntryPoint = "synap_preview", StringMarshalling = StringMarshalling.Utf8)]
    internal static partial nint Preview(string source);

    [LibraryImport(Library, EntryPoint = "synap_open", StringMarshalling = StringMarshalling.Utf8)]
    internal static partial nint Open(string path, out SessionHandle session);

    [LibraryImport(Library, EntryPoint = "synap_request", StringMarshalling = StringMarshalling.Utf8)]
    internal static partial nint Request(SessionHandle session, string json);

    [LibraryImport(Library, EntryPoint = "synap_watch")]
    internal static partial WatchHandle Watch(SessionHandle session);

    [LibraryImport(Library, EntryPoint = "synap_wait")]
    internal static partial nint Wait(WatchHandle watch);

    [LibraryImport(Library, EntryPoint = "synap_cancel_watch")]
    internal static partial void CancelWatch(WatchHandle watch);

    [LibraryImport(Library, EntryPoint = "synap_unwatch")]
    internal static partial void Unwatch(nint watch);

    [LibraryImport(Library, EntryPoint = "synap_close")]
    internal static partial void Close(nint session);

    [LibraryImport(Library, EntryPoint = "synap_free")]
    private static partial void Free(nint buffer);

    internal static JsonElement TakeResult(nint buffer)
    {
        if (buffer == 0) throw new VaultException("内核没有返回数据。");
        try
        {
            using var json = JsonDocument.Parse(Marshal.PtrToStringUTF8(buffer)!);
            if (json.RootElement.TryGetProperty("error", out var error))
                throw new VaultException(error.GetProperty("message").GetString()!);
            return json.RootElement.GetProperty("data").Clone();
        }
        finally
        {
            Free(buffer);
        }
    }
}
