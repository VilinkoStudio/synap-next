using System.Text.Json;

namespace Synap.Client;

public sealed record RowView(string Slot, JsonElement Render, JsonElement Row, JsonElement Traits);

internal sealed class ViewCatalog
{
    private sealed record Candidate(string Id, string Revision, string Slot, string? Projection,
        string? Schema, string[] Traits, JsonElement Render);

    private readonly Candidate[] _views;
    private ViewCatalog(Candidate[] views) => _views = views;
    internal static ViewCatalog Empty { get; } = new([]);

    internal ViewCatalog Refresh(JsonElement catalog, Func<string, JsonElement> load)
    {
        var result = new List<Candidate>();
        foreach (var view in catalog.GetProperty("views").EnumerateArray())
        {
            if (view.Str("slot") is not ("root" or "title" or "trail") ||
                !view.GetProperty("density").EnumerateArray().Any(d => d.GetString() == "row")) continue;
            var id = view.GetProperty("id").GetString()!;
            var revision = view.GetProperty("revision").GetString()!;
            var cached = _views.FirstOrDefault(v => v.Id == id && v.Revision == revision);
            if (cached != null) { result.Add(cached); continue; }
            var match = view.GetProperty("match");
            try
            {
                var detail = load(id);
                if (detail.Str("revision") != revision) continue;
                result.Add(new(id, revision, view.Str("slot")!, match.Str("projection"), match.Str("schema"),
                    match.GetProperty("traits").EnumerateArray().Select(t => t.GetString()!).ToArray(),
                    detail.GetProperty("render")));
            }
            catch (VaultException) { /* Missing revisions fall back to the built-in row. */ }
        }
        return new ViewCatalog(result.OrderByDescending(v => v.Slot == "root")
            .ThenByDescending(v => v.Projection != null || v.Schema != null)
            .ThenByDescending(v => v.Traits.Length)
            .ThenByDescending(v => v.Schema != null).ThenByDescending(v => v.Projection != null)
            .ThenBy(v => v.Id, StringComparer.Ordinal).ToArray());
    }

    internal bool NeedsEntities(string projection) => _views.Any(v =>
        (v.Projection == null || v.Projection == projection) && (v.Schema != null || v.Traits.Length > 0));

    internal RowView? Match(string projection, JsonElement row, JsonElement entity, bool trail = false)
    {
        if (_views.Length == 0) return null;
        // Only known workspace projections expose the built-in checkable contract.
        var todo = projection == "synap.workspace/todos" ||
            (projection == "sys/timeline" && row.Str("schema") == "synap.workspace/todo");
        var canToggle = todo && row.Done().HasValue && row.Ref("id") != null;
        var traits = entity.Field("traits");
        if (traits.ValueKind != JsonValueKind.Object) traits = row.Field("traits");
        bool HasTrait(string id) => id switch
        {
            "std/Checkable@1" when canToggle => true,
            "std/Titled@1" when todo && !string.IsNullOrEmpty(row.Str("title")) => true,
            _ => traits.Field(id).ValueKind == JsonValueKind.Object
        };
        foreach (var candidate in _views)
        {
            if ((candidate.Slot == "trail") != trail) continue;
            if (candidate.Projection != null && candidate.Projection != projection) continue;
            if (candidate.Schema != null && candidate.Schema != (entity.Str("schema") ?? row.Str("schema"))) continue;
            if (!candidate.Traits.All(HasTrait)) continue;
            return new RowView(candidate.Slot, candidate.Render, row, traits);
        }
        return null;
    }
}
