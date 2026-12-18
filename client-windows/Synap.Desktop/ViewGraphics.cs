using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Microsoft.UI.Xaml.Shapes;
using Windows.Foundation;

namespace Synap.Desktop;

internal sealed partial class ViewRenderer
{
    private static Brush Accent => (Brush)Application.Current.Resources["AccentFillColorDefaultBrush"];

    private static FrameworkElement Bars(object? data, string label, string value)
    {
        if (data is not JsonElement { ValueKind: JsonValueKind.Array } list) return Text("暂无数据", "caption");
        var items = list.EnumerateArray().Where(item => item.ValueKind == JsonValueKind.Object &&
            item.TryGetProperty(value, out var v) && v.ValueKind == JsonValueKind.Number && double.IsFinite(v.GetDouble()) &&
            item.TryGetProperty(label, out _)).Take(32).ToArray();
        if (items.Length == 0) return Text("暂无数据", "caption");
        var grid = new Grid { ColumnSpacing = 8 };
        var max = items.Max(item => Math.Abs(item.GetProperty(value).GetDouble()));
        var signed = items.Any(item => item.GetProperty(value).GetDouble() < 0);
        foreach (var item in items)
        {
            var count = item.GetProperty(value).GetDouble();
            var bar = new Border
            {
                Background = Accent, Height = max == 0 ? 0 : Math.Abs(count) / max * 84,
                MaxWidth = 42, CornerRadius = new CornerRadius(3),
                VerticalAlignment = count < 0 ? VerticalAlignment.Top : VerticalAlignment.Bottom
            };
            var plot = new Grid { Height = signed ? 168 : 84 };
            if (signed)
            {
                plot.RowDefinitions.Add(new RowDefinition());
                plot.RowDefinitions.Add(new RowDefinition());
                if (count < 0) Grid.SetRow(bar, 1);
            }
            plot.Children.Add(bar);
            var amount = Text(count.ToString("G5"), "caption", 1);
            var day = Text(item.GetProperty(label).ToString(), "caption", 1);
            amount.HorizontalAlignment = day.HorizontalAlignment = HorizontalAlignment.Center;
            var column = new StackPanel { Spacing = 4, Children = { amount, plot, day } };
            Grid.SetColumn(column, grid.ColumnDefinitions.Count);
            grid.ColumnDefinitions.Add(new ColumnDefinition { MinWidth = 34 });
            grid.Children.Add(column);
        }
        AutomationProperties.SetName(grid, "柱状图");
        return new ScrollViewer { Content = grid, HorizontalScrollMode = ScrollMode.Enabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Auto, VerticalScrollMode = ScrollMode.Disabled,
            VerticalScrollBarVisibility = ScrollBarVisibility.Disabled, HorizontalContentAlignment = HorizontalAlignment.Stretch };
    }

    private static FrameworkElement Trend(object? data)
    {
        if (data is not JsonElement { ValueKind: JsonValueKind.Array } list) return Text("暂无趋势数据", "caption");
        var values = list.EnumerateArray().Where(v => v.ValueKind == JsonValueKind.Number)
            .Select(v => v.GetDouble()).Where(double.IsFinite).Take(2048).ToArray();
        if (values.Length < 2) return Text("暂无趋势数据", "caption");
        var low = values.Min();
        var range = values.Max() - low;
        var line = new Polyline { Stroke = Accent, StrokeThickness = 2.5,
            StrokeLineJoin = PenLineJoin.Round, StrokeStartLineCap = PenLineCap.Round, StrokeEndLineCap = PenLineCap.Round };
        var chart = new Grid { Height = 78, MinWidth = 64, Children = { line } };
        AutomationProperties.SetName(chart, $"趋势线 · {values.Length} 个点");
        chart.SizeChanged += (_, args) =>
        {
            var points = new PointCollection();
            for (int i = 0; i < values.Length; i++)
                points.Add(new Point(3 + i * (args.NewSize.Width - 6) / (values.Length - 1),
                    range <= 0 || !double.IsFinite(range) ? 39 : 72 - (values[i] - low) / range * 66));
            line.Points = points;
        };
        return chart;
    }

    private static FrameworkElement Media(object? blob)
    {
        if (blob is not string address || !Uri.TryCreate(address, UriKind.Absolute, out var uri))
            return Text("暂无可预览的图片", "caption");
        var image = new Image { Stretch = Stretch.Uniform, MaxHeight = 280 };
        if (address == "ms-appx:///Assets/GuideLake.svg")
        {
            image.Source = new SvgImageSource(uri);
            AutomationProperties.SetName(image, "湖畔日落插画");
            return image;
        }
        if (uri.Scheme != Uri.UriSchemeHttps || !string.IsNullOrEmpty(uri.UserInfo))
            return Text("仅支持 HTTPS 图片", "caption");
        // A projection must not issue network requests simply by being scrolled into view.
        var button = new Button { Content = $"加载图片 · {uri.IdnHost}" };
        var host = new ContentControl { Content = button, HorizontalContentAlignment = HorizontalAlignment.Stretch };
        image.ImageFailed += (_, _) => host.Content = Text("图片加载失败", "caption");
        button.Click += (_, _) =>
        {
            try
            {
                host.Content = image;
                image.Source = new BitmapImage { DecodePixelWidth = 1024, UriSource = uri };
            }
            catch (Exception) { host.Content = Text("无法打开图片", "caption"); }
        };
        return host;
    }
}
