using Avalonia.Controls;
using Avalonia.Controls.Templates;
using Avalonia.Layout;

namespace WindowDock;

internal sealed class ProjectsWindow : EditorWindow
{
    public List<ProjectProfile> Result { get; }
    public ProjectsWindow(MainWindow host) : base(L10n.Get("MainWindowCommands.Projects"), 760, 680)
    {
        Result = GroupPersistence.Clone(host.Session.Config.Projects);
        Note(L10n.Get("ProjectDialogs.SavedCommandsRunOnlyWhenYouChoose"));
        var list = new ListBox { Height = 270, ItemTemplate = Rows.Template<ProjectProfile>(profile => Rows.Line(profile.Name, L10n.Format("ProjectDialogs.Commands", profile.Commands.Count) + host.Session.Config.Workspaces.FirstOrDefault(w => w.Id == profile.WorkspaceId)?.Name)) };
        void Update() { list.ItemsSource = Result.ToArray(); list.SelectedItem = Result.FirstOrDefault(); }
        async Task Edit(bool create)
        {
            var existing = create ? null : list.SelectedItem as ProjectProfile; if (!create && existing is null) return;
            var working = existing is null ? ProjectProfile.Create(host.Session.Current.Id) : GroupPersistence.Clone(existing);
            var editor = new ProjectEditor(host, working);
            if (!await host.ShowEditorAsync(editor, this)) return;
            if (existing is null) Result.Add(working); else Result[Result.IndexOf(existing)] = working; Update(); list.SelectedItem = working;
        }
        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        actions.Children.Add(DockControls.Button(L10n.Get("BasicDialogs.Add"), "add", () => _ = host.UserActionAsync(() => Edit(true))));
        actions.Children.Add(DockControls.Button(L10n.Get("ProjectDialogs.Edit"), "settings", () => _ = host.UserActionAsync(() => Edit(false))));
        actions.Children.Add(DockControls.Button(L10n.Get("ProjectDialogs.Remove"), "close", () => { if (list.SelectedItem is ProjectProfile profile) { Result.Remove(profile); Update(); } }));
        Body.Children.Add(actions); Body.Children.Add(list); Update(); list.DoubleTapped += (_, _) => _ = host.UserActionAsync(() => Edit(false));
        Commit = () => { foreach (var profile in Result) profile.Validate(); };
    }
}

internal sealed class ProjectEditor : EditorWindow
{
    public ProjectEditor(MainWindow host, ProjectProfile profile) : base(L10n.Get("ProjectDialogs.EditProject"), 760, 580)
    {
        var name = Input(profile.Name);
        var restore = Check(L10n.Get("Recovery.ProjectAtStartup"), profile.RestoreOnStartup);
        var workspace = Choices(host.Session.Config.Workspaces.Select(w => new Choice<WorkspaceConfig>(w, w.Name)), w => w.Id == profile.WorkspaceId); workspace.SelectedItem ??= workspace.Items.Cast<object>().FirstOrDefault();
        Field(L10n.Get("EditorWindow.Name"), name); Field(L10n.Get("ProjectDialogs.InitialTab"), workspace);
        Body.Children.Add(restore);
        var list = new ListBox { Height = 245, ItemTemplate = Rows.Template<ProjectCommand>(command => Rows.Line(command.Name, command.Executable + " " + command.Arguments)) };
        void Update() { list.ItemsSource = profile.Commands.ToArray(); list.SelectedItem = profile.Commands.FirstOrDefault(); }
        async Task Edit(bool create)
        {
            var existing = create ? null : list.SelectedItem as ProjectCommand; if (!create && existing is null) return;
            if (create && profile.Commands.Count >= 64) throw new InvalidOperationException(L10n.Get("ProjectDialogs.AProjectCanContainUpToCommands"));
            var working = existing is null ? ProjectCommand.Create() : GroupPersistence.Clone(existing);
            if (!await host.ShowEditorAsync(new CommandEditor(working, host.Session.ProjectSessions(profile, working), host), this)) return;
            if (existing is null) profile.Commands.Add(working); else profile.Commands[profile.Commands.IndexOf(existing)] = working; Update(); list.SelectedItem = working;
        }
        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        actions.Children.Add(DockControls.Button(L10n.Get("ProjectDialogs.AddCommand"), "add", () => _ = host.UserActionAsync(() => Edit(true))));
        actions.Children.Add(DockControls.Button(L10n.Get("ProjectDialogs.Edit"), "settings", () => _ = host.UserActionAsync(() => Edit(false))));
        actions.Children.Add(DockControls.Button(L10n.Get("ProjectDialogs.Remove"), "close", () => { if (list.SelectedItem is ProjectCommand command) { profile.Commands.Remove(command); Update(); } }));
        Body.Children.Add(actions); Body.Children.Add(list); Update();
        Commit = () =>
        {
            profile.Name = Required(name, L10n.Get("EditorWindow.Name"));
            profile.WorkspaceId = Value<WorkspaceConfig>(workspace).Id;
            profile.RestoreOnStartup = restore.IsChecked == true;
            profile.Validate();
        };
    }
}

internal sealed class CommandEditor : EditorWindow
{
    public CommandEditor(ProjectCommand command, IReadOnlyList<SavedAgentSession>? sessions = null, MainWindow? host = null)
        : base(L10n.Get("ProjectDialogs.ProjectCommand"), 760, 680)
    {
        var name = Input(command.Name); var executable = Input(command.Executable); var arguments = Input(command.Arguments); var directory = Input(command.Directory); var title = Input(command.TitlePattern);
        var reuseProcess = Input(command.ReuseProcess ?? "");
        var reuseTitle = Input(command.ReuseTitle ?? "");
        var resumeArguments = Input(command.ResumeArguments ?? "");
        var taskIssue = Input(command.TaskIssueUrl ?? "");
        var environment = Input(string.Join(Environment.NewLine, command.Environment.Select(e => e.Key + "=" + e.Value)), true);
        var integrations = new List<Choice<string>> { new("", L10n.Get("ProjectDialogs.DoNotConfigure")), new("auto", L10n.Get("ProjectDialogs.DetectAgentAutomatically")) };
        integrations.AddRange(HookProvider.All.Select(p => new Choice<string>(p.Id, p.Name)));
        var integration = Choices(integrations, id => id == command.IntegrationId); integration.SelectedItem ??= integrations[0];
        Field(L10n.Get("WorkspaceSession.PanelName"), name); Field(L10n.Get("ProjectDialogs.Program"), executable); Field(L10n.Get("ProjectDialogs.Arguments"), arguments); Field(L10n.Get("ProjectDialogs.WorkingFolder"), FolderInput(directory));
        if (host is not null)
        {
            var worktree = DockControls.Button(L10n.Get("Git.ChooseWorktree"), "folder", () => _ = host.UserActionAsync(async () =>
            {
                var picker = new WorktreePicker(host.Session.Git, directory.Text ?? "");
                if (await host.ShowEditorAsync(picker, this)) directory.Text = picker.Selected!.Path;
            }));
            worktree.Classes.Add("secondary");
            worktree.HorizontalAlignment = HorizontalAlignment.Right;
            Body.Children.Add(worktree);
        }
        Field(L10n.Get("ProjectDialogs.TitlePattern"), title); Field(L10n.Get("ProjectDialogs.AutomaticHookSetup"), integration); Field(L10n.Get("ProjectDialogs.Environment"), environment);
        Field(L10n.Get("Workflow.ReuseProcess"), reuseProcess);
        Field(L10n.Get("Workflow.ReuseTitle"), reuseTitle);
        Field(L10n.Get("Workflow.ResumeArguments"), resumeArguments);
        Field(L10n.Get("TaskFlow.IssueOptional"), taskIssue);
        ComboBox? resumeSession = null;
        if (sessions is { Count: > 0 })
        {
            var saved = new[] { new Choice<string>("", L10n.Get("MainWindowCommands.Automatic")) }
                .Concat(sessions.Select(item => new Choice<string>(item.Key,
                    (HookProvider.Find(item.Provider)?.Name ?? item.Provider) + " · " + item.Id))).ToArray();
            resumeSession = Choices(saved, key => key == command.ResumeSessionKey);
            resumeSession.SelectedItem ??= saved[0];
            Field(L10n.Get("SessionDialogs.AgentSessions"), resumeSession);
        }
        Note(L10n.Get("Workflow.ReuseHelp"));
        Note(L10n.Get("ProjectDialogs.OneKEYValueVariablePerLineAgentId"));
        Note(L10n.Get("ProjectDialogs.HooksAreConfiguredBeforeLaunchExistingHooks"));
        Commit = () =>
        {
            command.Name = Required(name, L10n.Get("WorkspaceSession.PanelName")); command.Executable = Required(executable, L10n.Get("ProjectDialogs.Program")); command.Arguments = arguments.Text ?? "";
            command.Directory = directory.Text?.Trim() ?? ""; command.TitlePattern = title.Text ?? ""; command.IntegrationId = Value<string>(integration);
            command.ReuseProcess = reuseProcess.Text?.Trim() ?? "";
            command.ReuseTitle = reuseTitle.Text?.Trim() ?? "";
            command.ResumeArguments = resumeArguments.Text ?? "";
            var link = taskIssue.Text?.Trim() ?? "";
            if (link.Length > 0 && TaskServices.ParseTaskLink(link) is null)
                throw new InvalidOperationException(L10n.Get("TaskFlow.InvalidIssue"));
            command.TaskIssueUrl = link.Length > 0 ? link : null;
            if (resumeSession is not null) command.ResumeSessionKey = Value<string>(resumeSession);
            List<EnvironmentEntry> parsed = []; HashSet<string> keys = new(OperatingSystem.IsWindows() ? StringComparer.OrdinalIgnoreCase : StringComparer.Ordinal);
            foreach (var line in (environment.Text ?? "").Split('\n').Select(s => s.TrimEnd('\r')).Where(s => !string.IsNullOrWhiteSpace(s)))
            {
                var split = line.IndexOf('='); if (split < 1) throw new InvalidOperationException(L10n.Get("ProjectDialogs.VariablesMustUseTheKEYValueFormat"));
                var key = line[..split].Trim(); if (key.Length == 0 || !keys.Add(key) || key.Contains('\0') || line.Contains('\0')) throw new InvalidOperationException(L10n.Format("ProjectDialogs.InvalidOrDuplicateVariableName", key));
                parsed.Add(new() { Key = key, Value = line[(split + 1)..] });
            }
            command.Environment = parsed;
            command.Validate();
            command.ValidateShortcutSettings(Environment.ExpandEnvironmentVariables(command.Executable));
        };
    }
}

internal sealed class WorktreePicker : EditorWindow
{
    internal GitWorktree? Selected { get; private set; }

    internal WorktreePicker(GitWorktrees git, string folder) : base(L10n.Get("Git.ChooseWorktree"), 620, 430, L10n.Get("BasicDialogs.GoTo"))
    {
        var root = Input(folder);
        var folderInput = FolderInput(root);
        Field(L10n.Get("ProjectDialogs.WorkingFolder"), folderInput);
        var hint = DockControls.Note("");
        var list = new ListBox { Height = 162, ItemTemplate = Rows.Template<GitWorktree>(item => Rows.Line(item.Label, item.Path)) };
        Button? refresh = null;
        async Task Load()
        {
            refresh!.IsEnabled = folderInput.IsEnabled = false;
            list.ItemsSource = null;
            hint.Text = L10n.Get("Git.Loading");
            var checkout = await git.FindAsync(root.Text, refresh: true);
            hint.Text = checkout?.Repository ?? L10n.Get("Git.NoWorktrees");
            list.ItemsSource = checkout?.Worktrees;
            list.SelectedItem = checkout?.Current;
            refresh.IsEnabled = folderInput.IsEnabled = true;
        }
        refresh = DockControls.Button(L10n.Get("Git.ListWorktrees"), "search", () => _ = Load());
        refresh.HorizontalAlignment = HorizontalAlignment.Right;
        Body.Children.Add(refresh);
        Body.Children.Add(hint);
        Body.Children.Add(list);
        Avalonia.Threading.Dispatcher.UIThread.Post(() => _ = Load(), Avalonia.Threading.DispatcherPriority.Loaded);
        Commit = () => Selected = list.SelectedItem as GitWorktree ?? throw new InvalidOperationException(L10n.Get("Git.SelectWorktree"));
    }
}
