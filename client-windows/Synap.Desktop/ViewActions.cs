using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Synap.Desktop;

internal sealed partial class ViewRenderer
{
    private object? _argument;

    private static string? ReferenceId(object? value) =>
        value is JsonElement { ValueKind: JsonValueKind.Object } obj &&
        obj.TryGetProperty("$ref", out var id) ? id.GetString() : value as string;

    private FrameworkElement Interactive(JsonElement node, Func<string, object?> read)
    {
        var host = window!;
        var kind = Field(node, "$node");
        var action = node.GetProperty(kind == "button" ? "on_tap" : "on_change");
        // Freeze each() bindings before the loop advances or restores the outer scope.
        var context = new ViewRenderer(density, row, entityId, null, toggleName, entityTraits: entityTraits);
        foreach (var pair in _scope) context._scope.Add(pair.Key, pair.Value);
        async Task Dispatch(Control sender, object? value, Action? revert = null)
        {
            if (!sender.IsEnabled || !sender.IsLoaded) return;
            sender.IsEnabled = false;
            try
            {
                context._argument = value;
                host.Model.Error = null;
                var op = Field(action, "$node");
                if (op == "open")
                {
                    var id = ReferenceId(context.Evaluate(action.GetProperty("ref")));
                    if (id == null) throw new InvalidOperationException("没有可打开的记录。");
                    await host.ShowEntryAsync(new Synap.Client.Entry(id, "", ""));
                    return;
                }
                var args = action.GetProperty("args").EnumerateObject()
                    .ToDictionary(p => p.Name, p => context.Evaluate(p.Value));
                switch (op)
                {
                    case "call" when entityId != null:
                        await host.Model.CallAsync(entityId, Field(action, "trait")!, Field(action, "method")!, args);
                        break;
                    case "construct":
                        if (!await host.ConstructAsync(Field(action, "schema")!, args)) revert?.Invoke();
                        break;
                    default: throw new InvalidOperationException("该行没有可写入的实体。");
                }
            }
            catch (Exception e)
            {
                revert?.Invoke();
                host.Model.Error = $"插件操作失败。{e.Message}";
            }
            finally { sender.IsEnabled = true; }
        }

        Control control;
        switch (kind)
        {
            case "button":
                var content = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
                var glyph = Field(node, "icon") switch
                {
                    "add" or "plus" => "\uE710", "edit" => "\uE70F", "delete" => "\uE74D",
                    "refresh" => "\uE72C", "open" or "external" => "\uE8A7", "star" => "\uE734",
                    "check" => "\uE73E", "close" => "\uE711", _ => null
                };
                if (glyph != null) content.Children.Add(new FontIcon { Glyph = glyph, FontSize = 14 });
                content.Children.Add(Text(Field(node, "label")));
                var button = new Button { Content = content };
                switch (Field(node, "kind"))
                {
                    case "primary": button.Style = (Style)Application.Current.Resources["AccentButtonStyle"]; break;
                    case "ghost": button.Style = (Style)Application.Current.Resources["SubtleButtonStyle"]; break;
                    case "danger": button.Foreground = (Brush)Application.Current.Resources["SystemFillColorCriticalBrush"]; break;
                }
                AutomationProperties.SetName(button, Field(node, "label")!);
                button.Click += async (_, _) => await Dispatch(button, null);
                control = button;
                break;
            case "stars":
                var maximum = Math.Clamp(node.GetProperty("max").GetInt32(), 1, 10);
                var initial = Math.Clamp(Number(read("value")), 0, maximum);
                var rating = new RatingControl { MaxRating = maximum, Value = initial == 0 ? -1 : initial,
                    IsClearEnabled = false, HorizontalAlignment = HorizontalAlignment.Left };
                AutomationProperties.SetName(rating, $"评分 · {toggleName}");
                rating.RegisterPropertyChangedCallback(RatingControl.ValueProperty, async (_, _) =>
                {
                    if (rating.Value > 0)
                        await Dispatch(rating, (int)rating.Value, () => rating.Value = initial == 0 ? -1 : initial);
                });
                control = rating;
                break;
            case "select":
                var options = node.GetProperty("options").EnumerateArray().Select(Scalar).ToArray();
                var selected = Array.IndexOf(options, read("value"));
                var select = new ComboBox { ItemsSource = options.Select(v => v?.ToString()).ToArray(),
                    SelectedIndex = selected, PlaceholderText = "请选择", MinWidth = 110 };
                AutomationProperties.SetName(select, $"选择 · {toggleName}");
                select.SelectionChanged += async (_, _) =>
                {
                    if (select.SelectedIndex >= 0)
                        await Dispatch(select, options[select.SelectedIndex], () => select.SelectedIndex = selected);
                };
                control = select;
                break;
            default:
                var toggle = new ToggleSwitch { IsOn = read("value") is true,
                    OnContent = Field(node, "label"), OffContent = Field(node, "label") };
                AutomationProperties.SetName(toggle, toggleName);
                toggle.Toggled += async (_, _) => await Dispatch(toggle, toggle.IsOn, () => toggle.IsOn = !toggle.IsOn);
                control = toggle;
                break;
        }
        if (entityId == null && Field(action, "$node") == "call") control.IsEnabled = false;
        return control;
    }
}
