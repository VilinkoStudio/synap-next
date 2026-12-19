using System.Text.Json;

namespace Synap.Client;

public sealed partial class Vault
{
    private static PluginInfo[] ReadPlugins(JsonElement catalog)
    {
        var counts = new Dictionary<string, (int Views, int Data)>();
        foreach (var group in new[] { "views", "schemas", "traits", "components", "implementations", "projections" })
        {
            foreach (var item in catalog.GetProperty(group).EnumerateArray())
            {
                if (item.Str("plugin") is not { } owner) continue;
                var count = counts.GetValueOrDefault(owner);
                if (group == "views") count.Views++;
                else count.Data++;
                counts[owner] = count;
            }
        }
        return catalog.GetProperty("plugins").EnumerateArray().Select(plugin =>
        {
            var id = plugin.Str("id")!;
            var count = counts.GetValueOrDefault(id);
            return new PluginInfo(id, plugin.Str("version") ?? "", count.Views, count.Data);
        }).ToArray();
    }

    public Task<string> PluginSourceAsync(string id) => Task.Run(() =>
        Send(new { op = "plugin_source", id }).GetProperty("source").GetString()!);

    public Task<PluginReview> StagePluginAsync(string source) => Task.Run(() =>
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(source);
        var report = Send(new { op = "stage_plugin", source });
        var draft = report.GetProperty("draft").GetString()!;
        var root = report.GetProperty("root").GetString()!;
        void Finish(bool apply) => Send(new { op = "finish_plugin", draft, root, apply });
        try
        {
            var step = report.GetProperty("steps")[0];
            var id = step.GetProperty("plugin").GetString()!;
            var plugins = ReadPlugins(report.GetProperty("catalog"));
            var current = ReadPlugins(Send(new { op = "catalog" }));
            var lost = current.Select(p => p.Id).Except(plugins.Select(p => p.Id)).ToArray();
            var plugin = plugins.Single(p => p.Id == id);
            return new PluginReview(plugin, current.Any(p => p.Id == id), report, lost, Finish);
        }
        catch
        {
            Finish(false);
            throw;
        }
    });
}

public sealed class PluginReview : IAsyncDisposable
{
    private readonly Action<bool> _finish;
    private bool _finished;
    public PluginInfo Plugin { get; }
    public bool IsUpdate { get; }
    public string[] Changes { get; }
    public string? BlockReason { get; }
    public long Migrated { get; }

    internal PluginReview(PluginInfo plugin, bool update, JsonElement report, string[] lost, Action<bool> finish)
    {
        _finish = finish;
        Plugin = plugin;
        IsUpdate = update;
        Changes = report.GetProperty("definitions").EnumerateArray().Select(item =>
        {
            var action = item.Str("kind") switch
            {
                "added" => "新增", "removed" => "移除", "major" => "升级大版本", _ => "更新"
            };
            return $"{action}  {item.Str("key")}";
        }).ToArray();
        var migration = report.GetProperty("migration");
        Migrated = migration.GetProperty("migrated").GetInt64();
        int failed = migration.GetProperty("failed").GetArrayLength();
        if (report.GetProperty("main_moved").GetBoolean()) BlockReason = "资料库已变化，请重新预览。";
        else if (failed > 0) BlockReason = $"有 {failed} 条记录迁移失败，请检查插件的升级逻辑。";
        else if (lost.Length > 0) BlockReason = $"会导致以下插件失效，请先检查依赖。{string.Join("、", lost)}";
        else if (Changes.Length == 0 && Migrated == 0) BlockReason = "插件定义没有变化，无需安装。";
        else if (report.GetProperty("steps")[0].GetProperty("reload_on_open").GetBoolean())
            BlockReason = "这个插件由启动时的源码提供，请更新对应的源文件。";
    }

    public async Task ApplyAsync()
    {
        ObjectDisposedException.ThrowIf(_finished, this);
        if (BlockReason != null) throw new InvalidOperationException(BlockReason);
        await Task.Run(() => _finish(true));
        _finished = true;
    }

    public async ValueTask DisposeAsync()
    {
        if (_finished) return;
        try { await Task.Run(() => _finish(false)); }
        catch (ObjectDisposedException) { /* NativeSession drops its outstanding draft on close. */ }
        _finished = true;
    }
}
