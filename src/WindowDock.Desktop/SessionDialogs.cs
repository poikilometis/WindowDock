using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Controls.Templates;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Threading;

namespace WindowDock;

internal sealed class PanelPicker : EditorWindow
{
    public RuntimePanel? Selected { get; private set; }
    public PanelPicker(WorkspaceSession session) : base(L10n.Get("SessionDialogs.SelectAPanel"), 640, 430, L10n.Get("SessionDialogs.Link"))
    {
        var list = new ListBox { ItemsSource = session.Panels, Height = 260, ItemTemplate = Rows.Template<RuntimePanel>(panel => Rows.Line(panel.Caption, session.Config.Workspaces.First(w => w.Id == panel.WorkspaceId).Name)) };
        Body.Children.Add(list); Note(L10n.Get("SessionDialogs.AmbiguousSessionsAreNotLinkedAutomatically"));
        Commit = () => Selected = list.SelectedItem as RuntimePanel ?? throw new InvalidOperationException(L10n.Get("SessionDialogs.SelectADockedPanel"));
    }
}

internal sealed class PendingGroupsWindow : EditorWindow
{
    public PendingGroupsWindow(MainWindow host, string? selectedId = null)
        : base(L10n.Get("RecoveryReport.Title"), 790, 560, L10n.Get("BasicDialogs.Close"))
    {
        var session = host.Session;
        Note(L10n.Get("SessionDialogs.GroupsAreRetainedForUpToDays"));
        var feedback = DockControls.Note("");
        feedback.IsVisible = false;
        AutomationProperties.SetLiveSetting(feedback, AutomationLiveSetting.Polite);
        void Report(string message) { feedback.Text = message; feedback.IsVisible = message.Length > 0; }
        var list = new ListBox
        {
            Height = 230,
            ItemTemplate = Rows.Template<RecoveryReport>(row =>
            {
                var saved = row.Saved;
                var name = string.IsNullOrWhiteSpace(saved.Alias) ? saved.Title : saved.Alias;
                var tab = session.Config.Workspaces.FirstOrDefault(workspace => workspace.Id == saved.WorkspaceId)?.Name;
                return Rows.Line(name, string.Join(" · ", new[] { row.Status, tab, saved.ProcessName }
                    .Where(value => !string.IsNullOrWhiteSpace(value))));
            })
        };
        var empty = DockControls.Note(L10n.Get("RecoveryReport.Empty"));
        var details = DockControls.Note("");
        var pendingActions = new WrapPanel { ItemSpacing = 8, LineSpacing = 6 };
        var restoring = false;
        var restore = DockControls.Button(L10n.Get("RecoveryReport.RestoreAll"), "collect", primary: true);
        var retry = DockControls.Button(L10n.Get("RecoveryReport.Retry"), "collect");
        var bind = DockControls.Button(L10n.Get("Recovery.ChooseOpenWindow"), "focus");
        var shortcut = DockControls.Button(L10n.Get("RecoveryReport.EditShortcut"), "settings");
        var forget = DockControls.Button(L10n.Get("SessionDialogs.Forget"), "close");
        var chooseConversation = DockControls.Button(L10n.Get("RecoveryReport.ChooseConversation"), "search");
        var freshConversation = DockControls.Button(L10n.Get("RecoveryReport.StartNewConversation"), "add");
        var history = DockControls.Button(L10n.Get("Recovery.TerminalHistory"), "search", () => _ = host.UserActionAsync(async () =>
        {
            if (list.SelectedItem is RecoveryReport { Saved: var saved }) await host.ViewTerminalHistoryAsync(saved.Id, saved.Title, this);
        }));
        SavedPanel? SelectedPending() => list.SelectedItem is RecoveryReport { Restored: false, Saved: var saved } &&
            session.Pending.Contains(saved) ? saved : null;
        bind.Click += (_, _) => _ = host.UserActionAsync(async () =>
        {
            if (SelectedPending() is not { } saved) return;
            var picker = new PendingWindowPicker(session);
            if (!await host.ShowEditorAsync(picker, this) || picker.Selected is not { } selected) return;
            if (selected.Panel is { } panel) { if (!session.BindPending(saved, panel)) { Report(session.Status); return; } }
            else if (selected.Window is { } window) session.AttachSavedWindow(saved, window);
            Update();
        });
        shortcut.Click += (_, _) => _ = host.UserActionAsync(async () =>
        {
            if (!OperatingSystem.IsWindows() || SelectedPending() is not { } saved) return;
            if (await host.ShowEditorAsync(new RecoveryShortcutWindow(session, saved), this)) { Report(""); Update(); }
        });
        forget.Click += (_, _) =>
        {
            if (SelectedPending() is not { } saved) return;
            session.ForgetPending(saved);
            Update();
        };
        async Task StartConversationAsync(bool fresh)
        {
            if (list.SelectedItem is not RecoveryReport { Saved: var saved }) return;
            var dialog = new ConversationRecoveryWindow(fresh ? [] : session.RecoveryConversations(saved), fresh);
            if (!await host.ShowEditorAsync(dialog, this)) return;
            try { session.StartRecoveryConversation(saved, dialog.SessionKey); Report(""); }
            catch (Exception exception) { Report(exception.Message); Store.Log(exception.ToString()); }
            Update();
        }
        chooseConversation.Click += (_, _) => _ = host.UserActionAsync(() => StartConversationAsync(fresh: false));
        freshConversation.Click += (_, _) => _ = host.UserActionAsync(() => StartConversationAsync(fresh: true));
        void UpdateActions()
        {
            var row = list.SelectedItem as RecoveryReport;
            var saved = SelectedPending();
            var busy = restoring || host.RestoringWork;
            var active = saved is not null && !busy && !session.IsRecovering(saved);
            restore.IsEnabled = !busy && session.Backend.Available && session.Pending.Count > 0;
            retry.IsEnabled = active && OperatingSystem.IsWindows() && session.Backend.Available && row?.State != RecoveryState.TabFull;
            bind.IsEnabled = active && session.Backend.Available;
            forget.IsEnabled = active;
            shortcut.IsEnabled = active && OperatingSystem.IsWindows() && !session.HasProjectCommand(saved!);
            history.IsEnabled = OperatingSystem.IsWindows() && row is not null && File.Exists(TerminalAccess.HistoryPath(row.Saved.Id));
            var conversation = row is { Restored: false, Starting: false } && session.HasProjectCommand(row.Saved) &&
                (row.Conversation || session.RecoveryConversations(row.Saved).Count > 0);
            freshConversation.IsVisible = conversation;
            chooseConversation.IsVisible = conversation && row is not null && session.RecoveryConversations(row.Saved).Count > 0;
            chooseConversation.IsEnabled = freshConversation.IsEnabled = !busy;
            pendingActions.IsVisible = saved is not null || history.IsEnabled || conversation;
            retry.IsVisible = bind.IsVisible = shortcut.IsVisible = forget.IsVisible = saved is not null;
            history.IsVisible = history.IsEnabled;
            details.Text = row is null ? "" : string.Join(Environment.NewLine, new[] { row.Launcher, row.Error }
                .Where(text => !string.IsNullOrWhiteSpace(text)));
            details.IsVisible = !string.IsNullOrEmpty(details.Text);
        }
        void Update()
        {
            var id = (list.SelectedItem as RecoveryReport)?.Saved.Id ?? selectedId;
            var reports = session.RecoveryReportRows();
            if (!(list.ItemsSource as IEnumerable<RecoveryReport> ?? []).SequenceEqual(reports))
            {
                list.ItemsSource = reports;
                list.SelectedItem = reports.FirstOrDefault(recovery => recovery.Saved.Id == id) ?? reports.FirstOrDefault();
            }
            list.IsVisible = reports.Count > 0;
            empty.IsVisible = !list.IsVisible;
            UpdateActions();
        }
        async Task RestoreAsync(SavedPanel? saved = null)
        {
            restoring = true;
            UpdateActions();
            try { await host.RestoreWorkAsync(startup: false, Report, saved); }
            catch (Exception exception) { Report(exception.Message); Store.Log(exception.ToString()); }
            finally { restoring = false; Update(); }
        }
        restore.Click += async (_, _) => await RestoreAsync();
        retry.Click += async (_, _) => { if (SelectedPending() is { } saved) await RestoreAsync(saved); };
        var isOpen = false;
        var queued = false;
        void QueueUpdate()
        {
            if (queued) return;
            queued = true;
            Dispatcher.UIThread.Post(() => { queued = false; if (isOpen) Update(); }, DispatcherPriority.Background);
        }
        list.SelectionChanged += (_, _) => UpdateActions();
        Opened += (_, _) =>
        {
            isOpen = true;
            session.StructureChanged += QueueUpdate;
            session.RecoveryChanged += QueueUpdate;
            Update();
        };
        Closed += (_, _) =>
        {
            isOpen = false;
            session.StructureChanged -= QueueUpdate;
            session.RecoveryChanged -= QueueUpdate;
        };
        Body.Children.Add(new StackPanel { Spacing = 5, Children = { restore, feedback } });
        Body.Children.Add(list);
        Body.Children.Add(empty);
        Body.Children.Add(details);
        foreach (var action in new[] { chooseConversation, freshConversation, retry, bind, shortcut, forget, history }) pendingActions.Children.Add(action);
        Body.Children.Add(pendingActions);
        Update();
    }
}

internal sealed class ConversationRecoveryWindow : EditorWindow
{
    internal string? SessionKey { get; private set; }

    internal ConversationRecoveryWindow(IReadOnlyList<SavedAgentSession> sessions, bool fresh)
        : base(L10n.Get(fresh ? "RecoveryReport.StartNewConversation" : "RecoveryReport.ChooseConversation"), 615, 300,
            L10n.Get(fresh ? "RecoveryReport.StartNewConversation" : "RecoveryReport.Retry"))
    {
        Note(L10n.Get(fresh ? "RecoveryReport.StartNewHelp" : "RecoveryReport.ChooseConversationHelp"));
        if (fresh) return;
        var choices = Choices(sessions.Select(session => new Choice<SavedAgentSession>(session,
            $"{HookProvider.Find(session.Provider)?.Name} · {session.Id}")), _ => true);
        Field(L10n.Get("RecoveryReport.SavedConversation"), choices);
        Commit = () => SessionKey = (choices.SelectedItem as Choice<SavedAgentSession>)?.Value.Key ??
            throw new InvalidOperationException(L10n.Get("Recovery.NoUniqueAgentSession"));
    }
}

internal sealed class PendingWindowPicker : EditorWindow
{
    internal WindowSearchResult? Selected { get; private set; }

    internal PendingWindowPicker(WorkspaceSession session)
        : base(L10n.Get("Recovery.ChooseOpenWindow"), 680, 470, L10n.Get("SessionDialogs.Link"))
    {
        var items = session.Panels.Select(panel => new WindowSearchResult(panel, null, panel.Caption,
                session.Config.Workspaces.First(workspace => workspace.Id == panel.WorkspaceId).Name))
            .Concat(session.DesktopWindows().Select(window => new WindowSearchResult(null, window, window.Title, Rows.WindowDetail(window))))
            .ToArray();
        var filter = Input("");
        filter.PlaceholderText = L10n.Get("BasicDialogs.WindowOrApplicationName");
        var list = new ListBox
        {
            Height = 272, ItemsSource = items,
            ItemTemplate = Rows.Template<WindowSearchResult>(item => Rows.Line(item.Title, item.Detail))
        };
        filter.TextChanged += (_, _) => list.ItemsSource = items.Where(item =>
            WorkspaceSession.MatchesQuery(item.Title + " " + item.Detail, filter.Text ?? "")).ToArray();
        Body.Children.Add(filter);
        Body.Children.Add(list);
        if (items.Length == 0) Note(L10n.Get("BasicDialogs.NoAvailableWindowsDockedAndSystemWindows"));
        Commit = () => Selected = list.SelectedItem as WindowSearchResult ?? throw new InvalidOperationException(L10n.Get("Recovery.ChooseOpenWindow"));
    }
}

internal sealed class HookSessionsWindow : EditorWindow
{
    public HookSessionsWindow(MainWindow host) : base(L10n.Get("SessionDialogs.AgentSessions"), 780, 540, L10n.Get("BasicDialogs.Close"))
    {
        Note(L10n.Get("SessionDialogs.AssignAnUnidentifiedSessionToAPanel"));
        var list = new ListBox { Height = 300, ItemTemplate = Rows.Template<Choice<string>>(choice =>
        {
            var session = host.Session.HookSessions[choice.Value]; var panel = host.Session.Panels.FirstOrDefault(p => p.Id == session.PanelId);
            var key = choice.Value; return Rows.Line((session.Signal.Provider ?? L10n.Get("SessionDialogs.Agent")) + " · " + (panel?.Caption ?? L10n.Get("SessionDialogs.NoPanelAssigned")), session.Signal.Status + " · " + key[..Math.Min(48, key.Length)]);
        }) };
        void Update() { list.ItemsSource = host.Session.HookSessions.Keys.Select(key => new Choice<string>(key, key)).ToArray(); }
        var bind = DockControls.Button(L10n.Get("SessionDialogs.AssignToPanel"), "settings", () => _ = host.UserActionAsync(async () =>
        {
            if (list.SelectedItem is not Choice<string> choice) return;
            var picker = new PanelPicker(host.Session); if (await host.ShowEditorAsync(picker, this) && picker.Selected is { } panel) { host.Session.BindHook(choice.Value, panel); Update(); }
        }));
        var target = DockControls.Button(L10n.Get("Recovery.TerminalTarget"), "focus", () => _ = host.UserActionAsync(async () =>
        {
            if (list.SelectedItem is not Choice<string> choice) return;
            var bound = host.Session.HookSessions.GetValueOrDefault(choice.Value);
            if (host.Session.Panels.FirstOrDefault(panel => panel.Id == bound?.PanelId) is { } panel)
                await host.EditTerminalTargetAsync(panel, choice.Value, this);
        }));
        void UpdateTarget() => target.IsEnabled = OperatingSystem.IsWindows() && list.SelectedItem is Choice<string> selected &&
            host.Session.HookSessions.TryGetValue(selected.Value, out var entry) &&
            host.Session.Panels.Any(panel => panel.Id == entry.PanelId && panel.Record.ClassName == Native.TerminalWindowClass);
        list.SelectionChanged += (_, _) => UpdateTarget();
        Body.Children.Add(new WrapPanel { ItemSpacing = 8, Children = { bind, target } });
        Body.Children.Add(list); Update(); UpdateTarget();
    }
}

internal sealed class IntegrationWindow : EditorWindow
{
    private readonly MainWindow host;
    private readonly TextBox folder;
    private readonly Dictionary<HookProvider, CheckBox> providers = [];
    private readonly TextBox preview;
    private readonly TextBlock setupStatus = new() { FontSize = 12, IsVisible = false, TextWrapping = TextWrapping.Wrap };
    public IntegrationWindow(MainWindow host, RuntimePanel? panel = null) : base(L10n.Get("SessionDialogs.AgentIntegrations"), 800, 690, L10n.Get("BasicDialogs.Close"))
    {
        this.host = host;
        Note(panel is null ? L10n.Get("SessionDialogs.SelectAProjectFolderAndAgentsWindowDock") : L10n.Format("SessionDialogs.SetupForPanelSelectTheProjectFolder", panel.Caption));
        folder = Input(host.Session.Config.LastHookProject ?? ""); Field(L10n.Get("EditorWindow.ProjectFolder"), FolderInput(folder));
        folder.TextChanged += (_, _) => setupStatus.IsVisible = false;
        foreach (var provider in HookProvider.All)
        {
            var installed = provider.FindCommand(); var check = Check(provider.Name + (installed is null ? L10n.Get("SessionDialogs.CommandNotFoundInPATH") : L10n.Get("SessionDialogs.Found")), installed is not null);
            check.IsCheckedChanged += (_, _) => setupStatus.IsVisible = false;
            providers.Add(provider, check); Body.Children.Add(check); Note(provider.Help);
        }
        Note(L10n.Get("SessionDialogs.RestartTheAgentAfterSetupCodexRequires"));
        var remember = Check(L10n.Get("Recovery.RememberAgentSessions"), host.Session.Config.RememberAgentSessions);
        remember.IsCheckedChanged += (_, _) => host.UserAction(() => host.Session.RememberAgentSessions(remember.IsChecked == true));
        Body.Children.Add(remember);
        if (OperatingSystem.IsWindows())
        {
            var config = host.Session.Config;
            var notifications = Check(L10n.Get("Workflow.AgentNotifications"), config.AgentNotifications);
            var completion = Check(L10n.Get("Workflow.NotifyOnCompletion"), config.NotifyOnCompletion);
            completion.IsEnabled = config.AgentNotifications;
            void ApplyNotifications() => host.UserAction(() =>
            {
                var enabled = notifications.IsChecked == true;
                completion.IsEnabled = enabled;
                host.SetAgentNotifications(enabled, completion.IsChecked == true);
            });
            notifications.IsCheckedChanged += (_, _) => ApplyNotifications();
            completion.IsCheckedChanged += (_, _) => ApplyNotifications();
            Body.Children.Add(new WrapPanel { ItemSpacing = 12, Children = { notifications, completion } });
        }
        var actions = new WrapPanel { ItemSpacing = 8, LineSpacing = 6 };
        actions.Children.Add(DockControls.Button(L10n.Get("SessionDialogs.SetUp"), "check", () => Execute(true), true));
        actions.Children.Add(DockControls.Button(L10n.Get("SessionDialogs.RemoveSetup"), "close", () => Execute(false)));
        actions.Children.Add(DockControls.Button(L10n.Get("SessionDialogs.Preview"), "search", Preview));
        actions.Children.Add(DockControls.Button(L10n.Get("HookTest.Title"), "check", () => _ = TestAsync(panel)));
        actions.Children.Add(DockControls.Button(L10n.Get("SessionDialogs.Sessions"), "more", () => _ = host.UserActionAsync(async () => { await host.ShowEditorAsync(new HookSessionsWindow(host), this); })));
        AutomationProperties.SetLiveSetting(setupStatus, AutomationLiveSetting.Polite);
        Body.Children.Add(new StackPanel { Spacing = 4, Children = { actions, setupStatus } });
        preview = Input("", true);
        preview.IsReadOnly = true;
        preview.IsVisible = false;
        preview.MinHeight = 150;
        preview.FontFamily = new FontFamily("Consolas, monospace");
        AutomationProperties.SetName(preview, L10n.Get("SessionDialogs.Preview"));
        Body.Children.Add(preview);
        if (!OperatingSystem.IsWindows()) { Note(L10n.Get("WorkspaceSession.AutomaticSetupForTheseHookProfilesIs")); actions.IsEnabled = false; }
        Commit = () => { host.Session.Config.LastHookProject = folder.Text?.Trim() ?? ""; host.Session.Save(); };
    }
    private HookProvider[] Selected() => providers.Where(p => p.Value.IsChecked == true).Select(p => p.Key).ToArray();
    private async Task TestAsync(RuntimePanel? panel)
    {
        if (!OperatingSystem.IsWindows()) return;
        try
        {
            var selected = Selected();
            if (selected.Length == 0) throw new InvalidOperationException(L10n.Get("AgentIntegrations.SelectAtLeastOneAgent"));
            var root = HookInstaller.NormalizeProject(folder.Text ?? "");
            var dialog = new HookTestWindow(host, root, selected, panel);
            if (await host.ShowEditorAsync(dialog, this) && dialog.Started)
            {
                host.Session.Config.LastHookProject = root;
                host.Session.Save();
                FinishPage(true);
            }
        }
        catch (Exception exception)
        {
            Error.Text = exception.Message;
            Error.IsVisible = true;
        }
    }
    private void Execute(bool install)
    {
        Error.IsVisible = false;
        setupStatus.IsVisible = true;
        try
        {
            var selected = Selected(); if (selected.Length == 0) throw new InvalidOperationException(L10n.Get("AgentIntegrations.SelectAtLeastOneAgent"));
            var root = HookInstaller.NormalizeProject(folder.Text ?? "");
            var changed = install ? HookInstaller.Install(root, selected, RuntimePaths.Executable) : HookInstaller.Uninstall(root, selected, RuntimePaths.Executable);
            host.Session.Config.LastHookProject = root; host.Session.Save();
            setupStatus.Foreground = DockTheme.Muted;
            setupStatus.Text = L10n.Format("SessionDialogs.FilesChanged",
                L10n.Get(install ? "SessionDialogs.SetupComplete" : "SessionDialogs.WindowDockHooksRemoved"), changed);
        }
        catch (Exception exception)
        {
            setupStatus.Foreground = Error.Foreground;
            setupStatus.Text = exception.Message;
        }
    }
    private void Preview()
    {
        try
        {
            var selected = Selected(); if (selected.Length == 0) throw new InvalidOperationException(L10n.Get("SessionDialogs.SelectAnAgent"));
            var root = HookInstaller.NormalizeProject(folder.Text ?? "");
            preview.Text = string.Join(Environment.NewLine + Environment.NewLine, selected.Select(provider =>
            {
                var change = HookInstaller.Plan(root, provider, RuntimePaths.Executable, true);
                return provider.Name + " · " + change.Before.PathName + Environment.NewLine + change.Before.Encoding.GetString(change.After) + Environment.NewLine + Environment.NewLine + HookCommands.Script(provider, provider.Events[0], RuntimePaths.Executable);
            }));
            preview.IsVisible = true;
            Error.IsVisible = false;
        }
        catch (Exception exception) { Error.Text = exception.Message; Error.IsVisible = true; }
    }
}
