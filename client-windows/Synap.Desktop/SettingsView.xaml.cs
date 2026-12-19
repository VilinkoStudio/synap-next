using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;
using Synap.Client;
using System.Diagnostics;

namespace Synap.Desktop;

public sealed partial class SettingsView : Page
{
    private MainWindow _window = null!;
    public SettingsView() => InitializeComponent();

    protected override async void OnNavigatedTo(NavigationEventArgs args)
    {
        _window = ((MainWindow.Destination)args.Parameter).Window;
        Mode.SelectedIndex = _window.ThemeIndex;
        Folder.Text = _window.Model.Path;
        _window.Model.PropertyChanged += OnModelChanged;
        ShowStatus(_window.Model.Info!);
        await RefreshAsync();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs args)
        => _window.Model.PropertyChanged -= OnModelChanged;

    private void OnModelChanged(object? sender, System.ComponentModel.PropertyChangedEventArgs args)
    {
        if (args.PropertyName == nameof(WorkspaceModel.Info) && _window.Model.Info is { } info)
            ShowStatus(info);
    }

    private async void Refresh(object sender, RoutedEventArgs args) => await RefreshAsync();
    private void ManagePlugins(object sender, RoutedEventArgs args) => _window.OpenPlugins();

    private async Task RefreshAsync()
    {
        RefreshButton.IsEnabled = false;
        StatusError.IsOpen = false;
        try
        {
            await _window.Model.RefreshInfoAsync();
        }
        catch (Exception e)
        {
            if (!_window.Model.Connected) return;
            StatusError.Message = e.Message;
            StatusError.IsOpen = true;
        }
        finally { if (_window.Model.Connected) RefreshButton.IsEnabled = true; }
    }

    private void ShowStatus(VaultInfo info)
    {
        VaultState.Text = $"{info.Name} · {(info.Created ? "本次启动新建" : "已打开已有资料库")}";
        Version.Text = $"本地嵌入 · v{info.Version}";
        Custody.Text = info.Custody == "embedded" ? "内嵌密钥" : info.Custody;
        RootHash.Text = info.Root.Length == 0 ? "暂无提交" : info.Root;
        Issues.Text = info.Issues.ToString();
        PluginSummary.Text = $"已安装 {info.Plugins.Length} 个插件，可导入、更新或导出源码";
        Catalog.Text = $"{info.Plugins.Length} 个插件 · {info.Schemas.Length} 个数据类型 · {info.Views.Length} 个声明式视图";
        Plugins.ItemsSource = info.Plugins;
        Schemas.ItemsSource = info.Schemas;
    }

    private void OnThemeChange(object sender, SelectionChangedEventArgs args)
    {
        if (Mode.SelectedIndex >= 0 && _window.ThemeIndex != Mode.SelectedIndex)
            _window.SetTheme(Mode.SelectedIndex);
    }

    private void OnShowFolder(object sender, RoutedEventArgs args)
        => Process.Start(new ProcessStartInfo(_window.Model.Path) { UseShellExecute = true });
}
