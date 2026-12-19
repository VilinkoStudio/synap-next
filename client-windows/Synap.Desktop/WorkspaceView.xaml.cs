using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;
using Synap.Client;

namespace Synap.Desktop;

public sealed partial class WorkspaceView : Page
{
    private MainWindow _window = null!;
    public WorkspaceModel? Model { get; private set; }
    public WorkspaceView() => InitializeComponent();

    protected override void OnNavigatedTo(NavigationEventArgs args)
    {
        _window = ((MainWindow.Destination)args.Parameter).Window;
        Model = _window.Model;
        var info = Model.Info!;
        VaultSummary.Text = $"{info.Name} · 本地资料库 · Rust v{info.Version} · {info.Plugins.Length} 个插件 · {info.Schemas.Length} 个数据类型";
        Bindings.Update();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs args) => Bindings.StopTracking();

    public static string Timestamp(DateTime? time) => time?.ToString("MM/dd  HH:mm") ?? "";
    public static Visibility HasText(string text) =>
        string.IsNullOrWhiteSpace(text) ? Visibility.Collapsed : Visibility.Visible;

    private async void Create(object sender, RoutedEventArgs args) => await _window.CaptureAsync();

    private void RowLoaded(object sender, RoutedEventArgs args) => RenderRow((Grid)sender);

    private void RowChanged(FrameworkElement sender, DataContextChangedEventArgs args)
    {
        if (sender.IsLoaded) RenderRow((Grid)sender);
    }

    private void RenderRow(Grid row)
    {
        if (Model == null || row.DataContext is not Entry entry) return;
        var custom = ViewRenderer.ForRow(entry, entry.View, _window);
        var trail = (ContentPresenter)row.FindName("CustomTrail");
        trail.Content = ViewRenderer.ForRow(entry, entry.Trail, _window);
        trail.Visibility = trail.Content == null ? Visibility.Collapsed : Visibility.Visible;
        var root = (ContentPresenter)row.FindName("CustomRoot");
        var title = (ContentPresenter)row.FindName("CustomTitle");
        root.Content = entry.View?.Slot == "root" ? custom : null;
        title.Content = entry.View?.Slot == "title" ? custom : null;
        root.Visibility = root.Content == null ? Visibility.Collapsed : Visibility.Visible;
        title.Visibility = title.Content == null ? Visibility.Collapsed : Visibility.Visible;
        ((Grid)row.FindName("DefaultRow")).Visibility = root.Content == null ? Visibility.Visible : Visibility.Collapsed;
        ((TextBlock)row.FindName("DefaultTitle")).Visibility = title.Content == null ? Visibility.Visible : Visibility.Collapsed;
    }

    private async void ToggleDone(object sender, RoutedEventArgs args)
    {
        if (sender is not CheckBox { DataContext: Entry { Id: { } id } item } box) return;
        box.IsEnabled = false;
        try { await _window.Model.SetDoneAsync(id, box.IsChecked == true); }
        catch (Exception e)
        {
            if (ReferenceEquals(box.DataContext, item)) box.IsChecked = item.Done;
            _window.Model.Error = $"更新待办失败。{e.Message}";
        }
        finally { box.IsEnabled = true; }
    }

    private async void OpenEntry(object sender, ItemClickEventArgs args)
        => await _window.ShowEntryAsync((Entry)args.ClickedItem);
}
