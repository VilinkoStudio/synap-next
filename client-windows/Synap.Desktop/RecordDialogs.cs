using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Synap.Client;

namespace Synap.Desktop;

public sealed partial class MainWindow
{
    private ContentDialog Dialog(string title, UIElement content) => new()
    {
        XamlRoot = Root.XamlRoot, RequestedTheme = Root.RequestedTheme,
        Title = title, Content = content, CloseButtonText = "关闭"
    };

    internal async Task CaptureAsync()
    {
        if (_dialogOpen || !Model.CanCreate || Model.Current is not { } page) return;
        if (Model.IsPluginPage)
        {
            try
            {
                var schemas = Model.CreationSchemas;
                if (schemas.Length == 0) return;
                var id = schemas[0].Id;
                if (schemas.Length > 1)
                {
                    var picker = new ComboBox { ItemsSource = schemas.Select(s => s.Id).ToArray(), SelectedIndex = 0,
                        HorizontalAlignment = HorizontalAlignment.Stretch };
                    var dialog = Dialog("选择数据类型", picker);
                    dialog.PrimaryButtonText = "下一步";
                    _dialogOpen = true;
                    try { if (await dialog.ShowAsync() != ContentDialogResult.Primary) return; }
                    finally { _dialogOpen = false; }
                    id = (string)picker.SelectedItem;
                }
                await ConstructAsync(id, new());
            }
            catch (Exception e) { Model.Error = e.Message; }
            return;
        }
        _dialogOpen = true;
        try
        {
            if (await EditAsync(null, page.IsTodo) && !_closed && SearchBox.Text.Length > 0)
            {
                SearchBox.Text = "";
                _searchDelay.Stop();
                await Model.DisplayAsync(page, "");
            }
        }
        finally { _dialogOpen = false; }
    }

    internal async Task ShowEntryAsync(Entry item)
    {
        if (_dialogOpen) return;
        _dialogOpen = true;
        try
        {
            // Timeline and search results can contain only an excerpt.
            var full = item.Id == null ? item : await Model.GetAsync(item.Id);
            if (_closed) return;
            if (full.Editable)
            {
                await EditAsync(full, full.IsTodo);
                return;
            }
            var text = new TextBlock
            {
                IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap,
                Text = string.IsNullOrEmpty(full.Text) ? item.Text : full.Text
            };
            await Dialog(string.IsNullOrEmpty(full.Title) ? "记录详情" : full.Title,
                new ScrollViewer { MaxHeight = 330, Content = text }).ShowAsync();
        }
        catch (Exception e)
        {
            if (!_closed) Model.Error = $"无法打开记录。{e.Message}";
        }
        finally { _dialogOpen = false; }
    }

    private async Task<bool> EditAsync(Entry? entry, bool todo)
    {
        var original = entry == null ? "" : todo ? entry.Title : entry.Text;
        var input = new TextBox
        {
            PlaceholderText = todo ? "待办名称" : "写下你的想法…",
            MinHeight = todo ? 36 : 180, MaxHeight = 360,
            AcceptsReturn = !todo, TextWrapping = TextWrapping.Wrap,
            Text = original
        };
        if (entry != null) AutomationProperties.SetName(input, todo ? "待办名称" : "笔记正文");
        ScrollViewer.SetVerticalScrollBarVisibility(input, ScrollBarVisibility.Auto);
        var error = new InfoBar { Severity = InfoBarSeverity.Error, IsClosable = false };
        var content = new StackPanel { Spacing = 8 };
        if (!todo && !string.IsNullOrWhiteSpace(entry?.Title))
            content.Children.Add(new TextBlock { Text = entry.Title, TextWrapping = TextWrapping.Wrap });
        content.Children.Add(input);
        content.Children.Add(error);
        var dialog = Dialog(entry == null ? Model.ActionTitle : todo ? "编辑待办" : "编辑笔记", content);
        dialog.PrimaryButtonText = "保存";
        dialog.CloseButtonText = "取消";
        dialog.IsPrimaryButtonEnabled = false;
        string CurrentText() => input.Text.ReplaceLineEndings("\n");
        input.TextChanged += (_, _) =>
            dialog.IsPrimaryButtonEnabled = !string.IsNullOrWhiteSpace(input.Text) && CurrentText() != original.ReplaceLineEndings("\n");
        dialog.Opened += (_, _) => input.Focus(FocusState.Programmatic);
        dialog.PrimaryButtonClick += async (_, args) =>
        {
            var deferral = args.GetDeferral();
            try
            {
                if (entry == null) await Model.SaveAsync(CurrentText(), todo);
                else await Model.UpdateAsync(entry, CurrentText());
            }
            catch (Exception e)
            {
                error.Message = e.Message;
                error.IsOpen = true;
                args.Cancel = true;
            }
            finally { deferral.Complete(); }
        };
        if (entry != null) dialog.SecondaryButtonText = "删除";
        while (!_closed)
        {
            var result = await dialog.ShowAsync();
            if (_closed || result != ContentDialogResult.Secondary || entry == null)
                return result == ContentDialogResult.Primary;

            var confirmation = Dialog(todo ? "删除这条待办？" : "删除这条笔记？", new TextBlock
            {
                Text = entry.Heading, TextWrapping = TextWrapping.Wrap, MaxLines = 4,
                TextTrimming = TextTrimming.CharacterEllipsis
            });
            confirmation.PrimaryButtonText = "确认删除";
            confirmation.CloseButtonText = "取消";
            confirmation.DefaultButton = ContentDialogButton.Close;
            if (await confirmation.ShowAsync() != ContentDialogResult.Primary || _closed) continue;
            try
            {
                await Model.DeleteAsync(entry);
                return true;
            }
            catch (Exception e)
            {
                error.Message = e.Message;
                error.IsOpen = true;
            }
        }
        return false;
    }
}
