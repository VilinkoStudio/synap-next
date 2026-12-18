using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Media;
using Windows.ApplicationModel.DataTransfer;

namespace Synap.Desktop;

public sealed partial class DocumentationView : Page
{
    private sealed record Chapter(string Category, string Title, string Body);
    private static readonly Chapter[] Guide = new[] { "Usage", "Plugins", "Controls" }
        .SelectMany(ReadChapters).ToArray();

    private Chapter[] _matches = [];
    private Chapter? _current;
    private bool _changing;
    private bool _compact;
    private string _query = "";

    public DocumentationView()
    {
        InitializeComponent();
        Sections.SelectedItem = Sections.Items[0];
        if (_current == null) Search("");
    }

    // Embedded Markdown uses H1 for a category, H2 for a chapter and H3 for a topic.
    private static IEnumerable<Chapter> ReadChapters(string file)
    {
        using var stream = typeof(DocumentationView).Assembly.GetManifestResourceStream($"Guide.{file}.md")!;
        using var reader = new StreamReader(stream);
        var sections = reader.ReadToEnd().ReplaceLineEndings("\n").Split("\n## ");
        foreach (var section in sections.Skip(1))
        {
            var split = section.IndexOf('\n');
            yield return new Chapter(sections[0].Trim('#', ' ', '\n'), section[..split].Trim(), section[(split + 1)..].Trim());
        }
    }

    private void SectionChanged(SelectorBar sender, SelectorBarSelectionChangedEventArgs args)
    {
        if (sender.SelectedItem != null && Chapters != null) Search("");
    }

    internal void Search(string query)
    {
        _query = query;
        var category = Sections.SelectedItem?.Text;
        bool searching = query.Length != 0;
        Sections.Visibility = searching ? Visibility.Collapsed : Visibility.Visible;
        Results.Visibility = searching ? Visibility.Visible : Visibility.Collapsed;
        _matches = !searching ? Guide.Where(c => c.Category == category).ToArray()
            : Guide.Where(c => $"{c.Category} {c.Title}\n{c.Body}".Contains(query, StringComparison.OrdinalIgnoreCase))
                .OrderByDescending(c => c.Title.Contains(query, StringComparison.OrdinalIgnoreCase))
                .ThenByDescending(c => c.Body.Contains("### " + query, StringComparison.OrdinalIgnoreCase)).ToArray();
        Results.Text = $"在全部文档中找到 {_matches.Length} 个相关章节 · 清空搜索框返回目录";
        _changing = true;
        Chapters.ItemsSource = Picker.ItemsSource = _matches.Select(c => c.Title).ToArray();
        _changing = false;
        ArrangeIndex();
        if (_matches.Length != 0) SelectChapter(0);
    }

    private void Resize(object sender, SizeChangedEventArgs args)
    {
        _compact = args.NewSize.Width < 690;
        ArrangeIndex();
    }

    private void ArrangeIndex()
    {
        var any = _matches.Length > 0;
        Chapters.Visibility = any && !_compact ? Visibility.Visible : Visibility.Collapsed;
        Picker.Visibility = any && _compact ? Visibility.Visible : Visibility.Collapsed;
        Empty.Visibility = any ? Visibility.Collapsed : Visibility.Visible;
        Reader.Visibility = any ? Visibility.Visible : Visibility.Collapsed;
        Article.Padding = _compact ? new Thickness(14) : new Thickness(24, 20, 24, 32);
    }

    private void ChapterChanged(object sender, SelectionChangedEventArgs args)
    {
        if (_changing) return;
        var index = ((Microsoft.UI.Xaml.Controls.Primitives.Selector)sender).SelectedIndex;
        if (index >= 0) SelectChapter(index);
    }

    private async void SelectChapter(int index)
    {
        _changing = true;
        Chapters.SelectedIndex = Picker.SelectedIndex = index;
        _changing = false;
        _current = _matches[index];
        Article.Children.Clear();
        if (_query.Length > 0) Article.Children.Add(Label(_current.Category, "CaptionTextBlockStyle"));
        Article.Children.Add(Label(_current.Title, "SubtitleTextBlockStyle"));
        var chapter = _current;
        var parts = chapter.Body.Split("```");
        var previews = new List<Task>();
        FrameworkElement? match = null;
        for (var i = 0; i < parts.Length; i++)
        {
            if (i % 2 == 1)
            {
                var firstLine = parts[i].IndexOf('\n');
                var code = parts[i][(firstLine + 1)..].TrimEnd();
                if (chapter.Category == "控件与布局" && parts[i][..firstLine] == "lua")
                {
                    var sample = new ControlSample();
                    Article.Children.Add(sample);
                    previews.Add(sample.ShowAsync(code, Matches(code) && match == null));
                    if (Matches(code)) match ??= sample;
                    continue;
                }
                if (code.StartsWith("plugin \"guide.tasks\"", StringComparison.Ordinal))
                    Article.Children.Add(new Border
                    {
                        Style = (Style)Resources["CodePanel"],
                        Child = new GuidePreview().Create(code)
                    });
                var block = Code(parts[i][..firstLine], code);
                Article.Children.Add(block);
                if (Matches(code)) match ??= block;
                continue;
            }
            foreach (var line in parts[i].Split('\n', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries))
            {
                var heading = line.StartsWith("### ");
                var text = heading ? line[4..] : line;
                if (heading && chapter.Category == "控件与布局" && text == "四档密度")
                    Article.Children.Add(new SlotPreview());
                var block = Label("", heading ? "BodyStrongTextBlockStyle" : "BodyTextBlockStyle");
                if (heading) block.Margin = new Thickness(0, 12, 0, 0);
                var runs = text.Split('`');
                for (var n = 0; n < runs.Length; n++)
                {
                    var run = new Run { Text = runs[n] };
                    if (n % 2 != 0)
                    {
                        run.FontFamily = new FontFamily("Consolas");
                        run.FontWeight = FontWeights.SemiBold;
                    }
                    block.Inlines.Add(run);
                }
                Article.Children.Add(block);
                if (Matches(text) && (match == null || heading && text.StartsWith(_query + " ·", StringComparison.OrdinalIgnoreCase)))
                    match = block;
            }
        }
        Article.UpdateLayout();
        Reader.ChangeView(null, 0, null, true);
        if (match != null && !Matches(chapter.Title))
        {
            await Task.WhenAll(previews);
            if (_current != chapter || match.Parent != Article) return;
            Article.UpdateLayout();
            match.StartBringIntoView(new BringIntoViewOptions { VerticalAlignmentRatio = 0.05, AnimationDesired = false });
        }
    }

    private bool Matches(string text) => _query.Length != 0 && text.Contains(_query, StringComparison.OrdinalIgnoreCase);

    private static TextBlock Label(string text, string style) => new()
    {
        Text = text, Style = (Style)Application.Current.Resources[style],
        TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true
    };

    internal static async Task CopyAsync(Button copy, string source)
    {
        try
        {
            var package = new DataPackage();
            package.SetText(source.ReplaceLineEndings());
            Clipboard.SetContent(package);
            copy.Content = "已复制";
        }
        catch (Exception) { copy.Content = "复制失败"; }
        await Task.Delay(1400);
        copy.Content = "复制";
    }

    private FrameworkElement Code(string language, string source)
    {
        var copy = new Button { Content = "复制", HorizontalAlignment = HorizontalAlignment.Right };
        AutomationProperties.SetName(copy, "复制代码");
        copy.Click += async (_, _) => await CopyAsync(copy, source);
        var title = Label(language, "CaptionTextBlockStyle");
        title.VerticalAlignment = VerticalAlignment.Center;
        var code = Label(source, "BodyTextBlockStyle");
        code.FontFamily = new FontFamily("Consolas");
        code.FontSize = 13;
        var panel = new StackPanel { Spacing = 8, Padding = new Thickness(14, 10, 14, 14) };
        panel.Children.Add(new Grid { Children = { title, copy } });
        panel.Children.Add(code);
        return new Border
        {
            Style = (Style)Resources["CodePanel"],
            Child = panel
        };
    }
}
