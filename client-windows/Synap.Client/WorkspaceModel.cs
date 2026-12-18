using CommunityToolkit.Mvvm.ComponentModel;

namespace Synap.Client;

public sealed partial class WorkspaceModel(string path) : ObservableObject, IDisposable
{
    public string Path { get; } = path;
    private Vault? _vault;
    private int _generation;
    private string _search = "";
    private bool _closed;

    [ObservableProperty] private bool connected;
    [ObservableProperty] private VaultInfo? info;
    [ObservableProperty] private string heading = "";
    [ObservableProperty] private string actionTitle = "记一条";
    [ObservableProperty] private string emptyTitle = "";
    [ObservableProperty] private string emptyHint = "";
    [ObservableProperty] private Entry[] entries = [];
    [ObservableProperty] private bool showEmpty;
    [ObservableProperty] private bool loading;
    [ObservableProperty, NotifyPropertyChangedFor(nameof(HasError))] private string? error;
    public bool HasError => Error != null;
    [ObservableProperty] private bool showLimit;
    public WorkspacePage? Current { get; private set; }

    public async Task<WorkspacePage[]> OpenAsync()
    {
        ObjectDisposedException.ThrowIf(_closed, this);
        if (_vault != null) throw new InvalidOperationException("资料库已经打开。");
        var vault = await Vault.OpenAsync(Path);
        try
        {
            var info = await vault.StatusAsync();
            var pages = await vault.PagesAsync();
            if (_closed) { vault.Dispose(); return []; }
            _vault = vault;
            Info = info;
            Connected = true;
            return pages;
        }
        catch { vault.Dispose(); throw; }
    }

    public async Task<VaultInfo> RefreshInfoAsync()
    {
        ObjectDisposedException.ThrowIf(_closed, this);
        var vault = _vault ?? throw new InvalidOperationException("请先打开资料库。");
        var current = await vault.StatusAsync();
        if (!_closed) Info = current;
        return current;
    }

    public async Task DisplayAsync(WorkspacePage page, string search)
    {
        Current = page;
        _search = search;
        bool searching = search.Length > 0;
        Heading = searching ? "搜索结果" : page.Title;
        ActionTitle = page.IsTodo ? "新建待办" : "记一条";
        EmptyTitle = searching ? "没有找到相关记录" : page.IsTodo ? "暂无待办" :
            page.Today ? "今天还没有记录" : "这里还没有记录";
        EmptyHint = searching ? "换个关键词再试试" : page.IsTodo ? "新建一个待办，记下接下来要做的事" :
            "按 Ctrl+N，记下此刻的想法";
        Error = null;
        ShowEmpty = ShowLimit = false;
        Loading = true;
        Entries = [];
        await ReadAsync(page, search);
    }

    private async Task ReadAsync(WorkspacePage page, string search)
    {
        var generation = ++_generation;
        bool searching = search.Length > 0;
        try
        {
            var rows = searching ? await _vault!.SearchAsync(search) : await _vault!.ReadAsync(page);
            if (generation != _generation) return;
            Error = null;
            if (!Entries.SequenceEqual(rows)) Entries = rows;
            ShowEmpty = rows.Length == 0;
            ShowLimit = rows.Length == (searching ? 50 : 100);
        }
        catch (Exception e) { if (generation == _generation) Error = e.Message; }
        finally { if (generation == _generation) Loading = false; }
    }

    // Start before the initial page read. MainWatcher coalesces bursts of changes.
    public async Task ObserveAsync(CancellationToken stop)
    {
        try
        {
            await foreach (var root in _vault!.WatchAsync(stop))
            {
                if (_closed || stop.IsCancellationRequested) break;
                if (!_closed && Info?.Root != root)
                {
                    try { await RefreshInfoAsync(); }
                    catch (Exception e) { if (!_closed) Error = $"无法刷新资料库状态。{e.Message}"; }
                }
                if (!_closed && Current is { } page) await ReadAsync(page, _search);
            }
        }
        catch (Exception e)
        {
            if (!_closed && !stop.IsCancellationRequested) Error = $"资料库订阅中断，重新打开应用可重试。{e.Message}";
        }
    }

    public Task<PluginReview> StagePluginAsync(string source) => _vault!.StagePluginAsync(source);
    public Task<string> PluginSourceAsync(string id) => _vault!.PluginSourceAsync(id);
    public Task SaveAsync(string text, bool todo) => _vault!.CreateAsync(text, todo);
    public Task UpdateAsync(Entry entry, string text) => _vault!.UpdateAsync(entry, text);
    public Task DeleteAsync(Entry entry) => _vault!.DeleteAsync(entry);
    public Task SetDoneAsync(string id, bool done) => _vault!.SetDoneAsync(id, done);
    public Task<Entry> GetAsync(string id) => _vault!.GetAsync(id);
    public Task<Entry[]> ChildrenAsync(string projection, System.Text.Json.JsonElement? prefix) =>
        _vault!.ChildrenAsync(projection, prefix);
    public Task<System.Text.Json.JsonElement> SchemaAsync(string id) => _vault!.SchemaAsync(id);
    public Task<string> ConstructAsync(string schema, Dictionary<string, object?> args) => _vault!.ConstructAsync(schema, args);
    public Task CallAsync(string id, string facet, string method, Dictionary<string, object?> args) =>
        _vault!.CallAsync(id, facet, method, args);

    public void Dispose()
    {
        _closed = true;
        _generation++;
        _vault?.Dispose();
        _vault = null;
        Connected = false;
        Info = null;
    }
}
