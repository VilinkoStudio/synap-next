using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Navigation;
using Synap.Client;

namespace Synap.Desktop;

public sealed partial class PluginsView : Page
{
    private MainWindow _window = null!;
    private string _query = "";

    public PluginsView() => InitializeComponent();

    protected override void OnNavigatedTo(NavigationEventArgs args)
    {
        _window = ((MainWindow.Destination)args.Parameter).Window;
        _window.Model.PropertyChanged += OnModelChanged;
        Kind.SelectedIndex = 0;
        Filter("");
    }

    protected override void OnNavigatedFrom(NavigationEventArgs args)
        => _window.Model.PropertyChanged -= OnModelChanged;

    private void OnModelChanged(object? sender, System.ComponentModel.PropertyChangedEventArgs args)
    {
        if (args.PropertyName == nameof(WorkspaceModel.Info)) Filter(_query);
    }

    internal void Filter(string query)
    {
        _query = query;
        if (_window?.Model.Info is not { } info) return;
        var results = info.Plugins.Where(p => Kind.SelectedIndex switch
            {
                1 => p.Views > 0,
                2 => p.DataDefinitions > 0,
                _ => true
            })
            .Where(p => p.Id.Contains(query, StringComparison.OrdinalIgnoreCase))
            .OrderByDescending(p => p.Views > 0).ThenBy(p => p.Id, StringComparer.Ordinal).ToArray();
        Plugins.ItemsSource = results;
        Empty.Visibility = results.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
        Summary.Text = results.Length == info.Plugins.Length ? $"已安装 {results.Length} 个插件"
            : $"显示 {results.Length} 个，共 {info.Plugins.Length} 个";
    }

    private void ChangeKind(object sender, SelectionChangedEventArgs args) => Filter(_query);

    internal void ResetFilter()
    {
        Kind.SelectedIndex = 0;
        Filter("");
    }

    private async void Import(object sender, RoutedEventArgs args) => await _window.PluginActionAsync(this, null, false);
    private async void Paste(object sender, RoutedEventArgs args) => await _window.PluginActionAsync(this, null, true);
    private async void ManagePages(object sender, RoutedEventArgs args) => await _window.ManagePluginPagesAsync(this);
    private async void Details(object sender, RoutedEventArgs args)
    {
        if (sender is Button { DataContext: PluginInfo plugin })
            await _window.PluginActionAsync(this, plugin, false);
    }

    internal void Notify(string message, InfoBarSeverity severity)
    {
        Notice.Severity = severity;
        Notice.Message = message;
        Notice.IsOpen = message.Length > 0;
    }
}

public sealed partial class MainWindow
{
    internal async Task PluginActionAsync(PluginsView page, PluginInfo? plugin, bool paste)
    {
        if (_closed || _dialogOpen) return;
        _dialogOpen = true;
        _searchDelay.Stop();
        page.Notify("", InfoBarSeverity.Informational);
        try
        {
            if (plugin != null)
            {
                await ViewSourceAsync(page, plugin);
                return;
            }
            var source = paste ? await EnterSourceAsync() : await PickSourceAsync();
            if (source == null || _closed) return;
            page.Notify("正在检查插件和资料库变更…", InfoBarSeverity.Informational);
            await using var review = await Model.StagePluginAsync(source);
            if (_closed) return;
            page.Notify("", InfoBarSeverity.Informational);
            var action = review.IsUpdate ? "更新" : "安装";
            var panel = new StackPanel { Spacing = 10 };
            panel.Children.Add(PluginText(review.Plugin.Id, "SubtitleTextBlockStyle"));
            panel.Children.Add(PluginText(review.Plugin.Summary));
            panel.Children.Add(PluginText($"修订 {review.Plugin.Revision}  ·  迁移 {review.Migrated} 条记录", "CaptionTextBlockStyle"));
            if (review.Changes.Length > 0)
                panel.Children.Add(PluginText(string.Join('\n', review.Changes)));
            panel.Children.Add(PluginText(review.BlockReason ?? "请只安装可信来源的插件。确认后，以上变更会写入当前资料库。"));
            var dialog = Dialog($"{action}插件", new ScrollViewer { Content = panel, MaxHeight = 360 });
            if (review.BlockReason == null)
            {
                dialog.PrimaryButtonText = "确认" + action;
                dialog.CloseButtonText = "取消";
            }
            if (await dialog.ShowAsync() != ContentDialogResult.Primary || _closed) return;
            try { await review.ApplyAsync(); }
            catch (VaultException e) { throw new VaultException($"未能应用变更，请重新预览。{e.Message}"); }
            if (_closed) return;
            SearchBox.Text = "";
            page.ResetFilter();
            try { await Model.RefreshInfoAsync(); }
            catch (Exception e)
            {
                if (!_closed) page.Notify($"插件已{action}，目录刷新失败。{e.Message}", InfoBarSeverity.Warning);
                return;
            }
            if (!_closed) page.Notify($"已{action} {review.Plugin.Id}", InfoBarSeverity.Success);
        }
        catch (Exception e)
        {
            if (!_closed) page.Notify($"插件操作失败。{e.Message}", InfoBarSeverity.Error);
        }
        finally { _dialogOpen = false; }
    }

    private static TextBlock PluginText(string text, string style = "BodyTextBlockStyle") => new()
    {
        Text = text, TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true,
        Style = (Style)Application.Current.Resources[style]
    };

    private async Task<string?> EnterSourceAsync()
    {
        var editor = new TextBox
        {
            AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, MinHeight = 200, MaxHeight = 340,
            PlaceholderText = "粘贴完整的 Lua 插件，例如文档中的待办视图示例",
            FontFamily = new FontFamily("Consolas"), IsSpellCheckEnabled = false
        };
        AutomationProperties.SetName(editor, "插件源码");
        var dialog = Dialog("粘贴插件源码", editor);
        dialog.PrimaryButtonText = "预览变更";
        dialog.CloseButtonText = "取消";
        dialog.IsPrimaryButtonEnabled = false;
        editor.TextChanged += (_, _) => dialog.IsPrimaryButtonEnabled = !string.IsNullOrWhiteSpace(editor.Text);
        return await dialog.ShowAsync() == ContentDialogResult.Primary ? editor.Text.ReplaceLineEndings("\n") : null;
    }

    private async Task<string?> PickSourceAsync()
    {
        var picker = new Windows.Storage.Pickers.FileOpenPicker();
        WinRT.Interop.InitializeWithWindow.Initialize(picker, WinRT.Interop.WindowNative.GetWindowHandle(this));
        picker.FileTypeFilter.Add(".lua");
        picker.FileTypeFilter.Add(".synap");
        var file = await picker.PickSingleFileAsync();
        if (file == null || _closed) return null;
        var source = await Windows.Storage.FileIO.ReadTextAsync(file);
        if (string.IsNullOrWhiteSpace(source) || source.Contains('\0'))
            throw new InvalidDataException("请选择包含完整 Lua 源码的 UTF-8 文件。");
        return source.TrimStart('\uFEFF');
    }

    private async Task ViewSourceAsync(PluginsView page, PluginInfo plugin)
    {
        var source = await Model.PluginSourceAsync(plugin.Id);
        if (_closed) return;
        var code = PluginText(source);
        code.FontFamily = new FontFamily("Consolas");
        code.FontSize = 13;
        var panel = new StackPanel { Spacing = 8 };
        panel.Children.Add(PluginText(plugin.Summary));
        panel.Children.Add(PluginText(plugin.Version, "CaptionTextBlockStyle"));
        panel.Children.Add(new ScrollViewer { Content = code, MaxHeight = 310 });
        var dialog = Dialog(plugin.Id, panel);
        dialog.PrimaryButtonText = "导出源码";
        if (await dialog.ShowAsync() != ContentDialogResult.Primary || _closed) return;
        var picker = new Windows.Storage.Pickers.FileSavePicker { SuggestedFileName = plugin.Id };
        WinRT.Interop.InitializeWithWindow.Initialize(picker, WinRT.Interop.WindowNative.GetWindowHandle(this));
        picker.FileTypeChoices.Add("Lua 源码", new List<string> { ".lua" });
        picker.FileTypeChoices.Add("Synap 单文件源码", new List<string> { ".synap" });
        var file = await picker.PickSaveFileAsync();
        if (file == null) return;
        await Windows.Storage.FileIO.WriteBytesAsync(file, System.Text.Encoding.UTF8.GetBytes(source));
        if (!_closed) page.Notify($"已导出 {file.Name}", InfoBarSeverity.Success);
    }
}
