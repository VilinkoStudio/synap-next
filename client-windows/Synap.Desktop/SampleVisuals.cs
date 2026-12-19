using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Microsoft.UI.Xaml.Shapes;
using Windows.Foundation;

namespace Synap.Desktop;

// Reference-only visuals. This helper has no access to a workspace or navigation.
internal static class SampleVisuals
{
    private const string Title = "山间徒步手记";
    internal const string Body = "清晨沿着湖岸往北走，山谷里还有一层薄雾。\n穿过松林，沿着石阶就能到达观景台。\n回程在湖边休息，整理沿途拍下的照片。";

    internal static JsonElement Data(string status) => JsonSerializer.SerializeToElement(new
    {
        title = Title, excerpt = "从湖畔出发，穿过松林，一路走到山顶的观景台。", body = Body,
        tags = new[] { "旅行", "徒步", "摄影" }, author = "林夏 · 今天 08:30", status,
        minutes = 45, finished = 6, total = 8, done = false, subject = "sample",
        days = new[] { "一", "二", "三", "四", "五", "六", "日" }
            .Select((day, index) => new { day = "周" + day, count = Counts[index] }),
        trend = new[] { 2, 4, 3, 5, 8, 6, 7, 4, 5, 9, 8, 11 },
        cover = "ms-appx:///Assets/GuideLake.svg",
        chapters = new[] { new { name = "01　湖畔出发" }, new { name = "02　穿过松林" }, new { name = "03　山顶日落" } },
        traits = new Dictionary<string, object>
        {
            ["std/HasText@1"] = new { body = Body },
            ["std/Titled@1"] = new { title = "在读" },
            ["coffee/Brew@1"] = new { rating = 4 }
        }
    });

    private static readonly int[] Counts = [3, 5, 2, 7, 4, 8, 6];
    private static Brush Brush(string name) => (Brush)Application.Current.Resources[name];
    private static TextBlock Text(string text, string style = "BodyTextBlockStyle") => new()
    {
        Text = text, Style = (Style)Application.Current.Resources[style], TextWrapping = TextWrapping.Wrap,
        VerticalAlignment = VerticalAlignment.Center
    };

    internal static FrameworkElement Create(JsonElement node, Func<string, object?> read, TextBlock feedback)
    {
        string? Field(string name) => node.TryGetProperty(name, out var item) ? item.GetString() : null;
        void Explain(string text)
        {
            feedback.Text = text;
            feedback.Visibility = Visibility.Visible;
        }
        switch (Field("$node"))
        {
            case "stars":
                var rating = new RatingControl
                {
                    MaxRating = node.GetProperty("max").GetInt32(), Value = (double)read("value")!,
                    IsClearEnabled = false, HorizontalAlignment = HorizontalAlignment.Left
                };
                AutomationProperties.SetName(rating, "咖啡评分");
                rating.ValueChanged += (sender, _) => Explain($"示例评分为 {sender.Value} 星");
                return rating;
            case "select":
                var select = new ComboBox
                {
                    ItemsSource = node.GetProperty("options").EnumerateArray().Select(v => v.GetString()).ToArray(),
                    SelectedItem = read("value"), MinWidth = 132
                };
                AutomationProperties.SetName(select, "阅读状态");
                select.SelectionChanged += (_, _) => Explain($"示例状态已改为「{select.SelectedItem}」");
                return select;
            case "button":
                var content = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
                if (Field("icon") is { } icon)
                    content.Children.Add(new FontIcon { Glyph = icon switch { "check" => "\uE73E", "add" => "\uE710", _ => "\uE8A7" }, FontSize = 14 });
                content.Children.Add(Text(Field("label")!));
                var button = new Button { Content = content };
                AutomationProperties.SetName(button, Field("label")!);
                switch (Field("kind"))
                {
                    case "primary": button.Style = (Style)Application.Current.Resources["AccentButtonStyle"]; break;
                    case "ghost": button.Style = (Style)Application.Current.Resources["SubtleButtonStyle"]; break;
                    case "danger": button.Foreground = Brush("SystemFillColorCriticalBrush"); break;
                }
                button.Click += (_, _) =>
                {
                    var action = node.GetProperty("on_tap").GetProperty("$node").GetString();
                    if (action == "open") ShowNote(button);
                    else Explain(action == "call" ? "示例待办已标记完成" : "已模拟另存为笔记，未写入资料库");
                };
                return button;
            case "bar_chart":
                return Bars((JsonElement)read("items")!, Field("label")!, Field("value")!);
            case "sparkline":
                return Trend((JsonElement)read("points")!);
            case "media":
                var image = new Image { Source = new SvgImageSource(new Uri((string)read("blob")!)), Stretch = Stretch.Uniform };
                AutomationProperties.SetName(image, "湖畔日落插画");
                return image;
            case "container":
                return Collection(Field("lens")!, Field("projection") == "std/attachments");
            case "embed":
                return Note(Title, Body, Field("density")!);
            default: throw new NotSupportedException("该控件尚无样式参考。");
        }
    }

    private static void ShowNote(Button button)
    {
        var flyout = new Flyout { Content = Note(Title, Body, "page") };
        flyout.ShowAt(button);
    }

    private static Grid Columns(int count)
    {
        var grid = new Grid { ColumnSpacing = 8 };
        for (int i = 0; i < count; i++) grid.ColumnDefinitions.Add(new ColumnDefinition());
        return grid;
    }

    private static void Add(Grid grid, int index, FrameworkElement element)
    {
        Grid.SetColumn(element, index);
        grid.Children.Add(element);
    }

    private static Grid Bars(JsonElement data, string label, string value)
    {
        var grid = Columns(data.GetArrayLength());
        var max = data.EnumerateArray().Max(item => item.GetProperty(value).GetDouble());
        int index = 0;
        foreach (var item in data.EnumerateArray())
        {
            var count = item.GetProperty(value).GetDouble();
            var bar = new Border
            {
                Background = Brush("AccentFillColorDefaultBrush"), Height = 84 * count / max,
                MaxWidth = 42, CornerRadius = new CornerRadius(4, 4, 0, 0)
            };
            var amount = Text(count.ToString(), "CaptionTextBlockStyle");
            var day = Text(item.GetProperty(label).GetString()!, "CaptionTextBlockStyle");
            amount.HorizontalAlignment = day.HorizontalAlignment = HorizontalAlignment.Center;
            Add(grid, index++, new StackPanel { Spacing = 4, VerticalAlignment = VerticalAlignment.Bottom,
                Children = { amount, bar, day } });
        }
        return grid;
    }

    private static Grid Trend(JsonElement data)
    {
        var values = data.EnumerateArray().Select(item => item.GetDouble()).ToArray();
        var low = values.Min();
        var range = Math.Max(1, values.Max() - low);
        var line = new Polyline { Stroke = Brush("AccentFillColorDefaultBrush"), StrokeThickness = 2.5,
            StrokeLineJoin = PenLineJoin.Round, StrokeStartLineCap = PenLineCap.Round, StrokeEndLineCap = PenLineCap.Round };
        var chart = new Grid { Height = 78, Children = { line } };
        AutomationProperties.SetName(chart, "趋势线 " + string.Join("、", values));
        chart.SizeChanged += (_, args) =>
        {
            var points = new PointCollection();
            for (int i = 0; i < values.Length; i++)
                points.Add(new Point(3 + i * (args.NewSize.Width - 6) / (values.Length - 1),
                    72 - 66 * (values[i] - low) / range));
            line.Points = points;
        };
        return chart;
    }

    private static FrameworkElement Note(string title, string body, string density)
    {
        var stack = new StackPanel { Spacing = 5 };
        var heading = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        heading.Children.Add(new FontIcon { Glyph = "\uE8A5", FontSize = 14 });
        heading.Children.Add(Text(title, "BodyStrongTextBlockStyle"));
        stack.Children.Add(heading);
        if (density != "chip")
        {
            var summary = Text(body, density == "row" ? "CaptionTextBlockStyle" : "BodyTextBlockStyle");
            summary.MaxLines = density switch { "row" => 1, "card" => 3, _ => 0 };
            summary.TextTrimming = TextTrimming.CharacterEllipsis;
            stack.Children.Add(summary);
        }
        if (density == "page") stack.Children.Add(Text("旅行  ·  徒步  ·  摄影", "CaptionTextBlockStyle"));
        if (density == "row") return stack;
        return new Border
        {
            Padding = density == "chip" ? new Thickness(10, 6, 10, 6) : new Thickness(12),
            CornerRadius = new CornerRadius(density == "chip" ? 16 : 6), BorderThickness = new Thickness(1),
            HorizontalAlignment = density == "chip" ? HorizontalAlignment.Left : HorizontalAlignment.Stretch,
            Background = Brush("CardBackgroundFillColorDefaultBrush"), BorderBrush = Brush("CardStrokeColorDefaultBrush"),
            Child = stack
        };
    }

    private static FrameworkElement Collection(string lens, bool attached)
    {
        var notes = attached
            ? new[] { ("登山装备", "雨衣、相机和水壶"), ("路线备忘", "乘坐早班车到湖畔，沿北岸步道上山。") }
            : new[] { (Title, "湖畔出发，沿北岸步道上山。"), ("周末书单", "读完《山居笔记》，整理第二章的摘录。") };
        var grid = Columns(2);
        var stack = new StackPanel { Spacing = 14 };
        var multiple = lens is "card" or "kanban" or "waterfall";
        for (int i = 0; i < notes.Length; i++)
        {
            var (title, body) = notes[i];
            if (multiple)
            {
                var column = new StackPanel { Spacing = 6 };
                if (lens == "kanban") column.Children.Add(Text(i == 0 ? "进行中" : "已完成", "CaptionTextBlockStyle"));
                column.Children.Add(Note(title, body, "card"));
                Add(grid, i, column);
            }
            else
            {
                if (lens == "timeline") stack.Children.Add(Text(i == 0 ? "今天 08:30" : "昨天 17:20", "CaptionTextBlockStyle"));
                stack.Children.Add(Note(title, body, "row"));
            }
        }
        if (!multiple) return stack;
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        var second = (FrameworkElement)grid.Children[1];
        grid.SizeChanged += (_, args) =>
        {
            var narrow = args.NewSize.Width < 320;
            grid.RowSpacing = narrow ? 8 : 0;
            grid.ColumnSpacing = narrow ? 0 : 8;
            grid.ColumnDefinitions[1].Width = narrow ? new GridLength(0) : new GridLength(1, GridUnitType.Star);
            Grid.SetColumn(second, narrow ? 0 : 1);
            Grid.SetRow(second, narrow ? 1 : 0);
        };
        return grid;
    }
}
