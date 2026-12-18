using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Synap.Client;

namespace Synap.Desktop;

internal sealed partial class ViewRenderer
{
    private FrameworkElement Nested(JsonElement node, Func<string, object?> read)
    {
        var host = window!;
        var embed = Field(node, "$node") == "embed";
        var lens = Field(node, "lens") ?? "row";
        var cards = lens is "card" or "waterfall" or "kanban";
        var size = embed ? Field(node, "density") ?? "card"
            : Field(node, "item_density") ?? (cards ? "card" : "row");
        var id = embed ? ReferenceId(read("ref")) : null;
        var projection = Field(node, "projection");
        JsonElement? prefix = null;
        if (node.TryGetProperty("key_prefix", out _))
        {
            var key = read("key_prefix");
            if (key == null) return Text("缺少集合筛选条件", "caption");
            prefix = key is JsonElement { ValueKind: JsonValueKind.Array } parts
                ? parts : JsonSerializer.SerializeToElement(new[] { key });
        }
        if (embed && id == null) return Text("未关联记录", "caption");

        var holder = new ContentControl { HorizontalContentAlignment = HorizontalAlignment.Stretch };
        AutomationProperties.SetName(holder, embed ? "引用记录" : $"关联集合 · {projection}");
        var generation = 0;
        holder.Unloaded += (_, _) => generation++;
        holder.Loaded += async (_, _) =>
        {
            var request = ++generation;
            holder.Content = Text("正在读取…", "caption");
            try
            {
                var entries = embed ? new[] { await host.Model.GetAsync(id!) }
                    : await host.Model.ChildrenAsync(projection!, prefix);
                if (request != generation) return;
                if (entries.Length == 0) { holder.Content = Text("暂无关联记录", "caption"); return; }
                var list = new StackPanel { Spacing = 6 };
                var grid = new Grid { ColumnSpacing = 8, RowSpacing = 8 };
                var buttons = new List<Button>();
                foreach (var entry in entries)
                {
                    var content = new StackPanel { Spacing = 4 };
                    if (lens == "timeline" && entry.Time != null)
                        content.Children.Add(Text(WorkspaceView.Timestamp(entry.Time), "caption"));
                    var title = string.IsNullOrWhiteSpace(entry.Heading) ? entry.Schema ?? "未命名记录" : entry.Heading;
                    content.Children.Add(Text(title, size == "chip" ? "caption" : "body", 1));
                    if (size != "chip" && !string.IsNullOrWhiteSpace(entry.Summary))
                        content.Children.Add(Text(entry.Summary, "caption", size switch { "page" => 0, "card" => 3, _ => 1 }));
                    var button = new Button
                    {
                        Content = content, HorizontalContentAlignment = HorizontalAlignment.Stretch,
                        HorizontalAlignment = size == "chip" ? HorizontalAlignment.Left : HorizontalAlignment.Stretch,
                        IsEnabled = entry.Id != null, Padding = new Thickness(12, 8, 12, 8)
                    };
                    AutomationProperties.SetName(button, "打开 · " + title);
                    button.Click += async (_, _) => await host.ShowEntryAsync(entry);
                    if (cards)
                    {
                        buttons.Add(button);
                        grid.Children.Add(button);
                    }
                    else list.Children.Add(button);
                }
                if (cards)
                {
                    int last = 0;
                    void Layout(double width)
                    {
                        var columns = Math.Min(buttons.Count, Math.Clamp((int)(width / 220), 1, 3));
                        if (last == columns) return;
                        last = columns;
                        grid.ColumnDefinitions.Clear();
                        grid.RowDefinitions.Clear();
                        for (int i = 0; i < columns; i++) grid.ColumnDefinitions.Add(new ColumnDefinition());
                        for (int i = 0; i < buttons.Count; i++)
                        {
                            if (i % columns == 0) grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
                            Grid.SetColumn(buttons[i], i % columns);
                            Grid.SetRow(buttons[i], i / columns);
                        }
                    }
                    Layout(holder.ActualWidth);
                    grid.SizeChanged += (_, args) => Layout(args.NewSize.Width);
                    list.Children.Add(grid);
                }
                if (!embed && entries.Length == 12) list.Children.Add(Text("最多展示前 12 条", "caption"));
                holder.Content = list;
            }
            catch (Exception e)
            {
                if (request == generation) holder.Content = Text($"无法读取关联内容。{e.Message}", "caption");
            }
        };
        return holder;
    }
}
