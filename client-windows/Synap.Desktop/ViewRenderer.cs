using System.Globalization;
using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Synap.Client;

namespace Synap.Desktop;

// Both the live list and the guide consume Rust's validated data tree.
// Only workspace rows have a window capable of dispatching actions.
internal sealed partial class ViewRenderer(string density, JsonElement row, string? entityId,
    Func<bool, Task>? changeDone, string toggleName,
    Func<JsonElement, Func<string, object?>, FrameworkElement>? reference = null,
    MainWindow? window = null, JsonElement entityTraits = default)
{
    private readonly Dictionary<string, object?> _scope = [];
    private int _budget = 160;

    public static FrameworkElement? ForRow(Entry entry, RowView? view, MainWindow window)
    {
        if (view == null) return null;
        try
        {
            var renderer = new ViewRenderer("row", view.Row, entry.Id, null,
                entry.Heading, window: window, entityTraits: view.Traits);
            var element = renderer.Build(view.Render);
            if (element != null) AutomationProperties.SetAutomationId(element, "PluginRow");
            return element;
        }
        catch (Exception ex)
        {
            System.Diagnostics.Trace.WriteLine($"Using default row: {ex.Message}");
            return null;
        }
    }

    private static string? Field(JsonElement obj, string key) =>
        obj.TryGetProperty(key, out var value) ? value.GetString() : null;

    private static object? Scalar(JsonElement value) => value.ValueKind switch
    {
        JsonValueKind.True => true, JsonValueKind.False => false,
        JsonValueKind.String => value.GetString(), JsonValueKind.Number => value.GetDouble(),
        JsonValueKind.Object or JsonValueKind.Array => value, _ => null
    };

    private object? Read(string path)
    {
        if (path == "id") return entityId == null ? null :
            JsonSerializer.SerializeToElement(new Dictionary<string, string> { ["$ref"] = entityId });
        var keys = path.Split('.');
        object? value;
        if (keys[0] == "row") value = row;
        else if (!_scope.TryGetValue(keys[0], out value))
        {
            var traits = entityTraits;
            if (traits.ValueKind == JsonValueKind.Object || row.TryGetProperty("traits", out traits) && traits.ValueKind == JsonValueKind.Object)
                foreach (var trait in traits.EnumerateObject())
                    if (trait.Name.Split('/').Last().Split('@')[0] == keys[0]) value = trait.Value;
            if (value == null && keys[0] is "Titled" or "Checkable") value = row;
        }
        foreach (var key in keys.Skip(1))
        {
            if (value is not JsonElement { ValueKind: JsonValueKind.Object } obj || !obj.TryGetProperty(key, out var item))
                return null;
            value = Scalar(item);
        }
        return value;
    }

    private static bool Truth(object? value) => value is not (null or false or "" or 0d);
    private static double Number(object? value) => Convert.ToDouble(value, CultureInfo.InvariantCulture);
    private object? Evaluate(JsonElement expr)
    {
        if (expr.ValueKind != JsonValueKind.Object) return Scalar(expr);
        object? Get(string name) => Evaluate(expr.GetProperty(name));
        IEnumerable<object?> Values() => expr.GetProperty("items").EnumerateArray().Select(Evaluate);
        return Field(expr, "$node") switch
        {
            "get" => Read(Field(expr, "path")!),
            "arg" when Field(expr, "name") == "value" => _argument,
            "density" => density,
            "param" => null,
            "eq" => Equals(Get("left"), Get("right")),
            "ne" => !Equals(Get("left"), Get("right")),
            "gt" => Number(Get("left")) > Number(Get("right")),
            "gte" => Number(Get("left")) >= Number(Get("right")),
            "lt" => Number(Get("left")) < Number(Get("right")),
            "lte" => Number(Get("left")) <= Number(Get("right")),
            "and" => Values().All(Truth),
            "or" => Values().Any(Truth),
            "not" => !Truth(Get("expr")),
            "coalesce" => Values().FirstOrDefault(v => v != null),
            "fmt" => Format(Field(expr, "tpl")!, expr.GetProperty("args")),
            _ => throw new NotSupportedException("不支持该表达式。")
        };
    }

    private string Format(string template, JsonElement args)
    {
        var values = args.EnumerateArray().Select(Evaluate).ToArray();
        return System.Text.RegularExpressions.Regex.Replace(template, @"\{(\d+)\}", m =>
            int.TryParse(m.Groups[1].Value, out var i) && i < values.Length ? values[i]?.ToString() ?? "" : m.Value);
    }

    private static TextBlock Text(string? text, string? role = null, int lines = 0)
    {
        var style = role switch
        {
            "title" => "TitleTextBlockStyle", "subtitle" => "SubtitleTextBlockStyle",
            "caption" => "CaptionTextBlockStyle", _ => "BodyTextBlockStyle"
        };
        var block = new TextBlock
        {
            Text = text ?? "", MaxLines = lines, TextTrimming = TextTrimming.CharacterEllipsis,
            TextWrapping = TextWrapping.Wrap, VerticalAlignment = VerticalAlignment.Center,
            Style = (Style)Application.Current.Resources[style]
        };
        if (role == "code") block.FontFamily = new FontFamily("Consolas");
        return block;
    }

    internal FrameworkElement? Build(JsonElement node)
    {
        if (--_budget < 0) throw new NotSupportedException("视图超过节点预算。");
        var kind = Field(node, "$node");
        object? Value(string key) => Evaluate(node.GetProperty(key));
        switch (kind)
        {
            case "col":
            case "row":
                var panel = new StackPanel
                {
                    Orientation = kind == "row" ? Orientation.Horizontal : Orientation.Vertical,
                    Spacing = Field(node, "gap") switch { "xs" => 4, "md" => 12, "lg" => 16, _ => 8 }
                };
                foreach (var child in node.GetProperty("children").EnumerateArray())
                {
                    if (Build(child) is not { } element) continue;
                    if (kind == "col" && element is not StackPanel && Field(node, "align") != null) element.HorizontalAlignment = Field(node, "align") switch
                    {
                        "center" => HorizontalAlignment.Center, "end" => HorizontalAlignment.Right,
                        "stretch" => HorizontalAlignment.Stretch, _ => HorizontalAlignment.Left
                    };
                    panel.Children.Add(element);
                }
                if (kind == "row" && node.TryGetProperty("wrap", out var wrap) && wrap.GetBoolean())
                    panel.SizeChanged += (_, args) =>
                        panel.Orientation = args.NewSize.Width < 260 ? Orientation.Vertical : Orientation.Horizontal;
                return panel.Children.Count > 0 ? panel : null;
            case "section":
                var title = Field(node, "title");
                var body = Build(node.GetProperty("child"));
                if (body == null) return null;
                if (node.GetProperty("collapsible").GetBoolean())
                    return new Expander { Header = title, Content = body, HorizontalAlignment = HorizontalAlignment.Stretch };
                return new StackPanel { Spacing = 6, Children = { Text(title, "subtitle"), body } };
            case "when":
                var branch = Truth(Value("cond")) ? "then" : "else";
                return node.TryGetProperty(branch, out var childNode) ? Build(childNode) : null;
            case "switch":
                var key = Value("expr")?.ToString() ?? "";
                if (node.GetProperty("cases").TryGetProperty(key, out var target)) return Build(target);
                return node.TryGetProperty("default", out var fallback) ? Build(fallback) : null;
            case "each":
                if (Value("list") is not JsonElement { ValueKind: JsonValueKind.Array } list) return null;
                var column = new StackPanel { Spacing = 4 };
                var variable = Field(node, "var")!;
                var saved = _scope.TryGetValue(variable, out var previous);
                foreach (var item in list.EnumerateArray())
                {
                    _scope[variable] = Scalar(item);
                    if (Build(node.GetProperty("item")) is { } element) column.Children.Add(element);
                }
                if (saved) _scope[variable] = previous;
                else _scope.Remove(variable);
                return column.Children.Count > 0 ? column : null;
            case "text":
            case "markdown":
                var text = Value("value")?.ToString();
                return string.IsNullOrEmpty(text) ? null :
                    Text(text, Field(node, "role"), node.TryGetProperty("max_lines", out var lines) ? lines.GetInt32() : 0);
            case "tag_list":
                if (Value("value") is not JsonElement { ValueKind: JsonValueKind.Array } tags) return null;
                return Text(string.Join("  ·  ", tags.EnumerateArray().Select(t => t.ToString())), "caption");
            case "bar_chart":
                return Bars(Value("items"), Field(node, "label")!, Field(node, "value")!);
            case "sparkline":
                return Trend(Value("points"));
            case "media":
                return Media(Value("blob"));
            case "metric":
                return Text($"{Field(node, "label")}  {Value("value")} {Field(node, "unit")}");
            case "progress":
                var max = Number(Value("max"));
                return new ProgressBar { Value = max > 0 ? Math.Clamp(Number(Value("value")) / max, 0, 1) * 100 : 0 };
            case "badge":
                return new InfoBar
                {
                    IsOpen = true, IsClosable = false,
                    Severity = Field(node, "tone") switch
                    {
                        "ok" => InfoBarSeverity.Success, "warn" => InfoBarSeverity.Warning,
                        "danger" => InfoBarSeverity.Error, _ => InfoBarSeverity.Informational
                    },
                    Message = Value("value")?.ToString()
                };
            case "embed" or "container" when window != null:
                return Nested(node, Value);
            case "button" or "stars" or "select" or "toggle" when window != null:
                return Interactive(node, Value);
            case "toggle":
                if (changeDone == null || Value("value") is not bool initial) throw new NotSupportedException();
                var action = node.GetProperty("on_change");
                var arg = action.GetProperty("args").GetProperty("done");
                if (Field(action, "$node") != "call" || Field(action, "trait") != "std/Checkable@1" ||
                    Field(action, "method") != "set_done" || Field(arg, "$node") != "arg" || Field(arg, "name") != "value")
                    throw new NotSupportedException("仅支持 set_done。");
                var toggle = new ToggleSwitch
                {
                    IsOn = initial, OnContent = Field(node, "label"), OffContent = Field(node, "label")
                };
                AutomationProperties.SetName(toggle, toggleName);
                toggle.Toggled += async (_, _) =>
                {
                    if (!toggle.IsEnabled) return;
                    toggle.IsEnabled = false;
                    try { await changeDone(toggle.IsOn); }
                    catch (Exception e)
                    {
                        toggle.IsOn = !toggle.IsOn;
                        ToolTipService.SetToolTip(toggle, e.Message);
                    }
                    finally { toggle.IsEnabled = true; }
                };
                return toggle;
            default:
                if (reference != null) return reference(node, Value);
                throw new NotSupportedException($"暂不支持 {kind}。");
        }
    }
}
