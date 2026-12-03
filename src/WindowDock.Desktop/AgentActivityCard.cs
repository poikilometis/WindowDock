using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Threading;
using Avalonia.VisualTree;

namespace WindowDock;

internal sealed class AgentActivityCard : Border
{
    private enum View { Inbox, History, Live }

    private readonly WorkspaceSession session;
    private readonly ListBox list;
    private readonly TextBlock empty;
    private readonly TextBlock feedback;
    private readonly StackPanel footer;
    private readonly Button repair;
    private readonly CheckBox waitingOnly;
    private readonly Button close;
    private readonly Button[] modeButtons;
    private readonly Action<AgentActivity> activate;
    private readonly Action<AgentInboxEntry> openInboxEntry;
    private readonly Action<AgentInboxEntry>? review;
    private readonly Func<AgentInboxEntry, bool>? canReview;
    private readonly Func<AgentInboxEntry, string?>? changeSummary;
    private Action? repairTarget;
    private readonly DispatcherTimer timer;
    private View view;
    private object[] rows = [];

    internal sealed record InboxRow(AgentInboxEntry Entry, string Title, string Detail, string? GroupHeader, bool Unread, bool Snoozed, string? Changes = null);

    internal AgentActivityCard(WorkspaceSession session, bool onlyWaiting, Action dismiss, Action<AgentActivity> activate,
        Action<AgentInboxEntry> openInboxEntry, Action openCloud, Action<AgentInboxEntry>? review = null,
        Func<AgentInboxEntry, bool>? canReview = null, Func<AgentInboxEntry, string?>? changeSummary = null)
    {
        this.session = session;
        this.activate = activate;
        this.openInboxEntry = openInboxEntry;
        this.review = review;
        this.canReview = canReview;
        this.changeSummary = changeSummary;
        Width = 388;
        Background = DockTheme.Surface;
        BorderBrush = DockTheme.Border;
        BorderThickness = new Thickness(1);
        CornerRadius = new CornerRadius(14);
        Padding = new Thickness(12, 8, 12, 12);
        TextOptions.SetTextRenderingMode(this, TextRenderingMode.Antialias);

        var title = new TextBlock
        {
            Text = L10n.Get("Workflow.AgentActivity"),
            FontSize = 14, FontWeight = FontWeight.SemiBold,
            VerticalAlignment = VerticalAlignment.Center, TextWrapping = TextWrapping.Wrap
        };
        close = DockControls.Button("", "close", dismiss, tip: L10n.Get("BasicDialogs.Close"));
        var header = new Grid { ColumnDefinitions = new("*,Auto,Auto"), ColumnSpacing = 8 };
        header.Children.Add(title);
        var cloud = DockControls.Button(L10n.Get("CloudAgents.Title"), "", openCloud);
        Grid.SetColumn(cloud, 1);
        header.Children.Add(cloud);
        Grid.SetColumn(close, 2);
        header.Children.Add(close);

        var modes = new UniformGrid { Rows = 1, Columns = 3 };
        modeButtons = [ModeButton("AgentInbox.Inbox", View.Inbox), ModeButton("AgentInbox.History", View.History),
            ModeButton("AgentInbox.Live", View.Live)];
        modes.Children.AddRange(modeButtons);

        waitingOnly = new CheckBox
        {
            Content = new TextBlock { Text = L10n.Get("Workflow.WaitingOnly"), FontSize = 12, TextWrapping = TextWrapping.Wrap },
            IsChecked = onlyWaiting, MinHeight = 28, IsVisible = false
        };
        AutomationProperties.SetName(waitingOnly, L10n.Get("Workflow.WaitingOnly"));
        waitingOnly.IsCheckedChanged += (_, _) => Refresh();
        list = new ListBox
        {
            ItemTemplate = Rows.Template<object>(item => item is InboxRow row ? CreateInboxRow(row) : CreateLiveRow((AgentActivity)item)),
            Classes = { "activity-list" }
        };
        ScrollViewer.SetHorizontalScrollBarVisibility(list, ScrollBarVisibility.Disabled);
        AutomationProperties.SetName(list, L10n.Get("Workflow.AgentActivity"));
        list.AddHandler(PointerReleasedEvent, (_, args) =>
        {
            if (args.InitialPressMouseButton != MouseButton.Left || args.Source is not Visual source ||
                source.FindAncestorOfType<Button>(true) is not null ||
                source.FindAncestorOfType<ListBoxItem>(true) is not { Content: { } item }) return;
            args.Handled = true;
            Open(item);
        }, RoutingStrategies.Bubble, handledEventsToo: true);
        list.KeyDown += (_, args) =>
        {
            if (args.Key == Key.Enter && (args.Source as Visual)?.FindAncestorOfType<Button>(true) is null && list.SelectedItem is { } item)
            {
                args.Handled = true;
                Open(item);
            }
        };
        empty = DockControls.Note("");
        empty.Margin = new Thickness(0, 4, 0, 2);
        feedback = DockControls.Note("");
        AutomationProperties.SetLiveSetting(feedback, AutomationLiveSetting.Polite);
        repair = DockControls.Button("", "focus", () => repairTarget?.Invoke());
        footer = new StackPanel { IsVisible = false, Spacing = 3, Children = { feedback, repair } };
        var body = new Grid { RowDefinitions = new("Auto,Auto,Auto,*,Auto"), RowSpacing = 4 };
        body.Children.Add(header);
        Grid.SetRow(modes, 1);
        body.Children.Add(modes);
        Grid.SetRow(waitingOnly, 2);
        body.Children.Add(waitingOnly);
        Grid.SetRow(list, 3);
        body.Children.Add(list);
        Grid.SetRow(empty, 3);
        body.Children.Add(empty);
        Grid.SetRow(footer, 4);
        body.Children.Add(footer);
        Child = body;
        AddHandler(KeyDownEvent, (_, args) =>
        {
            if (args.Key != Key.Escape) return;
            args.Handled = true;
            dismiss();
        }, RoutingStrategies.Tunnel);
        timer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(15) };
        timer.Tick += (_, _) => Refresh();
        AttachedToVisualTree += (_, _) => timer.Start();
        DetachedFromVisualTree += (_, _) => timer.Stop();
        SelectView(View.Inbox);
    }

    internal bool WaitingOnly => waitingOnly.IsChecked == true;
    internal void ShowUnavailable(string message, string? actionLabel = null, Action? action = null)
    {
        feedback.Text = message;
        repairTarget = action;
        repair.IsVisible = action is not null;
        var label = actionLabel ?? "";
        repair.Content = label;
        AutomationProperties.SetName(repair, label);
        footer.IsVisible = true;
    }
    internal void FocusContent()
    {
        if (list.IsVisible) list.Focus();
        else close.Focus();
    }

    private Button ModeButton(string key, View mode)
    {
        var button = DockControls.Button(L10n.Get(key), "", () => SelectView(mode));
        button.Classes.Add("layout");
        button.HorizontalAlignment = HorizontalAlignment.Stretch;
        return button;
    }

    private void SelectView(View mode)
    {
        footer.IsVisible = false;
        view = mode;
        for (var index = 0; index < modeButtons.Length; index++)
            modeButtons[index].Classes.Set("active", index == (int)mode);
        waitingOnly.IsVisible = mode == View.Live;
        Refresh();
    }

    internal void Refresh()
    {
        object[] shown;
        string emptyKey;
        if (view == View.Live)
        {
            var activities = session.AgentActivities();
            shown = activities.Where(activity => !WaitingOnly || activity.NeedsAttention).ToArray();
            emptyKey = activities.Count > 0 ? "Workflow.NoWaitingAgents" : "Workflow.NoAgentActivity";
        }
        else
        {
            shown = InboxRows(DateTime.UtcNow);
            emptyKey = view == View.Inbox ? "AgentInbox.NoUnread" : "Workflow.NoAgentActivity";
        }

        if (!rows.SequenceEqual(shown))
        {
            var selected = RowId(list.SelectedItem);
            rows = shown;
            list.ItemsSource = rows;
            list.SelectedItem = rows.FirstOrDefault(item => RowId(item) == selected) ?? rows.FirstOrDefault();
        }
        list.IsVisible = rows.Length > 0;
        empty.Text = L10n.Get(emptyKey);
        empty.IsVisible = rows.Length == 0;
    }

    private static string? RowId(object? row) => row switch
    {
        AgentActivity activity => activity.Key,
        InboxRow item => item.Entry.Id,
        _ => null
    };

    private void Open(object item)
    {
        footer.IsVisible = false;
        if (item is InboxRow row) openInboxEntry(row.Entry);
        else if (item is AgentActivity activity) activate(activity);
    }

    private InboxRow[] InboxRows(DateTime now)
    {
        var entries = session.InboxEntries(now);
        if (view == View.Inbox)
            entries = entries.Where(entry => entry.IsUnread(now)).OrderByDescending(entry => entry.NeedsAttention)
                .ThenBy(entry => entry.NeedsAttention ? entry.ReceivedUtc.Ticks : -entry.ReceivedUtc.Ticks);

        var remainingSummaries = 48;
        return entries.GroupBy(entry => entry.ProjectKey).SelectMany(group => group.Select((entry, index) =>
        {
            var panel = session.InboxPanel(entry);
            var title = panel?.Caption ?? entry.PanelLabel ?? HookProvider.Find(entry.Provider)?.Name ?? L10n.Get("SessionDialogs.NoPanelAssigned");
            var status = L10n.Get(entry.Status == "waiting" ? "AgentInbox.RequestedInput" : StatusKey(entry.Status));
            var until = entry.IsSnoozed(now) ? L10n.Format("AgentInbox.SnoozedUntil", entry.SnoozedUntilUtc.ToLocalTime().ToString("t")) : null;
            var time = view == View.Inbox ? L10n.Format("AgentInbox.Elapsed", Duration(now - entry.ReceivedUtc)) : entry.ReceivedUtc.ToLocalTime().ToString("g");
            var provider = HookProvider.Find(entry.Provider)?.Name;
            var detail = string.Join(" · ", new[] { status, provider == title ? null : provider, time, until }.Where(value => value is not null));
            var header = index == 0 ? session.Config.Projects.FirstOrDefault(project => project.Id == entry.ProjectKey)?.Name ??
                entry.ProjectLabel ?? L10n.Get("AgentInbox.OtherSessions") : null;
            var changes = entry.Status == "done" && remainingSummaries-- > 0 ? changeSummary?.Invoke(entry) : null;
            return new InboxRow(entry, title, detail, header, entry.IsUnread(now), entry.IsSnoozed(now), changes);
        })).ToArray();
    }

    private Control CreateInboxRow(InboxRow row)
    {
        var mark = DockControls.Button("", row.Entry.Read ? "bell" : "check", () => session.MarkInboxRead(row.Entry.Id, !row.Entry.Read),
            tip: L10n.Get(row.Entry.Read ? "AgentInbox.MarkUnread" : "AgentInbox.MarkRead"));
        var snooze = DockControls.Button("", row.Snoozed ? "bell" : "clock", () => session.ToggleInboxSnooze(row.Entry.Id),
            tip: L10n.Get(row.Snoozed ? "AgentInbox.Resume" : "AgentInbox.Snooze"));
        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 2, VerticalAlignment = VerticalAlignment.Center };
        if (review is not null && row.Entry.Status == "done" && canReview?.Invoke(row.Entry) != false)
            actions.Children.Add(DockControls.Button("", "search", () => review(row.Entry), tip: L10n.Get("TaskFlow.ReviewChanges")));
        actions.Children.AddRange([mark, snooze]);

        var line = (StackPanel)Rows.Line(row.Title, row.Detail);
        if (row.Changes is { } changes)
        {
            var stats = DockControls.Note(changes);
            stats.TextWrapping = TextWrapping.NoWrap;
            stats.TextTrimming = TextTrimming.CharacterEllipsis;
            ToolTip.SetTip(stats, L10n.Get("TaskFlow.Review") + " · " + changes);
            line.Children.Add(stats);
        }
        if (row.Unread && line.Children[0] is TextBlock title) title.FontWeight = FontWeight.SemiBold;
        if (row.Unread && row.Entry.NeedsAttention && line.Children[1] is TextBlock detail) detail.Foreground = DockTheme.Accent;
        var content = new Grid { ColumnDefinitions = new("*,Auto"), ColumnSpacing = 4 };
        content.Children.Add(line);
        Grid.SetColumn(actions, 1);
        content.Children.Add(actions);
        if (row.GroupHeader is not { } header) return content;
        var group = new StackPanel { Spacing = 4 };
        group.Children.Add(new TextBlock
        {
            Text = header, FontSize = 11, FontWeight = FontWeight.SemiBold,
            Foreground = DockTheme.Muted, TextTrimming = TextTrimming.CharacterEllipsis
        });
        group.Children.Add(content);
        return group;
    }

    private Control CreateLiveRow(AgentActivity activity)
    {
        var workspace = session.Config.Workspaces.FirstOrDefault(workspace => workspace.Id == activity.Panel?.WorkspaceId);
        var provider = HookProvider.Find(activity.Signal.Provider)?.Name ?? activity.Signal.Provider;
        var status = L10n.Get(StatusKey(activity.Signal.Status));
        var directory = string.IsNullOrEmpty(activity.Signal.Directory) ? null : Path.GetFileName(Path.TrimEndingDirectorySeparator(activity.Signal.Directory));
        var detail = string.Join(" · ", new[] { status, provider, workspace?.Name, directory }
            .Where(value => !string.IsNullOrWhiteSpace(value)));
        var line = Rows.Line(activity.Panel?.Caption ?? L10n.Get("SessionDialogs.NoPanelAssigned"), detail);
        if (activity.NeedsAttention && line is StackPanel { Children.Count: 2 } row && row.Children[1] is TextBlock context)
            context.Foreground = DockTheme.Accent;
        var label = activity.Signal.SessionKey?.Split(':').LastOrDefault();
        if (label?.Length > 6) label = label[..6];
        var elapsed = DateTime.UtcNow - (activity.NeedsAttention ? activity.StateSince : activity.LastSeen);
        var duration = Duration(elapsed);
        ToolTip.SetTip(line, string.Join(" · ", new[] { detail, label, duration, activity.Signal.Message }
            .Where(value => !string.IsNullOrWhiteSpace(value))));
        return line;
    }

    private static string StatusKey(string status) => "RuntimePanel." + (status switch
    {
        "waiting" => "NeedsInput", "error" => "Error", "working" => "Working", _ => "Done"
    });

    private static string Duration(TimeSpan elapsed) => TimeSpan.FromSeconds(Math.Max(0, (long)elapsed.TotalSeconds)).ToString("g");
}
