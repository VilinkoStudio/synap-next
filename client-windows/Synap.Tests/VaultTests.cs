using System.IO;
using Synap.Client;
using Xunit;

namespace Synap.Tests;

public class VaultTests
{
    [Fact]
    public async Task EditCompleteReopenAndDeletePersistAcrossSessions()
    {
        using var dir = new ScratchVault();
        var body = new string('笔', 700) + "\n末尾不能丢失";
        using (var vault = await Vault.OpenAsync(dir.Path))
        {
            var pages = await vault.PagesAsync();
            await vault.CreateAsync(body, false);
            var note = await vault.GetAsync(Assert.Single(await vault.ReadAsync(pages[0])).Id!);
            Assert.Equal(body, note.Text);
            await vault.UpdateAsync(note, "Windows " + note.Text);
            await vault.CreateAsync("旧标题", true);
            var todo = await vault.GetAsync(Assert.Single(await vault.ReadAsync(pages[2])).Id!);
            Assert.False(todo.Done);
            await vault.UpdateAsync(todo, "新标题");
            await vault.SetDoneAsync(todo.Id!, true);
            Assert.Empty(await vault.ReadAsync(pages[2]));
            Assert.True((await vault.GetAsync(todo.Id!)).Done);
        }
        using (var vault = await Vault.OpenAsync(dir.Path))
        {
            var pages = await vault.PagesAsync();
            var rows = await vault.ReadAsync(pages[0]);
            var todo = await vault.GetAsync(Assert.Single(rows, r => r.Done == true).Id!);
            var note = await vault.GetAsync(Assert.Single(rows, r => r.Done == null).Id!);
            Assert.Equal("Windows " + body, note.Text);
            Assert.Equal("新标题", todo.Title);
            await vault.SetDoneAsync(todo.Id!, false);
            Assert.Equal(todo.Id, Assert.Single(await vault.ReadAsync(pages[2])).Id);
            await vault.DeleteAsync(todo);
            await vault.DeleteAsync(note);
            await Assert.ThrowsAsync<VaultException>(() => vault.GetAsync(note.Id!));
            Assert.Empty(await vault.SearchAsync("Windows"));
        }
        using var reopened = await Vault.OpenAsync(dir.Path);
        foreach (var page in await reopened.PagesAsync()) Assert.Empty(await reopened.ReadAsync(page));
    }

    [Fact]
    public async Task SubscriptionEndsOnCancellationOrSessionClose()
    {
        using var dir = new ScratchVault();
        using var vault = await Vault.OpenAsync(dir.Path);
        using var stop = new CancellationTokenSource();
        await using var updates = vault.WatchAsync(stop.Token).GetAsyncEnumerator();
        var changed = updates.MoveNextAsync().AsTask();
        await vault.CreateAsync("触发订阅", false);
        Assert.True(await changed.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.Equal((await vault.StatusAsync()).Root, updates.Current);
        var cancelled = updates.MoveNextAsync().AsTask();
        stop.Cancel();
        Assert.False(await cancelled.WaitAsync(TimeSpan.FromSeconds(5)));
        await using var other = vault.WatchAsync().GetAsyncEnumerator();
        var closed = other.MoveNextAsync().AsTask();
        vault.Dispose();
        Assert.False(await closed.WaitAsync(TimeSpan.FromSeconds(5)));
    }

    [Fact]
    public async Task RealEngineLoadsWorkspaceAndPersistsChineseTextAfterClose()
    {
        using var dir = new ScratchVault();
        var text = "测试笔记 📝 · 第一行\n第二行";
        var version = Vault.EngineVersion;
        Assert.NotEmpty(version);
        VaultInfo written;
        using (var vault = await Vault.OpenAsync(dir.Path))
        {
            var status = await vault.StatusAsync();
            Assert.True(status.Created);
            Assert.Equal(version, status.Version);
            Assert.NotEmpty(status.Name);
            Assert.NotEmpty(status.Root);
            Assert.Equal("embedded", status.Custody);
            Assert.Equal(0, status.Issues);
            Assert.Contains(status.Plugins, p => p.Id == "std" && p.Version.Length > 0);
            Assert.Contains(status.Schemas, s => s.Id == "std/record@1" && s.Plugin == "std" && s.Entities == 0);
            var pages = await vault.PagesAsync();
            Assert.Equal(["最近", "今日", "待办"], pages.Select(p => p.Title));
            Assert.Empty(await vault.ReadAsync(pages[2]));
            await vault.CreateAsync(text, false);
            await vault.CreateAsync("检查资料库", true);
            written = await vault.StatusAsync();
            Assert.NotEqual(status.Root, written.Root);
            Assert.Contains(written.Schemas, s => s.Id == "std/record@1" && s.Entities == 1);
        }
        using var reopened = await Vault.OpenAsync(dir.Path);
        var restored = await reopened.StatusAsync();
        Assert.False(restored.Created);
        Assert.Equal(written.Root, restored.Root);
        Assert.Equal(written.Plugins, restored.Plugins);
        Assert.Equal(written.Schemas, restored.Schemas);
        var nav = await reopened.PagesAsync();
        Assert.Contains(await reopened.ReadAsync(nav[0]), r => r.Text == text);
        Assert.Contains(await reopened.ReadAsync(nav[1]), r => r.Text == text);
        Assert.Contains(await reopened.ReadAsync(nav[2]), r => r.Title == "检查资料库");
    }

    [Fact]
    public async Task ClosedSessionRejectsRequestsAndReleasesVault()
    {
        using var dir = new ScratchVault();
        using var vault = await Vault.OpenAsync(dir.Path);
        vault.Dispose();
        await Assert.ThrowsAsync<ObjectDisposedException>(() => vault.StatusAsync());
        using var next = await Vault.OpenAsync(dir.Path);
        Assert.False((await next.StatusAsync()).Created);
    }

    [Fact]
    public async Task InvalidPathReportsFailureWithoutOpeningADifferentVault()
    {
        using var dir = new ScratchVault();
        var file = System.IO.Path.Combine(dir.Path, "file");
        File.WriteAllText(file, "unchanged");
        await Assert.ThrowsAsync<VaultException>(() => Vault.OpenAsync(file));
        Assert.Equal("unchanged", File.ReadAllText(file));
    }
}

internal sealed class ScratchVault : IDisposable
{
    private readonly DirectoryInfo _directory = Directory.CreateTempSubdirectory("Synap测试-");
    public string Path => _directory.FullName;
    public void Dispose() => _directory.Delete(true);
}
