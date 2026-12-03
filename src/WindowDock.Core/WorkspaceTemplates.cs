using System.Runtime.Serialization;
using System.Text.Json;

namespace WindowDock;

[DataContract]
internal sealed class WorkspaceTemplate
{
    [DataMember] public string Format { get; init; } = "WindowDock.WorkspaceTemplate";
    [DataMember] public int Version { get; init; } = 1;
    [DataMember] public List<WorkspaceConfig> Tabs { get; init; } = [];
    [DataMember] public List<WindowRule> Rules { get; init; } = [];
}

internal enum TemplateBindingKind { Directory, Executable, Image, Display }

internal sealed record TemplateBinding(TemplateBindingKind Kind, string Id, IReadOnlyList<string> UsedBy);

internal sealed record WorkspaceTemplateImport(IReadOnlyList<WorkspaceConfig> Tabs, IReadOnlyList<WindowRule> Rules, int SkippedRules);

internal static class WorkspaceTemplates
{
    internal static WorkspaceTemplate Create(AppConfig config)
    {
        var tabs = GroupPersistence.Clone(config.Workspaces);
        var rules = GroupPersistence.Clone(config.Rules).Where(rule => rule.Exclude || tabs.Any(tab => tab.Id == rule.WorkspaceId)).ToList();
        var ids = tabs.Select((tab, index) => (tab.Id, Key: $"tab-{index + 1}")).ToDictionary(tab => tab.Id, tab => tab.Key);
        var bindings = new Dictionary<(TemplateBindingKind Kind, string Value), string>();
        foreach (var tab in tabs)
        {
            tab.Id = ids[tab.Id];
            tab.OverflowFor = ids.GetValueOrDefault(tab.OverflowFor ?? "");
            tab.PresentationDisplay = Binding(TemplateBindingKind.Display, tab.PresentationDisplay);
            tab.BackgroundPath = tab.BackgroundMode == "image" ? Binding(TemplateBindingKind.Image, tab.BackgroundPath) : null;
            StripLocalIdentity(tab);
        }
        foreach (var (rule, index) in rules.Select((item, index) => (item, index)))
        {
            rule.Id = $"rule-{index + 1}";
            rule.WorkspaceId = ids.GetValueOrDefault(rule.WorkspaceId ?? "");
            rule.DirectoryPattern = Binding(TemplateBindingKind.Directory, rule.DirectoryPattern);
            rule.ExecutablePattern = Binding(TemplateBindingKind.Executable, rule.ExecutablePattern);
        }
        return new() { Tabs = tabs, Rules = rules };

        string? Binding(TemplateBindingKind kind, string? value)
        {
            if (string.IsNullOrWhiteSpace(value)) return null;
            // Share the relationship between placements/rules without leaking the source path or device name.
            var key = (kind, value);
            if (!bindings.TryGetValue(key, out var id)) bindings[key] = id = $"{kind}-{bindings.Count + 1}";
            return id;
        }
    }

    internal static WorkspaceTemplate Read(string path)
    {
        using var stream = File.OpenRead(path);
        try
        {
            if (stream.Length > 16 * 1024 * 1024) throw new InvalidDataException(L10n.Get("Snapshots.InvalidTemplate"));
            // Validate input depth before the contract serializer builds the split layout tree.
            using (JsonDocument.Parse(stream, new() { MaxDepth = 144 })) stream.Position = 0;
            if (ContractJson<WorkspaceTemplate>.Serializer.ReadObject(stream) is not WorkspaceTemplate template || !Valid(template))
                throw new InvalidDataException(L10n.Get("Snapshots.InvalidTemplate"));
            return template;
        }
        catch (Exception exception) when (exception is JsonException or SerializationException)
        {
            throw new InvalidDataException(L10n.Get("Snapshots.InvalidTemplate"), exception);
        }
    }

    internal static IReadOnlyList<TemplateBinding> Bindings(WorkspaceTemplate template)
    {
        var sources = template.Tabs.SelectMany(tab => new[]
            {
                (TemplateBindingKind.Display, tab.PresentationDisplay, tab.Name),
                (TemplateBindingKind.Image, tab.BackgroundPath, tab.Name)
            })
            .Concat(template.Rules.SelectMany(rule => new[]
            {
                (TemplateBindingKind.Directory, rule.DirectoryPattern, rule.Name),
                (TemplateBindingKind.Executable, rule.ExecutablePattern, rule.Name)
            }));
        return sources.Where(source => !string.IsNullOrEmpty(source.Item2)).GroupBy(source => (source.Item1, source.Item2))
            .Select(group => new TemplateBinding(group.Key.Item1, group.Key.Item2, group.Select(source => source.Item3).Distinct().ToArray()))
            .ToArray();
    }

    internal static WorkspaceTemplateImport Map(WorkspaceTemplate source, IReadOnlyDictionary<string, string> mappings,
        IReadOnlySet<string> displays, bool enableRules)
    {
        if (!Valid(source)) throw new InvalidDataException(L10n.Get("Snapshots.InvalidTemplate"));
        var template = GroupPersistence.Clone(source);
        var ids = template.Tabs.ToDictionary(tab => tab.Id, _ => Guid.NewGuid().ToString("N"));
        foreach (var tab in template.Tabs)
        {
            tab.Id = ids[tab.Id];
            tab.OverflowFor = ids.GetValueOrDefault(tab.OverflowFor ?? "");
            var display = Mapped(tab.PresentationDisplay);
            tab.PresentationDisplay = display is not null && displays.Contains(display) ? display : null;
            tab.BackgroundPath = Mapped(tab.BackgroundPath);
            if (tab.BackgroundMode == "image" && string.IsNullOrWhiteSpace(tab.BackgroundPath)) tab.BackgroundMode = "solid";
            StripLocalIdentity(tab);
        }
        var rules = new List<WindowRule>();
        foreach (var rule in template.Rules)
        {
            var directory = Mapped(rule.DirectoryPattern);
            var executable = Mapped(rule.ExecutablePattern);
            // Dropping one criterion would make an imported rule capture a wider range of windows.
            if (!string.IsNullOrEmpty(rule.DirectoryPattern) && directory is null ||
                !string.IsNullOrEmpty(rule.ExecutablePattern) && executable is null) continue;
            rule.Id = Guid.NewGuid().ToString("N");
            rule.WorkspaceId = ids.GetValueOrDefault(rule.WorkspaceId ?? "", template.Tabs[0].Id);
            rule.DirectoryPattern = directory;
            rule.ExecutablePattern = executable;
            rule.Enabled &= enableRules;
            rule.Validate();
            rules.Add(rule);
        }
        var config = AppConfig.Default();
        config.Workspaces = template.Tabs;
        config.Validate();
        return new(template.Tabs, rules, template.Rules.Count - rules.Count);

        string? Mapped(string? reference) => reference is not null && mappings.TryGetValue(reference, out var value) &&
            !string.IsNullOrWhiteSpace(value) ? value.Trim() : null;
    }

    private static void StripLocalIdentity(WorkspaceConfig tab)
    {
        tab.VirtualDesktop = tab.ActivePanelId = tab.PinnedPanelId = tab.StackPanelId = null;
        if (tab.CustomLayout?.Validate() == false) tab.CustomLayout = null;
        if (tab.CustomLayout is not null)
            foreach (var area in tab.CustomLayout.Leaves()) area.PanelId = null;
    }

    private static bool Valid(WorkspaceTemplate template)
    {
        if (template.Format != "WindowDock.WorkspaceTemplate" || template.Version != 1 ||
            template.Tabs is not { Count: > 0 } || template.Rules is null) return false;
        var ids = new HashSet<string>();
        return template.Tabs.All(tab => tab is not null && !string.IsNullOrWhiteSpace(tab.Id) && ids.Add(tab.Id) &&
                Reference(tab.PresentationDisplay, TemplateBindingKind.Display) && Reference(tab.BackgroundPath, TemplateBindingKind.Image) &&
                tab.CustomLayout?.Validate() != false) &&
            template.Rules.All(rule => rule is not null && (rule.Exclude || ids.Contains(rule.WorkspaceId)) &&
                Reference(rule.DirectoryPattern, TemplateBindingKind.Directory) && Reference(rule.ExecutablePattern, TemplateBindingKind.Executable));

        static bool Reference(string? value, TemplateBindingKind kind)
        {
            if (string.IsNullOrEmpty(value)) return true;
            var prefix = kind + "-";
            return value.StartsWith(prefix, StringComparison.Ordinal) && int.TryParse(value.AsSpan(prefix.Length), out var number) && number > 0;
        }
    }
}

internal sealed partial class WorkspaceSession
{
    internal void ImportWorkspaceTemplate(WorkspaceTemplateImport template)
    {
        using var update = BeginUpdate();
        Checkpoint(L10n.Get("Snapshots.ImportTemplate"), includeRules: true);
        Config.Workspaces.AddRange(template.Tabs);
        Config.Rules.AddRange(template.Rules);
        SelectedWorkspace = template.Tabs[0].Id;
        Status = L10n.Format("Snapshots.Imported", template.Tabs.Count, template.Rules.Count, template.SkippedRules);
        RaiseStructureChanged();
        RequestSave();
    }
}
