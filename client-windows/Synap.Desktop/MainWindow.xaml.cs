using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media.Animation;
using Microsoft.UI.Xaml.Navigation;
using Synap.Client;
using Windows.System;

namespace Synap.Desktop;

public sealed partial class MainWindow : Window
{
    private static readonly string AppFolder = Environment.GetEnvironmentVariable("SYNAP_WINDOWS_PROFILE") ?? Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Synap", "Windows");
    private readonly string _preferences = Path.Combine(AppFolder, "window.json");
    private readonly DispatcherTimer _searchDelay = new() { Interval = TimeSpan.FromMilliseconds(250) };
    private readonly CancellationTokenSource _watchStop = new();
    private bool _dialogOpen;
    private bool _closed;
    internal WorkspaceModel Model { get; }
    internal int ThemeIndex => (int)Root.RequestedTheme;

    public MainWindow()
    {
        var path = Environment.GetEnvironmentVariable("SYNAP_WINDOWS_VAULT")
            ?? Path.Combine(AppFolder, "Vaults", "Default");
        Model = new WorkspaceModel(Path.GetFullPath(path));
        InitializeComponent();
        InitializeHeader();
        RestorePreferences();
        _searchDelay.Tick += async (_, _) => await SearchAsync();
        Closed += (_, _) =>
        {
            _closed = true;
            _searchDelay.Stop();
            _watchStop.Cancel();
            _watchStop.Dispose();
            Model.Dispose();
        };
    }

    private async void Ready(object sender, RoutedEventArgs args)
    {
        Root.Loaded -= Ready;
        ApplyCaptionTheme();
        LayoutHeader();
        Root.XamlRoot.Changed += (_, _) => LayoutHeader();
        await ConnectAsync();
    }

    internal void SetTheme(int index)
    {
        Root.RequestedTheme = (ElementTheme)index;
        ApplyCaptionTheme();
        SavePreferences();
    }

    private async Task ConnectAsync()
    {
        RetryButton.Visibility = Visibility.Collapsed;
        Spinner.IsActive = true;
        StartupLabel.Text = "正在打开本地资料库…";
        WorkspacePage[] pages;
        try { pages = await Model.OpenAsync(); }
        catch (Exception ex)
        {
            if (_closed) return;
            Spinner.IsActive = false;
            StartupLabel.Text = $"无法打开本地资料库\n{Model.Path}\n\n{ex.Message}";
            RetryButton.Visibility = Visibility.Visible;
            return;
        }
        if (_closed) return;
        PopulateNavigation(pages);
        Spinner.IsActive = false;
        StartupPanel.Visibility = Visibility.Collapsed;
        SearchBox.IsEnabled = pages.Length > 0;
        _ = Model.ObserveAsync(_watchStop.Token);
        Navigate(pages.Length > 0 ? typeof(WorkspaceView) : typeof(SettingsView), pages.FirstOrDefault(),
            new SuppressNavigationTransitionInfo());
    }

    private void PopulateNavigation(WorkspacePage[] pages)
    {
        Nav.MenuItems.Clear();
        foreach (var page in pages)
        {
            Nav.MenuItems.Add(new NavigationViewItem
            {
                Content = page.Title, Tag = page,
                Icon = new FontIcon
                {
                    Glyph = page.Icon switch
                    {
                        "recent" => "\uE81C",
                        "today" => "\uE787",
                        "todos" => "\uE73A",
                        "attention" => "\uEA8F",
                        "plugin" => "\uEA86",
                        _ => "\uE8A5"
                    }
                }
            });
        }
    }

    private async void Retry(object sender, RoutedEventArgs args) => await ConnectAsync();

    internal sealed record Destination(MainWindow Window, WorkspacePage? Page);
    private void Navigate(Type view, WorkspacePage? page, NavigationTransitionInfo transition)
    {
        Pages.Navigate(view, new Destination(this, page), transition);
        Pages.ForwardStack.Clear();
        if (Pages.BackStack.Count > 50) Pages.BackStack.RemoveAt(0);
    }

    internal void OpenPlugins()
    {
        _searchDelay.Stop();
        SearchBox.Text = "";
        Navigate(typeof(PluginsView), null, new DrillInNavigationTransitionInfo());
    }

    private async void NavInvoked(NavigationView sender, NavigationViewItemInvokedEventArgs args)
    {
        if (!Model.Connected || _dialogOpen) return;
        var page = args.InvokedItemContainer?.Tag as WorkspacePage;
        var docs = args.InvokedItemContainer == DocsMenu;
        if (!docs && !args.IsSettingsInvoked && page == null) return;
        if (docs && Pages.Content is DocumentationView) return;
        SearchBox.Text = "";
        _searchDelay.Stop();
        if (page != null && page == Model.Current && Pages.Content is WorkspaceView)
        {
            await Model.DisplayAsync(page, "");
            return;
        }
        if (args.IsSettingsInvoked && Pages.Content is SettingsView) return;
        Navigate(docs ? typeof(DocumentationView) : args.IsSettingsInvoked ? typeof(SettingsView) : typeof(WorkspaceView),
            page, args.RecommendedNavigationTransitionInfo);
    }

    private async void PageChanged(object sender, NavigationEventArgs args)
    {
        var page = ((Destination)args.Parameter).Page;
        TitleBack.IsEnabled = Pages.CanGoBack;
        var docs = args.Content is DocumentationView;
        SearchBox.PlaceholderText = docs ? "搜索文档" : args.Content is PluginsView ? "搜索插件" : "搜索笔记";
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(SearchBox, SearchBox.PlaceholderText);
        ToolTipService.SetToolTip(SearchBox, $"{SearchBox.PlaceholderText} (Ctrl+K)");
        SearchBox.IsEnabled = docs || args.Content is PluginsView || Nav.MenuItems.Count > 0;
        if (SearchBox.IsEnabled && FocusManager.FindFirstFocusableElement(SearchBox) is TextBox editor)
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(editor, SearchBox.PlaceholderText);
        Nav.SelectedItem = docs ? DocsMenu : page == null ? Nav.SettingsItem :
            Nav.MenuItems.OfType<NavigationViewItem>().FirstOrDefault(item => (item.Tag as WorkspacePage)?.Id == page.Id);
        if (page != null) await Model.DisplayAsync(page, SearchBox.Text.Trim());
    }

    private void GoBack(object sender, RoutedEventArgs args) => Back();

    private void Back()
    {
        if (_dialogOpen || !Pages.CanGoBack) return;
        SearchBox.Text = "";
        _searchDelay.Stop();
        Pages.GoBack();
    }

    private void NavigateBack(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        args.Handled = Pages.CanGoBack && !_dialogOpen;
        if (args.Handled) Back();
    }

    private void SearchChanged(AutoSuggestBox sender, AutoSuggestBoxTextChangedEventArgs args)
    {
        if (args.Reason != AutoSuggestionBoxTextChangeReason.UserInput) return;
        _searchDelay.Stop();
        _searchDelay.Start();
    }

    private async void SearchSubmitted(AutoSuggestBox sender, AutoSuggestBoxQuerySubmittedEventArgs args)
        => await SearchAsync();

    private async Task SearchAsync()
    {
        _searchDelay.Stop();
        if (_closed) return;
        var query = SearchBox.Text.Trim();
        if (Pages.Content is PluginsView plugins)
        {
            plugins.Filter(query);
            return;
        }
        if (Pages.Content is DocumentationView docs)
        {
            docs.Search(query);
            return;
        }
        var page = Model.Current;
        if (Pages.Content is SettingsView)
        {
            var visible = Nav.MenuItems.OfType<NavigationViewItem>().Select(item => item.Tag).OfType<WorkspacePage>();
            var target = visible.FirstOrDefault(p => p.Id == page?.Id) ?? visible.FirstOrDefault();
            if (query.Length > 0 && target != null) Navigate(typeof(WorkspaceView), target, new EntranceNavigationTransitionInfo());
            return;
        }
        if (page != null) await Model.DisplayAsync(page, query);
    }

    private async void SearchKeyDown(object sender, KeyRoutedEventArgs args)
    {
        if (args.Key != VirtualKey.Escape) return;
        args.Handled = true;
        SearchBox.Text = "";
        await SearchAsync();
    }

    private void FocusSearch(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        if (_dialogOpen || !SearchBox.IsEnabled) return;
        args.Handled = true;
        SearchBox.Focus(FocusState.Keyboard);
        if (FocusManager.FindFirstFocusableElement(SearchBox) is TextBox input)
            input.SelectAll();
    }

    private async void NewRecord(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        if (_dialogOpen || Pages.Content is not WorkspaceView) return;
        args.Handled = true;
        await CaptureAsync();
    }
}
