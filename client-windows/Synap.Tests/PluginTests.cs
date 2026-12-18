using Synap.Client;
using Xunit;

namespace Synap.Tests;

public class PluginTests
{
    private const string View = """
        plugin "demo.notes" { api = 1 }
        view "demo.notes/summary@1" {
          match = { projection = "sys/timeline" },
          slot = "title", density = { "row" },
          render = ui.text(ui.get("row.excerpt"), { role = "title" })
        }
        """;

    private const string Data = """
        plugin "demo.data" { api = 1 }
        schema "demo.data/note" {
          compose = { title = "std/Title@1" },
          args = { title = "text" },
          construct = function(a) return { title = a.title } end,
        }
        """;

    [Fact]
    public async Task ReviewCancelInstallAndExportAcrossReopen()
    {
        using var dir = new ScratchVault();
        using (var vault = await Vault.OpenAsync(dir.Path))
        {
            var before = await vault.StatusAsync();
            await Assert.ThrowsAsync<VaultException>(() => vault.StagePluginAsync("bad lua !"));
            await using (var preview = await vault.StagePluginAsync(View))
            {
                Assert.Null(preview.BlockReason);
                Assert.Equal("UI 插件", preview.Plugin.Kind);
                Assert.Contains("新增  view demo.notes/summary@1", preview.Changes);
                Assert.Equal(before.Root, (await vault.StatusAsync()).Root);
            }
            Assert.Equal(before.Root, (await vault.StatusAsync()).Root);
            await using var review = await vault.StagePluginAsync(View);
            await review.ApplyAsync();
            Assert.Contains("demo.notes/summary@1", (await vault.StatusAsync()).Views);
            await using var update = await vault.StagePluginAsync(View.Replace("role = \"title\"", "role = \"body\""));
            Assert.True(update.IsUpdate);
            await update.ApplyAsync();
        }
        using var reopened = await Vault.OpenAsync(dir.Path);
        var source = await reopened.PluginSourceAsync("demo.notes");
        Assert.Contains("demo.notes/summary@1", source);
        await using var duplicate = await reopened.StagePluginAsync(source);
        Assert.Empty(duplicate.Changes);
        Assert.NotNull(duplicate.BlockReason);
    }

    [Fact]
    public async Task RejectMovedMainAndInstallDataAfterReviewingAgain()
    {
        using var dir = new ScratchVault();
        using var vault = await Vault.OpenAsync(dir.Path);
        await using (var review = await vault.StagePluginAsync(Data))
        {
            Assert.Equal("数据插件", review.Plugin.Kind);
            await vault.CreateAsync("保留这条记录", false);
            await Assert.ThrowsAsync<VaultException>(() => review.ApplyAsync());
        }
        Assert.DoesNotContain((await vault.StatusAsync()).Plugins, p => p.Id == "demo.data");
        await using var retry = await vault.StagePluginAsync(Data);
        await retry.ApplyAsync();
        Assert.Contains((await vault.StatusAsync()).Schemas, s => s.Id == "demo.data/note@1");
    }
}
