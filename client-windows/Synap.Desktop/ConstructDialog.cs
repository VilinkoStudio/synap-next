using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Synap.Desktop;

public sealed partial class MainWindow
{
    internal async Task<bool> ConstructAsync(string schema, Dictionary<string, object?> prefill)
    {
        if (_dialogOpen || _closed) return false;
        _dialogOpen = true;
        try
        {
            var definition = await Model.SchemaAsync(schema);
            if (_closed) return false;
            var panel = new StackPanel { Spacing = 12 };
            panel.Children.Add(PluginText(schema, "BodyStrongTextBlockStyle"));
            var fields = new Dictionary<string, (string Type, TextBox Input)>();
            var construct = definition.GetProperty("construct");
            var types = construct.ValueKind == JsonValueKind.Object
                ? construct.GetProperty("args") : definition.GetProperty("fields");
            foreach (var prop in types.EnumerateObject())
            {
                var type = prop.Value.GetString()!;
                var value = prefill.GetValueOrDefault(prop.Name);
                var text = type.TrimEnd('?') == "text";
                var editor = new TextBox
                {
                    Header = $"{prop.Name}  ·  {type}", PlaceholderText = type.EndsWith('?') ? "可选" : "必填",
                    Text = value == null ? "" : text ? value.ToString()! : JsonSerializer.Serialize(value),
                    AcceptsReturn = text, TextWrapping = TextWrapping.Wrap, MaxHeight = 128
                };
                fields.Add(prop.Name, (type, editor));
                panel.Children.Add(editor);
            }
            var error = new InfoBar { Severity = InfoBarSeverity.Error, IsClosable = false };
            panel.Children.Add(error);
            var dialog = Dialog("新建记录", new ScrollViewer { Content = panel, MaxHeight = 390 });
            dialog.CloseButtonText = "取消";
            dialog.PrimaryButtonText = "创建";
            dialog.PrimaryButtonClick += async (_, e) =>
            {
                var deferral = e.GetDeferral();
                try
                {
                    var args = new Dictionary<string, object?>(prefill);
                    foreach (var (name, (type, input)) in fields)
                    {
                        var value = input.Text.ReplaceLineEndings("\n");
                        if (string.IsNullOrWhiteSpace(value))
                        {
                            if (!type.EndsWith('?')) throw new ArgumentException($"请填写 {name}。");
                            args.Remove(name);
                            continue;
                        }
                        args[name] = type.TrimEnd('?') switch
                        {
                            "text" => value,
                            "ref" when Guid.TryParse(value, out var id) =>
                                new Dictionary<string, string> { ["$ref"] = id.ToString() },
                            _ => JsonSerializer.Deserialize<JsonElement>(value)
                        };
                    }
                    await Model.ConstructAsync(schema, args);
                }
                catch (Exception ex)
                {
                    error.Message = ex.Message;
                    error.IsOpen = true;
                    e.Cancel = true;
                    error.StartBringIntoView();
                }
                finally { deferral.Complete(); }
            };
            return await dialog.ShowAsync() == ContentDialogResult.Primary;
        }
        finally { _dialogOpen = false; }
    }
}
