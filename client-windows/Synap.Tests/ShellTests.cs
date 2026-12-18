using Synap.Client;
using Xunit;

namespace Synap.Tests;

public class ShellTests
{
    [Fact]
    public async Task ChangesRefreshActiveSearchAndTodoWithoutManualReload()
    {
        using var dir = new ScratchVault();
        using var model = new WorkspaceModel(dir.Path);
        var pages = await model.OpenAsync();
        using var stop = new CancellationTokenSource(TimeSpan.FromSeconds(12));
        var observer = model.ObserveAsync(stop.Token);
        await model.DisplayAsync(pages[0], "Synap");
        await model.SaveAsync("Synap 搜索", false);
        while (model.Entries.Length != 1) await Task.Delay(20, stop.Token);
        var entry = await model.GetAsync(model.Entries.Single().Id!);
        await model.UpdateAsync(entry, "重命名");
        while (!model.ShowEmpty) await Task.Delay(20, stop.Token);
        Assert.Equal("搜索结果", model.Heading);
        await model.DisplayAsync(pages[2], "");
        await model.SaveAsync("实时待办", true);
        while (model.Entries.Length != 1) await Task.Delay(20, stop.Token);
        await model.SetDoneAsync(model.Entries.Single().Id!, true);
        while (!model.ShowEmpty) await Task.Delay(20, stop.Token);
        stop.Cancel();
        await observer.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.Null(model.Error);
    }

    [Fact]
    public async Task WorkspaceSavesSearchesAndReturnsToSelectedPage()
    {
        using var dir = new ScratchVault();
        using var model = new WorkspaceModel(dir.Path);
        var pages = await model.OpenAsync();
        Assert.True(model.Connected);
        await model.DisplayAsync(pages[0], "");
        Assert.True(model.ShowEmpty);
        await model.SaveAsync("Synap 笔记", false);
        await model.DisplayAsync(pages[0], "");
        Assert.Equal("Synap 笔记", (await model.GetAsync(Assert.Single(model.Entries).Id!)).Text);
        var todo = Assert.Single(pages, p => p.IsTodo);
        await model.DisplayAsync(todo, "");
        Assert.Equal("新建待办", model.ActionTitle);
        Assert.True(model.ShowEmpty);
        await model.DisplayAsync(todo, "Synap");
        Assert.Equal("搜索结果", model.Heading);
        Assert.Single(model.Entries);
        await model.DisplayAsync(todo, "");
        Assert.Same(todo, model.Current);
        Assert.Equal("待办", model.Heading);
        Assert.True(model.ShowEmpty);
        Assert.Null(model.Error);
    }
}
