using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Synap.Client;

namespace Synap.Desktop;

public sealed partial class ControlSample : UserControl
{
    private sealed record Choice(string Key, string Initial, string[] Options);
    // Only the finite, embedded snippets and their predefined variants are compiled.
    private static readonly Dictionary<string, Task<JsonElement>> Trees = [];
    private int _generation;

    public ControlSample() => InitializeComponent();

    private static async Task<JsonElement> CompileAsync(string code)
    {
        // Minimal signature of the coffee fixture. There are no implementations or vault handles.
        var views = await Vault.PreviewAsync($$"""
            plugin "coffee" { api = 1 }
            trait "coffee/Brew@1" {
              read = { rating = "u8" },
              write = { set_rating = { args = { rating = "u8" } } }
            }
            view "coffee/example@1" {
              match = { projection = "sys/timeline",
                traits = { "std/Titled@1", "std/HasText@1", "std/Checkable@1", "coffee/Brew@1" } },
              slot = "root", density = { "page" },
              render = {{code}}
            }
            """);
        return views[0].GetProperty("render");
    }

    private static Task<JsonElement> TreeAsync(string code)
    {
        if (!Trees.TryGetValue(code, out var tree)) Trees[code] = tree = CompileAsync(code);
        return tree;
    }

    private static Choice? Choices(JsonElement node) => node.GetProperty("$node").GetString() switch
    {
        "row" or "col" => new("gap", node.GetProperty("gap").GetString()!, ["xs", "sm", "md", "lg"]),
        "text" when node.GetProperty("role").GetString() == "title" =>
            new("role", "title", ["title", "subtitle", "body", "caption", "code"]),
        "badge" => new("tone", "warn", ["neutral", "accent", "ok", "warn", "danger"]),
        "button" when node.TryGetProperty("kind", out var kind) && kind.GetString() == "ghost" =>
            new("kind", "ghost", ["primary", "secondary", "ghost", "danger"]),
        "container" => new("lens", node.GetProperty("lens").GetString()!, ["row", "timeline", "card", "kanban", "waterfall"]),
        "embed" => new("density", "chip", ["chip", "row", "card", "page"]),
        "when" when node.GetProperty("cond").GetProperty("$node").GetString() == "eq" =>
            new("ui.density()", "row", ["row", "page"]),
        "switch" => new("row.status", "open", ["open", "done", "other"]),
        _ => null
    };

    internal async Task ShowAsync(string code, bool expanded)
    {
        Source.Text = code;
        SetExpanded(expanded);
        try
        {
            var node = await TreeAsync(code);
            if (Choices(node) is { } choice)
            {
                Variant.ItemsSource = choice.Options;
                Variant.SelectedItem = choice.Initial;
                AutomationProperties.SetName(Variant, "预览 " + choice.Key);
                Variant.Visibility = Visibility.Visible;
                Variant.SelectionChanged += async (_, _) =>
                {
                    if (Variant.SelectedItem is not string value) return;
                    var source = code.Replace($"{choice.Key} = \"{choice.Initial}\"", $"{choice.Key} = \"{value}\"");
                    if (choice.Key == "lens")
                    {
                        var density = value is "row" or "timeline" ? "row" : "card";
                        source = source.Replace($"item_density = \"{choice.Initial}\"", $"item_density = \"{density}\"");
                    }
                    await RenderAsync(source, choice, value);
                };
                await RenderAsync(code, choice, choice.Initial);
            }
            else await RenderAsync(code, null, "");
        }
        catch (Exception error) { ShowError(error); }
    }

    private async Task RenderAsync(string source, Choice? choice, string value)
    {
        var generation = ++_generation;
        Source.Text = source;
        try
        {
            var node = await TreeAsync(source);
            if (_generation != generation) return;
            Feedback.Visibility = Visibility.Collapsed;
            var reference = false;
            FrameworkElement Reference(JsonElement control, Func<string, object?> read)
            {
                reference = true;
                return SampleVisuals.Create(control, read, Feedback);
            }
            var renderer = new ViewRenderer(choice?.Key == "ui.density()" ? value : "row",
                SampleVisuals.Data(choice?.Key == "row.status" ? value : "在读"), "sample",
                done =>
                {
                    Feedback.Text = done ? "已完成" : "待处理";
                    Feedback.Visibility = Visibility.Visible;
                    return Task.CompletedTask;
                }, "完成", Reference);
            Example.Content = renderer.Build(node) ?? throw new InvalidOperationException("缺少示例数据");
            var label = reference ? "交互示例 · 模拟数据" : "效果预览";
            Caption.Text = choice == null ? label : $"{label}  ·  {choice.Key}";
            AutomationProperties.SetAutomationId(Caption, "Sample." + node.GetProperty("$node").GetString());
        }
        catch (Exception error) { ShowError(error); }
    }

    private void ShowError(Exception error)
    {
        Example.Content = new TextBlock { Text = $"预览不可用。{error.Message}", TextWrapping = TextWrapping.Wrap };
        SetExpanded(true);
    }

    private void SetExpanded(bool show)
    {
        Source.Visibility = show ? Visibility.Visible : Visibility.Collapsed;
        Chevron.Glyph = show ? "\uE70E" : "\uE70D";
    }

    private void ToggleCode(object sender, RoutedEventArgs args) => SetExpanded(Source.Visibility != Visibility.Visible);
    private async void CopyCode(object sender, RoutedEventArgs args) => await DocumentationView.CopyAsync(Copy, Source.Text);
}
