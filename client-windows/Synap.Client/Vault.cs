using System.Runtime.CompilerServices;
using System.Text.Json;

namespace Synap.Client;

public sealed class VaultException(string message) : Exception(message);

public record PluginInfo(string Id, string Version, int Views, int DataDefinitions)
{
    public string Kind => Views == 0 ? "数据插件" : DataDefinitions == 0 ? "UI 插件" : "UI 与数据插件";
    public string Summary => $"{Kind}  ·  {Views} 个视图  ·  {DataDefinitions} 项数据定义";
    public string Revision => Version[..Math.Min(12, Version.Length)];
}
public record SchemaInfo(string Id, string Plugin, long Entities);
public record ProjectionInfo(string Name, string Plugin);

public record VaultInfo(bool Created, string Version, PluginInfo[] Plugins, SchemaInfo[] Schemas,
    string[] Views, string Name, string Root, string Custody, int Issues)
{
    public ProjectionInfo[] PluginProjections { get; init; } = [];
}

public record WorkspacePage(string Id, string Title, string? Icon, string? Projection,
    string? EntityId, JsonElement? Prefix, bool Today)
{
    public bool IsTodo => Projection == "synap.workspace/todos";
    public bool Listed { get; init; } = true;
    public bool ShowsProjection(string name) => Projection == name && Prefix == null && !Today;
}

public record Entry(string? Id, string Title, string Text, DateTime? Time = null,
    bool? Done = null, string? Schema = null)
{
    public RowView? View { get; init; }
    public RowView? Trail { get; init; }
    public bool IsTodo => Schema == "synap.workspace/todo@1";
    public bool Editable => Id != null && (IsTodo || Schema is "std/record@1" or "synap.workspace/note@1");
    public bool Checkable => Id != null && Done.HasValue;
    public bool ShowDocument => !Checkable;
    public override string ToString() => Heading;
    public string Heading => string.IsNullOrWhiteSpace(Title) ? Text.Split('\n')[0] : Title;
    public string Summary => !string.IsNullOrWhiteSpace(Title) ? Text :
        Text.IndexOf('\n') is var split && split >= 0 ? Text[(split + 1)..] : string.Empty;
}

internal static class Fields
{
    internal static JsonElement Field(this JsonElement obj, string name) =>
        obj.ValueKind == JsonValueKind.Object && obj.TryGetProperty(name, out var prop) ? prop : default;
    internal static string? Str(this JsonElement obj, string name) =>
        obj.Field(name) is { ValueKind: JsonValueKind.String } s ? s.GetString() : null;
    internal static string? Ref(this JsonElement obj, string name) => obj.Field(name).Str("$ref");
    internal static bool? Done(this JsonElement obj) => obj.Field("done").ValueKind switch
    {
        JsonValueKind.True => true,
        JsonValueKind.False => false,
        _ => null
    };
}

public sealed partial class Vault : IDisposable
{
    private readonly SessionHandle _handle;
    private ViewCatalog _views = ViewCatalog.Empty;

    public static string EngineVersion => NativeMethods.TakeResult(NativeMethods.EngineVersion()).GetString()!;

    public static Task<JsonElement> PreviewAsync(string source) =>
        Task.Run(() => NativeMethods.TakeResult(NativeMethods.Preview(source)));

    private Vault(string path)
    {
        var response = NativeMethods.Open(path, out _handle);
        try { NativeMethods.TakeResult(response); }
        catch { _handle.Dispose(); throw; }
    }

    public static Task<Vault> OpenAsync(string path) => Task.Run(() => new Vault(Path.GetFullPath(path)));
    public void Dispose() => _handle.Dispose();

    public async IAsyncEnumerable<string?> WatchAsync([EnumeratorCancellation] CancellationToken stop = default)
    {
        using var watch = NativeMethods.Watch(_handle);
        if (watch.IsInvalid) throw new VaultException("无法订阅资料库变更。");
        using var registration = stop.Register(() => NativeMethods.CancelWatch(watch));
        while (!stop.IsCancellationRequested)
        {
            var update = await Task.Run(() => NativeMethods.TakeResult(NativeMethods.Wait(watch))).ConfigureAwait(false);
            if (update.ValueKind == JsonValueKind.Null || stop.IsCancellationRequested) yield break;
            yield return update.Str("root");
        }
    }

    private JsonElement Send(object request) =>
        NativeMethods.TakeResult(NativeMethods.Request(_handle, JsonSerializer.Serialize(request)));

    public Task<VaultInfo> StatusAsync() => Task.Run(() =>
    {
        var status = Send(new { op = "status" });
        var catalog = Send(new { op = "catalog" });
        _views = _views.Refresh(catalog, id => Send(new { op = "view", id }));
        var plugins = ReadPlugins(catalog);
        var schemas = catalog.GetProperty("schemas").EnumerateArray()
            .Select(s => new SchemaInfo(s.GetProperty("id").GetString()!, s.GetProperty("plugin").GetString()!,
                s.GetProperty("entities").GetInt64())).ToArray();
        var views = catalog.GetProperty("views").EnumerateArray()
            .Select(v => v.GetProperty("id").GetString()!).ToArray();
        return new VaultInfo(status.GetProperty("created").GetBoolean(),
            status.GetProperty("version").GetString()!, plugins, schemas, views,
            status.Str("name")!, status.Str("root") ?? "", status.Str("custody")!,
            catalog.GetProperty("issues").GetArrayLength())
        {
            PluginProjections = catalog.GetProperty("projections").EnumerateArray()
                .Where(p => p.Str("plugin") is not (null or "sys" or "std" or "synap.search" or
                    "synap.workspace" or "synap.settings" or "synap.terminal"))
                .Select(p => new ProjectionInfo(p.Str("name")!, p.Str("plugin")!))
                .OrderBy(p => p.Name, StringComparer.Ordinal).ToArray()
        };
    });

    private JsonElement ReadWindow(string projection, JsonElement? prefix, bool today, string? after = null, int limit = 100)
    {
        var window = new Dictionary<string, object> { ["kind"] = "page", ["limit"] = limit };
        if (after != null) window["after"] = after;
        var query = new Dictionary<string, object> { ["projection"] = projection, ["window"] = window };
        if (prefix.HasValue) query["prefix"] = prefix.Value;
        if (today)
        {
            // sys/timeline uses negative milliseconds. Reverse both half-open boundaries.
            var day = DateTime.Today;
            query["range"] = new
            {
                start = 1 - new DateTimeOffset(day.AddDays(1)).ToUnixTimeMilliseconds(),
                end = 1 - new DateTimeOffset(day).ToUnixTimeMilliseconds()
            };
        }
        return Send(new { op = "read", queries = new { main = query } }).GetProperty("results").GetProperty("main");
    }

    public Task<WorkspacePage[]> PagesAsync(bool includeHidden = false) => Task.Run(() =>
    {
        var pages = new List<WorkspacePage>();
        string? after = null;
        do
        {
            var result = ReadWindow(includeHidden ? "synap.workspace/all_pages" : "synap.workspace/pages", null, false, after);
            foreach (var row in result.GetProperty("rows").EnumerateArray())
            {
                var v = row.GetProperty("value");
                pages.Add(new WorkspacePage(v.Ref("id")!, v.Str("title")!, v.Str("icon"), v.Str("projection"),
                    v.Ref("entity"), v.Field("prefix") is { ValueKind: JsonValueKind.Array } p ? p : null,
                    v.Str("window") == "today") { Listed = v.Field("listed").ValueKind != JsonValueKind.False });
            }
            after = result.Str("next");
        } while (after != null);
        return pages.ToArray();
    });

    public Task<Entry[]> ReadAsync(WorkspacePage page) => ReadRowsAsync(page, false);

    public Task<Entry[]> ChildrenAsync(string projection, JsonElement? prefix) =>
        ReadRowsAsync(new WorkspacePage("", "", null, projection, null, prefix, false), true);

    private Task<Entry[]> ReadRowsAsync(WorkspacePage page, bool nested) => Task.Run(() =>
    {
        if (page.EntityId != null) return new[] { Get(page.EntityId) };
        var result = ReadWindow(page.Projection!, page.Prefix, page.Today, limit: nested ? 12 : 100);
        // Use plain entries for children. A self-referencing collection cannot expand indefinitely.
        var views = nested ? ViewCatalog.Empty : _views;
        var rows = result.GetProperty("rows").EnumerateArray().Select(r => r.GetProperty("value")).ToArray();
        var entities = new Dictionary<string, JsonElement>();
        if (views.NeedsEntities(page.Projection!))
        {
            foreach (var ids in rows.Select(r => r.Ref("id")).OfType<string>().Distinct().Chunk(32))
            {
                try
                {
                    var batch = Send(new { op = "get_many", ids });
                    foreach (var item in batch.GetProperty("results").EnumerateArray())
                        if (item.Str("status") == "ok") entities[item.Str("id")!] = item.GetProperty("entity");
                }
                catch (VaultException) { /* Oversized snapshots can still render their projection fields. */ }
            }
        }
        return rows.Select(value =>
        {
            var entity = entities.GetValueOrDefault(value.Ref("id") ?? "");
            var view = views.Match(page.Projection!, value, entity);
            var time = value.Field("at_ms");
            var text = value.Str("excerpt") ?? value.Str("body") ?? "";
            var title = value.Str("title") ?? "";
            if (title.Length == 0 && text.Length == 0)
                title = page.IsTodo ? "未命名待办" : value.GetRawText();
            return new Entry(value.Ref("id"), title, text,
                time.ValueKind == JsonValueKind.Number && time.GetInt64() > 0
                    ? DateTimeOffset.FromUnixTimeMilliseconds(time.GetInt64()).LocalDateTime : null, value.Done())
            {
                View = view,
                Trail = view?.Slot == "root" ? null : views.Match(page.Projection!, value, entity, trail: true)
            };
        }).ToArray();
    });

    private Entry Get(string id)
    {
        var entity = Send(new { op = "get", id });
        if (entity.Field("deleted").ValueKind == JsonValueKind.True)
            throw new VaultException("该记录已删除。");
        var traits = entity.GetProperty("traits");
        return new Entry(id, traits.Field("std/Titled@1").Str("title") ?? "",
            traits.Field("std/HasText@1").Str("body") ?? "",
            Done: traits.Field("std/Checkable@1").Done(), Schema: entity.Str("schema"));
    }

    public Task<Entry> GetAsync(string id) => Task.Run(() => Get(id));

    public Task<JsonElement> SchemaAsync(string id) => Task.Run(() => Send(new { op = "schema", id }));
    public Task<string> ConstructAsync(string schema, Dictionary<string, object?> args) => Task.Run(() =>
        Send(new { op = "create", schema, args }).GetProperty("id").GetString()!);
    public Task CallAsync(string id, string facet, string method, Dictionary<string, object?> args) =>
        Task.Run(() => { Send(new { op = "call", id, facet, method, args }); });

    public Task UpdateAsync(Entry entry, string text) => Task.Run(() =>
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(text);
        if (!entry.Editable) throw new VaultException("此类型不支持编辑。");
        if (entry.IsTodo)
            Send(new { op = "call", id = entry.Id, facet = "std/Titled@1", method = "set_title", args = new { title = text } });
        else
            Send(new { op = "call", id = entry.Id, facet = "std/HasText@1", method = "set_body", args = new { body = text } });
    });

    public Task SetDoneAsync(string id, bool done) => Task.Run(() =>
    {
        Send(new { op = "call", id, facet = "std/Checkable@1", method = "set_done", args = new { done } });
    });

    public Task DeleteAsync(Entry entry) => Task.Run(() =>
    {
        if (!entry.Editable) throw new VaultException("此类型不支持删除。");
        Send(new { op = "delete", id = entry.Id });
    });

    public Task<Entry[]> SearchAsync(string query) => Task.Run(() =>
        Send(new { op = "search", query }).EnumerateArray()
            .Select(hit => new Entry(hit.Str("id"), hit.Str("title") ?? "", hit.Str("excerpt") ?? ""))
            .ToArray());

    public Task CreateAsync(string text, bool todo) => Task.Run(() =>
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(text);
        if (todo)
            Send(new { op = "create", schema = "synap.workspace/todo@1", args = new { title = text } });
        else
            Send(new { op = "create", schema = "std/record@1", args = new { body = text } });
    });
}
