using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Synap.Client;

namespace Synap.Desktop;

// Only embedded guide examples are compiled. Input and actions stay in this preview.
internal sealed class GuidePreview
{
    private readonly ContentControl _content = new() { HorizontalContentAlignment = HorizontalAlignment.Stretch };
    private readonly ComboBox _density = new() { MinWidth = 114 };
    private bool _done;
    private JsonElement _tree;

    internal FrameworkElement Create(string source)
    {
        var panel = new StackPanel { Spacing = 10, Padding = new Thickness(14) };
        var header = new Grid();
        header.Children.Add(new TextBlock
        {
            Text = "交互预览", VerticalAlignment = VerticalAlignment.Center,
            Style = (Style)Application.Current.Resources["BodyStrongTextBlockStyle"]
        });
        _density.HorizontalAlignment = HorizontalAlignment.Right;
        AutomationProperties.SetName(_density, "预览密度");
        header.Children.Add(_density);
        panel.Children.Add(header);
        panel.Children.Add(_content);
        _content.Content = new ProgressRing { IsActive = true, Height = 24, Width = 24 };
        _ = LoadAsync(source);
        return panel;
    }

    private async Task LoadAsync(string source)
    {
        try
        {
            var view = (await Vault.PreviewAsync(source))[0];
            _tree = view.GetProperty("render");
            var densities = view.GetProperty("density").EnumerateArray().Select(item => item.GetString()!).ToArray();
            _density.ItemsSource = densities;
            _density.SelectionChanged += (_, _) => Render();
            _density.SelectedItem = densities.Contains("card") ? "card" : densities.First();
        }
        catch (Exception ex) { ShowError(ex); }
    }

    private void ShowError(Exception ex) =>
        _content.Content = new TextBlock { Text = $"预览不可用。{ex.Message}", TextWrapping = TextWrapping.Wrap };

    private void Render()
    {
        try
        {
            var row = JsonSerializer.SerializeToElement(new { title = "买咖啡豆", done = _done });
            var renderer = new ViewRenderer((string)_density.SelectedItem, row, null, value =>
            {
                _done = value;
                _content.DispatcherQueue.TryEnqueue(Render);
                return Task.CompletedTask;
            }, "预览待办开关");
            _content.Content = renderer.Build(_tree);
        }
        catch (Exception ex) { ShowError(ex); }
    }

}
