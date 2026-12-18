using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Synap.Client;

namespace Synap.Desktop;

public sealed partial class MainWindow
{
    internal async Task ManagePluginPagesAsync(PluginsView page)
    {
        if (_closed || _dialogOpen) return;
        _dialogOpen = true;
        _searchDelay.Stop();
        try
        {
            var projections = Model.Info!.PluginProjections;
            if (projections.Length == 0)
            {
                page.Notify("当前没有可添加的插件投影。请先安装公开投影的数据插件。纯 UI 插件会在匹配的已有页面上显示。", InfoBarSeverity.Informational);
                return;
            }
            var pages = await Model.PagesAsync(includeHidden: true);
            if (_closed) return;
            var picker = new ComboBox
            {
                Header = "页面投影", ItemsSource = projections.Select(p => p.Name).ToArray(),
                HorizontalAlignment = HorizontalAlignment.Stretch
            };
            AutomationProperties.SetName(picker, "页面投影");
            var title = new TextBox { Header = "页面名称", PlaceholderText = "输入导航栏显示的名称" };
            AutomationProperties.SetName(title, "页面名称");
            var hint = PluginText("");
            var panel = new StackPanel { Spacing = 12, Children = { picker, title, hint } };
            var dialog = Dialog("导航页面", panel);
            dialog.CloseButtonText = "取消";
            WorkspacePage? existing = null;

            void Validate()
            {
                var duplicate = existing == null && pages.Any(p =>
                    p.Title.Equals(title.Text.Trim(), StringComparison.OrdinalIgnoreCase));
                dialog.IsPrimaryButtonEnabled = !duplicate && !string.IsNullOrWhiteSpace(title.Text);
                hint.Text = duplicate ? "该名称已被使用，请换一个名称。" : existing == null ?
                    "将此投影添加到当前资料库的导航栏。" : existing.Listed ?
                    "隐藏后仍保留页面和记录，随时可以恢复。" : "恢复后可从导航栏打开原来的页面。";
            }

            title.TextChanged += (_, _) => Validate();
            picker.SelectionChanged += (_, _) =>
            {
                if (picker.SelectedItem is not string name) return;
                existing = pages.FirstOrDefault(p => p.ShowsProjection(name));
                title.IsReadOnly = existing != null;
                title.Text = existing?.Title ?? name[(name.LastIndexOf('/') + 1)..];
                dialog.PrimaryButtonText = existing == null ? "添加到导航" : existing.Listed ? "从导航隐藏" : "恢复到导航";
                Validate();
            };
            picker.SelectedIndex = 0;
            if (await dialog.ShowAsync() != ContentDialogResult.Primary || _closed) return;
            var listed = existing?.Listed != true;
            await Model.SetPluginPageAsync((string)picker.SelectedItem, title.Text, listed);
            var visible = await Model.PagesAsync();
            if (_closed) return;
            PopulateNavigation(visible);
            Nav.SelectedItem = Nav.SettingsItem;
            for (var i = Pages.BackStack.Count - 1; i >= 0; i--)
            {
                if (Pages.BackStack[i].Parameter is Destination { Page: { } previous } &&
                    !visible.Any(p => p.Id == previous.Id))
                    Pages.BackStack.RemoveAt(i);
            }
            TitleBack.IsEnabled = Pages.CanGoBack;
            page.Notify(listed ? $"导航栏已显示「{title.Text.Trim()}」" : $"已隐藏「{title.Text}」，记录已保留。",
                InfoBarSeverity.Success);
        }
        catch (Exception e)
        {
            if (!_closed) page.Notify($"更新导航页面失败。{e.Message}", InfoBarSeverity.Error);
        }
        finally { _dialogOpen = false; }
    }
}
