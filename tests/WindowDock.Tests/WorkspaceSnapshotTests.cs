using System.Text;
using WindowDock;

namespace WindowDock.Tests;

internal static partial class Program
{
    private static void WorkspaceSnapshotFeatures()
    {
        var backend = new FakeBackend();
        using var session = Session(backend);
        var first = session.Current;
        var second = session.NewWorkspace("Keep open");
        var window = Candidate(200);
        backend.Candidates.Add(window);
        var panel = session.Attach(window, first);
        panel.Alias = "Snapshot alias";
        panel.HookSessions.Add("codex:private-session");
        panel.ProjectId = "private-project";
        first.Layout = "custom";
        first.CustomLayout = SplitArea.Create([panel.Id]);
        first.PresentationDisplay = "private-display";
        first.BackgroundMode = "image";
        first.BackgroundPath = @"C:\private-background.png";
        first.VirtualDesktop = "351ad041-c146-4a2d-b0da-3faff68ccc6c";
        first.PinnedPanelId = panel.Id;
        var rule = WindowRule.Create(first.Id);
        rule.Name = "Agent capture";
        rule.ProcessPattern = "terminal";
        rule.DirectoryPattern = @"C:\private-project\*";
        rule.ExecutablePattern = @"C:\private-terminal.exe";
        session.Config.Rules.Add(rule);
        var otherRule = WindowRule.Create(second.Id);
        otherRule.ProcessPattern = "editor";
        session.Config.Rules.Add(otherRule);
        var extra = session.Attach(Candidate(201), second);
        var absent = new SavedPanel { Id = "absent", WorkspaceId = first.Id, Title = "Offline", ProcessName = "terminal", Order = 3 };
        session.Pending.Add(absent);

        var saved = session.CaptureWorkspaceSnapshot("Before work");
        WorkspaceSnapshots.Save(saved);
        File.WriteAllText(Path.Combine(Store.DirectoryPath, "workspace-snapshots", "invalid.json"), "not JSON");
        var reloaded = WorkspaceSnapshots.List().Single();
        Check(reloaded.Id == saved.Id && reloaded.Name == "Before work" && reloaded.Panels.Count == 3, "Named workspace snapshot did not survive file round trip.");
        Check(session.CompareWorkspaceSnapshot(reloaded).All(change => change.State == "Same"), "Unchanged snapshot was reported as changed.");
        session.ReleasePanels([panel]);
        var rebound = session.Attach(window, second);
        rebound.HookSessions.Add("codex:new-session");
        var overwritten = session.Attach(Candidate(202), first);
        first.Name = "Replacement";
        rule.ProcessPattern = "changed";
        Check(session.CompareWorkspaceSnapshot(reloaded).Single(change => change.After?.Id == first.Id).State == "Modified", "Preview did not find layout and rule changes.");

        session.RestoreWorkspaceSnapshot(reloaded, first.Id, new HashSet<string>());
        Check(session.Current.Name == reloaded.Tabs[0].Name && session.Current.PresentationDisplay is null &&
            session.Current.CustomLayout!.PanelId == rebound.Id && session.Current.PinnedPanelId == rebound.Id,
            "Restoring one tab did not restore its shape, remap a live panel ID or handle a missing display.");
        Check(session.Panels.Contains(rebound) && rebound.WorkspaceId == first.Id && rebound.LayoutSlot == 0 &&
            rebound.Alias == "Snapshot alias" && rebound.HookSessions.SequenceEqual(["codex:new-session"]),
            "Snapshot replaced an active terminal's identity or current hook binding.");
        Check(session.Panels.Contains(extra) && extra.WorkspaceId == second.Id && !session.Panels.Contains(overwritten) &&
            session.Pending.Count(item => item.Id == absent.Id) == 1, "Scoped snapshot restore released the wrong window or lost a pending role.");
        Check(session.Config.Rules.Select(item => item.ProcessPattern).SequenceEqual(["terminal", "editor"]),
            "Partial snapshot restore changed another tab's rules or their order of precedence.");
        session.Undo();
        Check(session.Panels.Any(current => current.Id == overwritten.Id) && rebound.WorkspaceId == second.Id && session.Current.Name == "Replacement" &&
            session.Config.Rules.Any(item => item.Id == rule.Id && item.ProcessPattern == "changed"), "Undo did not reverse the snapshot restore and its rule changes.");

        session.ReleasePanels([rebound]);
        var third = session.NewWorkspace("Created after snapshot");
        session.RestoreWorkspaceSnapshot(reloaded, null, new HashSet<string> { "private-display" });
        Check(session.Config.Workspaces.Count == 2 && session.Config.Workspaces.All(tab => tab.Id != third.Id) &&
            session.Current.PresentationDisplay == "private-display", "Full restore did not recover exact tabs and available display binding.");
        Check(session.CurrentPanels.Single().Id == panel.Id && session.Pending.Single().Id == absent.Id,
            "A running window was not reconnected or a missing window was not queued in full restore.");
        backend.RejectAttach = true;
        session.Undo();
        Check(session.Config.Workspaces.Any(tab => tab.Id == third.Id) && session.Pending.Any(item => item.Id == overwritten.Id) &&
            session.Panels.Contains(extra), "Undo abandoned other tabs or lost a window role when native attachment failed.");
        backend.RejectAttach = false;
        session.RestoreWorkspaceSnapshot(reloaded, null, new HashSet<string> { "private-display" });

        var template = WorkspaceTemplates.Create(session.Config);
        var json = Encoding.UTF8.GetString(Store.Serialize(template));
        Check(!json.Contains("private-", StringComparison.Ordinal) && !json.Contains(first.VirtualDesktop, StringComparison.Ordinal) &&
            !json.Contains(panel.Id, StringComparison.Ordinal) && !json.Contains(reloaded.Id, StringComparison.Ordinal),
            "Template export leaked a path, device name, pane identity, agent information or local snapshot ID.");
        var templatePath = Path.Combine(Store.DirectoryPath, "template.json");
        Store.Write(templatePath, template);
        template = WorkspaceTemplates.Read(templatePath);
        var mappedValues = WorkspaceTemplates.Bindings(template).ToDictionary(binding => binding.Id, binding => binding.Kind switch
        {
            TemplateBindingKind.Directory => @"D:\moved-project\*", TemplateBindingKind.Executable => @"D:\terminal.exe",
            TemplateBindingKind.Display => "display-B", _ => @"D:\background.png"
        });
        var unmapped = WorkspaceTemplates.Map(template, new Dictionary<string, string>(), new HashSet<string>(), enableRules: true);
        Check(unmapped.SkippedRules == 1 && unmapped.Rules.Count == 1 && unmapped.Tabs[0].BackgroundMode == "solid" &&
            unmapped.Tabs[0].PresentationDisplay is null, "Missing mappings broadened a capture rule or retained unavailable local data.");
        var plan = WorkspaceTemplates.Map(template, mappedValues, new HashSet<string> { "display-B" }, enableRules: false);
        Check(plan.SkippedRules == 0 && plan.Tabs[0].Id != first.Id && plan.Tabs[0].PresentationDisplay == "display-B" &&
            plan.Tabs[0].BackgroundPath == @"D:\background.png" && plan.Tabs[0].CustomLayout!.PanelId is null &&
            plan.Rules.All(item => !item.Enabled) && plan.Rules.Any(item => item.WorkspaceId == plan.Tabs[0].Id && item.DirectoryPattern == @"D:\moved-project\*"),
            "Template import did not safely map rules, displays, backgrounds and panel slots.");
        session.ImportWorkspaceTemplate(plan);
        Check(session.Config.Workspaces.Count == 4 && session.Config.Rules.Count == 4 && session.Current.Id == plan.Tabs[0].Id,
            "Import did not append the template as a separate set of tabs and rules.");
        session.Undo();
        Check(session.Config.Workspaces.Count == 2 && session.Config.Rules.Count == 2, "Undo template import left imported tabs or rules behind.");
        report.Add("PASS named workspace snapshots, partial/full restore, live identity rebinding, rollback, private data isolation and portable template mappings.");
    }
}
