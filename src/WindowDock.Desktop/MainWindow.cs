using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Platform;
using Avalonia.Threading;
using Avalonia.VisualTree;
using DrawingRectangle = System.Drawing.Rectangle;
using DrawingSize = System.Drawing.Size;

namespace WindowDock;

internal sealed partial class MainWindow : Window
{
    internal WorkspaceSession Session { get; }
    private readonly StackPanel tabs = new() { Orientation = Orientation.Horizontal, Spacing = 3, Margin = new(5, 2) };
    private readonly ScrollViewer tabScroll;
    private readonly ScrollViewer viewport;
    private readonly Canvas canvas = new();
    private IReadOnlyList<DrawingRectangle> presetSlotBounds = [];
    private readonly Grid workspace = new() { RowDefinitions = new("Auto,*") };
    private readonly Border toolbar;
    private readonly TextBlock status = new() { FontSize = 11.5, Margin = new(8, 3), TextTrimming = TextTrimming.CharacterEllipsis, IsVisible = false };
    private readonly Grid root = new() { RowDefinitions = new("30,*") };
    private readonly Dictionary<string, PanelCard> cards = [];
    private readonly Dictionary<string, (Button Button, TextBlock Name, TextBlock Count)> tabButtons = [];
    private readonly List<LayoutGrip> grips = [];
    private readonly WallpaperView wallpaper = new();
    private readonly Border empty;
    private readonly Button collect, magnet, add, grid, attention;
    private string? previewThemeId;
    private readonly DispatcherTimer timer;
    private readonly DispatcherTimer saveTimer = new() { Interval = TimeSpan.FromMilliseconds(250) };
    private AgentSignalServer? signals;
    private bool syncQueued, arranging, closing, nativeReady, layoutFrameQueued;
    private int dialogDepth;
    private string lastWorkspace = "", lastStatus = "", lastTheme = "";
    private string? draggedTab;
    private DateTime statusUntil;
    private Point? tabDragStart;
    private readonly Dictionary<string, Vector> offsets = [];
    private readonly Dictionary<SplitArea, Control> emptyAreas = [];

    public MainWindow(WorkspaceSession session)
    {
        TextOptions.SetTextRenderingMode(this, TextRenderingMode.Antialias);
        Session = session; Title = "WindowDock"; MinWidth = 640; MinHeight = 360;
        Width = session.Config.WindowWidth; Height = session.Config.WindowHeight;
        WindowStartupLocation = WindowStartupLocation.CenterScreen;
        if (session.Config.WindowX != int.MinValue) { WindowStartupLocation = WindowStartupLocation.Manual; Position = new(session.Config.WindowX, session.Config.WindowY); }
        Icon = new WindowIcon(AssetLoader.Open(new Uri("avares://WindowDock/Assets/windowdock.png")));
        Background = Brushes.Transparent;
        wallpaper.Failed += SetStatus;
        tabScroll = new ScrollViewer { Content = tabs, HorizontalScrollBarVisibility = Avalonia.Controls.Primitives.ScrollBarVisibility.Hidden, VerticalScrollBarVisibility = Avalonia.Controls.Primitives.ScrollBarVisibility.Disabled };
        tabScroll.PointerWheelChanged += (_, args) => { tabScroll.Offset = new(Math.Clamp(tabScroll.Offset.X - args.Delta.Y * 48, 0, Math.Max(0, tabScroll.Extent.Width - tabScroll.Viewport.Width)), 0); args.Handled = true; };
        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 3, Margin = new(3, 2, 5, 2) };
        updateButton = DockControls.Button(L10n.Get("Update.Button"), "update", () => _ = CheckForUpdateAsync(manual: true));
        updateButton.IsVisible = UpdatesAvailable;
        collect = DockControls.Button(L10n.Get("MainWindow.CollectWindows"), "collect", () => UserAction(() => CollectWindows(new())), tip: L10n.Get("MainWindow.CollectDesktopWindowsMinimizedWindowsAreSkipped"));
        collect.Classes.Add("secondary");
        collect.PointerPressed += (_, args) =>
        {
            if (!args.GetCurrentPoint(collect).Properties.IsRightButtonPressed) return;
            ShowCollectMenu();
            args.Handled = true;
        };
        var newTab = DockControls.Button("", "add", () => _ = NewWorkspaceAsync(), tip: L10n.Get("MainWindow.NewTabCtrlN"));
        add = DockControls.Button("", "addwindow", () => _ = AddWindowsAsync(), true, L10n.Get("MainWindow.AddWindowsCtrlAltA"));
        grid = DockControls.Button("", "grid", ReturnToGrid, tip: L10n.Get("MainWindow.GridShowAllWindowsAndResetThe")); grid.Classes.Add("layout");
        magnet = DockControls.Button("", "magnet", () => { Session.Config.Magnet = !Session.Config.Magnet; Session.Save(); Refresh(); }, tip: L10n.Get("MainWindow.CaptureWindowsAsYouDragThem")); magnet.Classes.Add("magnet");
        attention = DockControls.Button("", "bell", () => UserAction(ToggleAgentActivity), tip: L10n.Get("Workflow.AgentActivity"));
        ((StackPanel)attention.Content!).Children.Add(attentionCount);
        var menu = DockControls.Button("", "more", () => ShowAppMenu(), tip: L10n.Get("MainWindow.WindowDockMenu"));
        foreach (var button in new[] { updateButton, collect, newTab, add, grid, magnet, attention, menu }) actions.Children.Add(button);
        status.MaxWidth = 220; status.VerticalAlignment = VerticalAlignment.Center;
        var commands = new Grid { ColumnDefinitions = new("*,Auto,Auto") }; commands.Children.Add(tabScroll);
        Grid.SetColumn(status, 1); commands.Children.Add(status); Grid.SetColumn(actions, 2); commands.Children.Add(actions);
        toolbar = new Border { Child = commands }; root.Children.Add(toolbar);
        viewport = new ScrollViewer { Content = canvas, HorizontalScrollBarVisibility = Avalonia.Controls.Primitives.ScrollBarVisibility.Disabled, VerticalScrollBarVisibility = Avalonia.Controls.Primitives.ScrollBarVisibility.Auto };
        canvas.Children.Add(dropOutline);
        Grid.SetRowSpan(wallpaper, 2);
        workspace.Children.Add(wallpaper);
        workspace.Children.Add(CreateStackBar());
        Grid.SetRow(viewport, 1);
        workspace.Children.Add(viewport);
        var instruction = new StackPanel { Spacing = 12, HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center, MaxWidth = 400 };
        instruction.Children.Add(new TextBlock { Text = L10n.Get("MainWindow.AddWindowsToThisTab"), TextWrapping = TextWrapping.Wrap, TextAlignment = TextAlignment.Center, FontWeight = FontWeight.Medium, HorizontalAlignment = HorizontalAlignment.Center });
        var emptyAdd = DockControls.Button(L10n.Get("MainWindow.AddWindows"), "addwindow", () => _ = AddWindowsAsync(), true);
        emptyAdd.Height = 30; emptyAdd.MinWidth = 178; emptyAdd.HorizontalAlignment = HorizontalAlignment.Center; emptyAdd.IsEnabled = session.Backend.Available;
        instruction.Children.Add(emptyAdd);
        instruction.Children.Add(new TextBlock { Text = session.Backend.UnavailableReason ?? L10n.Get("MainWindow.OrEnableTheMagnetAndDragA"), FontSize = 11.5, TextWrapping = TextWrapping.Wrap, TextAlignment = TextAlignment.Center, Foreground = DockTheme.Muted });
        empty = new Border { Child = instruction, Background = Brushes.Transparent, IsVisible = true, Padding = new(20) };
        Grid.SetRow(empty, 1); workspace.Children.Add(empty); Grid.SetRow(workspace, 1); root.Children.Add(workspace); Content = root;
        viewport.ScrollChanged += (_, _) => QueueSync();
        viewport.PropertyChanged += (_, args) => { if (args.Property == ScrollViewer.ViewportProperty) ArrangePanels(); };
        PositionChanged += (_, _) => { QueueSync(); SchedulePlacementSave(); PositionUpdateCard(); };
        ScalingChanged += (_, _) => { QueueSync(); PositionUpdateCard(); };
        SizeChanged += (_, _) => { UpdateCollectCaption(); SchedulePlacementSave(); PositionUpdateCard(); ResizeAgentActivity(); };
        PropertyChanged += (_, args) =>
        {
            if (args.Property != WindowStateProperty && args.Property != IsVisibleProperty) return;
            if (WindowState != WindowState.Minimized) lastVisibleState = WindowState;
            if (WindowState == WindowState.Minimized || !IsVisible) CloseAgentActivity();
            wallpaper.SetRunning(IsVisible && WindowState != WindowState.Minimized);
            RefreshSurfaceMotion();
            ShowUpdateCardIfNeeded();
            SchedulePlacementSave();
            QueueSync();
        };
        LayoutUpdated += (_, _) => FlushSync();
        Session.StructureChanged += Refresh;
        Session.PanelChanged += RefreshPanel;
        Session.SaveRequested += QueueSave;
        Session.SelectionChanged += RefreshSelection; Session.LayoutInvalidated += InvalidateLayout;
        saveTimer.Tick += (_, _) => { saveTimer.Stop(); if (!closing) Session.SaveInBackground(); };
        Session.PropertyChanged += (_, args) => { if (args.PropertyName == nameof(WorkspaceSession.Status)) RefreshStatus(); };
        Session.Backend.Changed += BackendChanged;
        Session.AgentActivityChanged += QueueAttentionUpdate;
        Session.AgentStatusTransition += OnAgentStatusTransition;
        timer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(850) }; timer.Tick += (_, _) => Poll();
        Opened += OnOpened; Closing += OnClosing; Closed += (_, _) => OnClosed();
        KeyDown += OnKeyDown;
        Refresh();
    }
    private void UpdateCollectCaption()
    {
        if (updateButton.Content is StackPanel updateContent && updateContent.Children.OfType<TextBlock>().FirstOrDefault() is { } updateLabel)
            updateLabel.IsVisible = Bounds.Width >= 860;
        status.MaxWidth = Bounds.Width < 1000 ? 120 : 220;
        if (collect.Content is StackPanel row && row.Children.OfType<TextBlock>().LastOrDefault() is { } label)
            label.Text = Bounds.Width < 1000 ? L10n.Get("MainWindow.CollectWindows") : L10n.Get("MainWindow.CollectDesktopWindows");
    }
    private void OnOpened(object? sender, EventArgs args)
    {
        try
        {
            if (TryGetPlatformHandle() is { } platform) { Session.Backend.Initialize(platform.Handle); nativeReady = true; }
            Session.Backend.HoverEnabled = Session.Config.HoverScroll;
            if (OperatingSystem.IsWindows() && Session.Backend is WindowsWindowBackend)
            {
                UpdateShortcuts();
                UpdateAttentionCount();
            }
            if (Program.CrashTarget == 0) signals = new(async (signal, cancellation) =>
            {
                if (closing) return false;
                return await Dispatcher.UIThread.InvokeAsync(() => !closing && ReceiveDesktopAgentSignal(signal),
                    DispatcherPriority.Normal, cancellation);
            });
            StartDisplayTracking();
            ApplyAppearance(); UpdateCollectCaption(); Poll(); timer.Start(); QueueSync();
            InitializeUpdates();
            ConfigureWorkspaceMcp();
            if (Program.ProfileResetStatus is { } resetStatus) SetStatus(resetStatus);
            if (Program.CrashTarget != 0)
            {
                var candidate = Session.Backend.Enumerate().First(c => c.Handle == Program.CrashTarget && c.ProcessId == Program.CrashTargetPid);
                Session.Attach(candidate);
                Dispatcher.UIThread.Post(() => File.WriteAllText(Path.Combine(Program.CrashDirectory!, "ready.txt"), "ready"), DispatcherPriority.Background);
            }
            if (Program.IsSelfTest) _ = DesktopSelfTest.RunAsync(this);
            else if (Program.PerformanceReport is not null && OperatingSystem.IsWindows()) _ = DesktopPerformanceTest.RunAsync(this, Program.PerformanceReport);
            else if (Program.CrashTarget == 0 && !Program.ProfileResetFailed && (Session.Config.ReopenTerminal ||
                Session.Config.RestoreGroups && Session.Config.RecoveryShortcuts.Any(shortcut => shortcut.ReopenOnStartup) ||
                Session.Config.Projects.Any(project => project.RestoreOnStartup)))
                Dispatcher.UIThread.Post(() => _ = UserActionAsync(() => RestoreWorkAsync(startup: true)), DispatcherPriority.Background);
            if (OperatingSystem.IsWindows() && Program.IsUpdateRestart && nativeReady && signals is not null &&
                TryGetPlatformHandle()?.Handle is { } readyWindow && !LegacyUpdateProbe.MarkReady(readyWindow))
                Store.Log("Portable update readiness could not be published.");
        }
        catch (Exception exception)
        {
            SetStatus(exception.Message); Store.Log(exception.ToString());
            if (Program.IsSelfTest && sender is MainWindow) DesktopSelfTest.FailStartup(exception);
        }
    }
    private void OnClosing(object? sender, WindowClosingEventArgs args)
    {
        if (closing || DeferCloseForTaskCreation(args)) return;
        if (OperatingSystem.IsWindows() && Program.IsUpdateRestart && TryGetPlatformHandle()?.Handle is { } readyWindow)
            LegacyUpdateProbe.ClearReady(readyWindow);
        closing = true; EndPanelDrag(); timer.Stop(); saveTimer.Stop();
        HideUpdateCard();
        CloseAgentActivity();
        recoveryLifetime.Cancel();
        updateLifetime.Cancel();
        UpdateWakefulness();
        StopDisplayTracking();
        Session.Config.Maximized = lastVisibleState == WindowState.Maximized;
        if (WindowState == WindowState.Normal) { Session.Config.WindowWidth = (int)Width; Session.Config.WindowHeight = (int)Height; Session.Config.WindowX = Position.X; Session.Config.WindowY = Position.Y; }
        Session.Dispose();
        foreach (var view in workspaceWindows.Values.ToArray()) view.Close();
    }
    private void OnClosed()
    {
        Session.StructureChanged -= Refresh; Session.PanelChanged -= RefreshPanel; Session.SaveRequested -= QueueSave; Session.SelectionChanged -= RefreshSelection; Session.LayoutInvalidated -= InvalidateLayout; Session.Backend.Changed -= BackendChanged; wallpaper.Dispose();
        Session.AgentActivityChanged -= QueueAttentionUpdate;
        surfaceBrushes.Dispose();
        updateLifetime.Dispose();
        recoveryLifetime.Dispose();
        workspaceMcp?.Dispose();
        Session.AgentStatusTransition -= OnAgentStatusTransition;
        if (signals is not null) _ = signals.DisposeAsync();
    }
    private void QueueSave() { if (closing) return; saveTimer.Stop(); saveTimer.Start(); }
    private void Poll()
    {
        if (closing) return;
        PollHookTest();
        PollAgentOutbox();
        PollCloudAgents();
        UpdateWakefulness();
        if (DateTime.UtcNow >= nextInboxRefresh) QueueAttentionUpdate();
        PollUpdates();
        if (dialogDepth > 0) { UserAction(Session.PollRecoveryLaunches); Session.Backend.Maintain(); return; }
        if (presentationClosePending) UserAction(Refresh);
        UserAction(() => { Session.Poll(); RefreshStatus(); Session.Backend.Maintain(); });
        PollGitLabels();
        if (OperatingSystem.IsWindows()) PollTerminalHistory();
        if (status.IsVisible && DateTime.UtcNow > statusUntil) status.IsVisible = false;
    }
    internal void UserAction(Action action)
    {
        try { action(); } catch (Exception exception) { SetStatus(exception.Message); Store.Log(exception.ToString()); }
    }
    internal async Task UserActionAsync(Func<Task> action)
    {
        try { await action(); } catch (Exception exception) { SetStatus(exception.Message); Store.Log(exception.ToString()); }
    }
    private void SetStatus(string message) { Session.Status = message; RefreshStatus(); }
    private void RefreshStatus()
    {
        if (Session.Status == lastStatus) return;
        lastStatus = Session.Status; status.Text = lastStatus; status.Foreground = DockTheme.Muted; status.IsVisible = !string.IsNullOrEmpty(lastStatus);
        ToolTip.SetTip(status, lastStatus); statusUntil = DateTime.UtcNow.AddSeconds(12);
    }
    internal int RefreshCount { get; private set; }
    internal int LayoutCount { get; private set; }
    internal void TestRefresh() => Refresh();
    internal void TestWindowEvent(WindowSystemEvent change) => BackendChanged(change);
    internal DrawingRectangle TestViewportBounds => ScreenBounds(viewport);
    internal double TestToolbarHeight => toolbar.Bounds.Height;
    internal IReadOnlyList<PanelCard> TestCards => cards.Values.ToArray();
    private void Refresh()
    {
        if (closing) return; layoutFrameQueued = false; RefreshCount++;
        var workspaceChanged = lastWorkspace != Session.SelectedWorkspace;
        var switchingWorkspace = lastWorkspace.Length > 0 && workspaceChanged;
        if (workspaceChanged)
        {
            if (releaseNotesSelected)
            {
                releaseNotesSelected = false;
                if (releaseNotesPage is not null) releaseNotesPage.IsVisible = false;
                releaseNotesLabel?.Classes.Set("active", false);
            }
            if (lastWorkspace.Length > 0) offsets[lastWorkspace] = viewport.Offset;
            lastWorkspace = Session.SelectedWorkspace;
            viewport.Offset = offsets.GetValueOrDefault(lastWorkspace);
        }
        ApplyAppearance();
        RefreshTabs(); QueueAttentionUpdate();
        RefreshWorkspaceWindows();
        RefreshSurfaceMotion();
        var presented = workspaceWindows.ContainsKey(Session.SelectedWorkspace);
        var current = presented ? [] : Session.CurrentPanels.ToList();
        var currentIds = current.Select(panel => panel.Id).ToHashSet();
        var panels = Session.Panels.ToDictionary(panel => panel.Id);
        foreach (var (id, card) in cards.ToArray())
            if (!panels.TryGetValue(id, out var panel) || !ReferenceEquals(panel, card.Panel))
            { canvas.Children.Remove(card); cards.Remove(id); }
        foreach (var card in cards.Values)
        {
            card.IsVisible = currentIds.Contains(card.Panel.Id);
            if (card.IsVisible) card.RefreshTheme();
        }
        foreach (var panel in current)
            if (!cards.ContainsKey(panel.Id)) { var card = new PanelCard(panel, this); cards.Add(panel.Id, card); canvas.Children.Add(card); }
        if (cards.Count > 96)
            foreach (var (id, card) in cards.Where(pair => !pair.Value.IsVisible).Take(cards.Count - 96).ToArray())
            { canvas.Children.Remove(card); cards.Remove(id); }
        empty.IsVisible = !presented && current.Count == 0 && Session.Current.Layout != "custom";
        viewport.IsVisible = !presented && !empty.IsVisible;
        ShowPresentationNotice(presented);
        add.IsEnabled = Session.Backend.Available && current.Count < Session.Current.Capacity; collect.IsEnabled = Session.Backend.Available;
        magnet.Classes.Set("active", Session.Config.Magnet);
        var gridActive = Session.Current.Layout == "grid" && Session.FocusedPanel is null;
        grid.Classes.Set("active", gridActive);
        if (grid.Content is StackPanel gridRow && gridRow.Children.OfType<DockIcon>().FirstOrDefault() is { } gridGlyph) { gridGlyph.InkResource = gridActive ? "DockAccent" : null; gridGlyph.InvalidateVisual(); }
        grid.IsEnabled = current.Count > 0;
        ArrangePanels(); RefreshStatus(); QueueSync();
        // New attachments still need their initial native frame immediately. A tab
        // switch can use the layout already queued for the next render pass.
        if (IsVisible && !switchingWorkspace) { root.UpdateLayout(); FlushSync(); }
    }
    private void RefreshSelection()
    {
        foreach (var card in cards.Values) if (card.IsVisible) card.RefreshTheme();
    }
    private void InvalidateLayout(bool final)
    {
        if (closing) return;
        void Apply()
        {
            layoutFrameQueued = false;
            var active = Session.Current.Layout == "grid" && Session.FocusedPanel is null;
            grid.Classes.Set("active", active);
            if (grid.Content is StackPanel row && row.Children.OfType<DockIcon>().FirstOrDefault() is { } icon) { icon.InkResource = active ? "DockAccent" : null; icon.InvalidateVisual(); }
            ArrangePanels();
            foreach (var view in workspaceWindows.Values) view.Arrange();
            root.UpdateLayout(); FlushSync();
        }
        if (final) { Apply(); return; }
        if (layoutFrameQueued) return; layoutFrameQueued = true;
        RequestAnimationFrame(_ => { if (layoutFrameQueued && !closing) Apply(); });
    }
    private void RefreshPanel(RuntimePanel panel)
    {
        if (closing) return;
        cards.GetValueOrDefault(panel.Id)?.RefreshTheme();
        if (tabButtons.TryGetValue(panel.WorkspaceId, out var tab))
            tab.Count.Foreground = Session.Panels.Any(p => p.WorkspaceId == panel.WorkspaceId && p.Attention) ? DockTheme.Accent : DockTheme.Muted;
    }
    private void RefreshTabs()
    {
        var workspaces = Session.Config.Workspaces;
        var ids = workspaces.Select(tab => tab.Id).ToHashSet();
        foreach (var (id, tab) in tabButtons.ToArray())
            if (!ids.Contains(id)) { tabs.Children.Remove(tab.Button); tabButtons.Remove(id); offsets.Remove(id); }
        var counts = new Dictionary<string, (int Count, bool Attention)>();
        foreach (var panel in Session.Panels)
        {
            var before = counts.GetValueOrDefault(panel.WorkspaceId);
            counts[panel.WorkspaceId] = (before.Count + 1, before.Attention || panel.Attention);
        }
        foreach (var config in workspaces)
        {
            if (!tabButtons.TryGetValue(config.Id, out var controls))
            {
                var workspaceId = config.Id;
                WorkspaceConfig? FindTab() => Session.Config.Workspaces.FirstOrDefault(tab => tab.Id == workspaceId);
                var name = new TextBlock { MaxWidth = 150, TextTrimming = TextTrimming.CharacterEllipsis, VerticalAlignment = VerticalAlignment.Center };
                var count = new TextBlock { FontSize = 11, Margin = new(6, 0, 0, 0), VerticalAlignment = VerticalAlignment.Center };
                var row = new StackPanel { Orientation = Orientation.Horizontal }; row.Children.Add(name); row.Children.Add(count);
                var button = new Button { Content = row, Height = 26, MinHeight = 0 }; button.Classes.Add("dock"); button.Classes.Add("tab");
                button.Click += (_, _) => { if (FindTab() is { } tab) OpenWorkspace(tab); };
                button.AddHandler(Avalonia.Input.InputElement.PointerPressedEvent, (_, args) =>
                {
                    if (FindTab() is not { } tab) return;
                    if (args.GetCurrentPoint(button).Properties.IsRightButtonPressed) { ShowTabMenu(tab, button); args.Handled = true; return; }
                    if (!args.GetCurrentPoint(button).Properties.IsLeftButtonPressed) return;
                    if (args.ClickCount == 2) { draggedTab = null; tabDragStart = null; args.Pointer.Capture(null); _ = RenameWorkspaceAsync(tab); args.Handled = true; return; }
                    draggedTab = workspaceId; tabDragStart = args.GetPosition(this);
                }, Avalonia.Interactivity.RoutingStrategies.Tunnel, true);
                button.AddHandler(Avalonia.Input.InputElement.PointerReleasedEvent, (_, args) =>
                {
                    if (draggedTab is not null && tabDragStart is { } start && Math.Abs(args.GetPosition(this).X - start.X) + Math.Abs(args.GetPosition(this).Y - start.Y) > 10)
                    {
                        var source = Session.Config.Workspaces.FirstOrDefault(w => w.Id == draggedTab);
                        var destination = HitTab(args.GetPosition(this));
                        if (source is not null && destination is not null) Session.ReorderWorkspace(source, destination);
                        args.Pointer.Capture(null); args.Handled = true;
                    }
                    draggedTab = null; tabDragStart = null;
                }, Avalonia.Interactivity.RoutingStrategies.Tunnel, true);
                tabButtons.Add(workspaceId, controls = (button, name, count)); tabs.Children.Add(button);
            }
            controls.Name.Text = config.Name;
            var (quantity, attention) = counts.GetValueOrDefault(config.Id);
            controls.Count.Text = quantity > 0 ? quantity.ToString() : ""; controls.Count.Foreground = attention ? DockTheme.Accent : DockTheme.Muted;
            StyleTab(controls.Button, config.TabStyle, !releaseNotesSelected && config.Id == Session.SelectedWorkspace);
            ToolTip.SetTip(controls.Button, $"{config.Name} · {quantity} / {config.Capacity}");
        }
        for (var index = 0; index < workspaces.Count; index++)
        {
            var button = tabButtons[workspaces[index].Id].Button;
            if (tabs.Children[index] != button) { tabs.Children.Remove(button); tabs.Children.Insert(index, button); }
        }
        if (releaseNotesLabel is not null) StyleTab(releaseNotesLabel, null, releaseNotesSelected);
    }
    private void StyleTab(Button button, SurfaceStyle? local, bool selected)
    {
        var style = SurfaceStyle.Resolve(Session.Config.TabStyle, local);
        button.Classes.Set("active", selected);
        button.Classes.Set("custom-fill", style.HasFill);
        if (style.HasFill) button.Background = SurfaceFill(style, DockTheme.Raised);
        else button.ClearValue(Button.BackgroundProperty);
    }
    private void ApplyAppearance()
    {
        var theme = previewThemeId ?? Session.Config.ThemeId;
        if (lastTheme != theme)
        {
            DockTheme.Apply(theme); lastTheme = theme;
            surfaceBrushes.Reset();
            status.Foreground = DockTheme.Muted;
            foreach (var icon in this.GetVisualDescendants().OfType<DockIcon>()) icon.InvalidateVisual();
            foreach (var card in cards.Values) card.RefreshTheme();
        }
        var header = SurfaceStyle.Resolve(Session.Config.HeaderStyle, null);
        toolbar.Background = SurfaceFill(header, DockTheme.Surface, header.OpacityPercent());
        var requested = Session.Current.BackgroundMode == "transparent" ? "transparent" : DockTheme.IsGlass ? "glass"
            : SurfaceBrushes.IsTranslucent(header) ? "transparent" : "solid";
        if (Tag as string != requested)
        {
            Tag = requested;
            TransparencyLevelHint = requested == "glass" ? [WindowTransparencyLevel.AcrylicBlur, WindowTransparencyLevel.Blur, WindowTransparencyLevel.Transparent] : requested == "transparent" ? [WindowTransparencyLevel.Transparent] : [WindowTransparencyLevel.None];
        }
        TransparencyBackgroundFallback = DockTheme.Ground;
        wallpaper.Configure(Session.Current);
        if (releaseNotesPage is not null) releaseNotesPage.Background = DockTheme.Ground;
        if (wallpaper.Error is { } error) SetStatus(error);
        if (IsVisible) Session.Backend.SetAppearance(DockTheme.IsDark);
    }
    private void ArrangePanels()
    {
        if (arranging || closing) return; arranging = true; LayoutCount++;
        try
        {
            if (releaseNotesSelected)
            {
                empty.IsVisible = viewport.IsVisible = stackBar.IsVisible = false;
                ShowPresentationNotice(false);
                return;
            }
            presetSlotBounds = [];
            if (workspaceWindows.ContainsKey(Session.SelectedWorkspace))
            {
                ClearEmptyAreas();
                foreach (var grip in grips) grip.IsVisible = false;
                stackBar.IsVisible = false;
                return;
            }
            var panels = Session.CurrentPanels.ToList(); var width = Math.Max(1, (int)viewport.Viewport.Width); var height = Math.Max(1, (int)viewport.Viewport.Height);
            if (width < 10) { width = Math.Max(1, (int)workspace.Bounds.Width - 8); height = Math.Max(1, (int)workspace.Bounds.Height); }
            var custom = Session.FocusedPanel is null && Session.Current.Layout == "custom";
            viewport.HorizontalScrollBarVisibility = custom ? Avalonia.Controls.Primitives.ScrollBarVisibility.Auto : Avalonia.Controls.Primitives.ScrollBarVisibility.Disabled;
            empty.IsVisible = panels.Count == 0 && !custom;
            viewport.IsVisible = !empty.IsVisible;
            if (!custom) ClearEmptyAreas();
            if (custom)
            {
                stackBar.IsVisible = false;
                ArrangeCustomPanels(Session.Current, new(width, height));
                return;
            }
            var tab = Session.Current;
            var slotCount = panels.Count > 0 ? tab.LayoutSlotCount : 0;
            var plan = FlexibleLayout.Plan(slotCount, new DrawingSize(width, height), Session.Config.MinWidth, Session.Config.MinHeight, tab, 4);
            var stack = ShowStack(panels, plan.Extent.Height);
            if (Session.FocusedPanel is { } focused)
            {
                foreach (var panel in panels)
                {
                    var card = cards[panel.Id]; card.IsVisible = panel.Id == focused;
                    if (card.IsVisible) Place(card, new(4, 4, Math.Max(1, width - 8), Math.Max(1, height - 8)));
                }
                canvas.Height = height; foreach (var grip in grips) grip.IsVisible = false;
            }
            else if (stack)
            {
                ArrangeStack(panels, width, height);
                canvas.Height = height;
                foreach (var grip in grips) grip.IsVisible = false;
            }
            else
            {
                presetSlotBounds = plan.Tiles;
                foreach (var panel in panels)
                {
                    var card = cards[panel.Id]; card.IsVisible = true;
                    Place(card, plan.Tiles[panel.LayoutSlot]);
                }
                canvas.Height = Math.Max(height, plan.Extent.Height);
                ArrangeGrips(canvas, grips, plan.Dividers, Session, Session.Current);
            }
            canvas.Width = width;
        }
        finally { arranging = false; QueueSync(); }
    }
    private static void Place(Control control, DrawingRectangle bounds)
    { Canvas.SetLeft(control, bounds.X); Canvas.SetTop(control, bounds.Y); control.Width = bounds.Width; control.Height = bounds.Height; }
    private void QueueSync()
    {
        if (syncQueued || closing) return; syncQueued = true;
        Dispatcher.UIThread.Post(FlushSync, DispatcherPriority.Loaded);
    }
    private void FlushSync()
    {
        if (!syncQueued || closing || arranging) return;
        syncQueued = false; UserAction(Synchronize);
    }
    internal static DrawingRectangle ScreenBounds(Control control)
    {
        var start = control.PointToScreen(default); var end = control.PointToScreen(new(control.Bounds.Width, control.Bounds.Height));
        return new(start.X, start.Y, Math.Max(0, end.X - start.X), Math.Max(0, end.Y - start.Y));
    }
    private void Synchronize()
    {
        if (!nativeReady || TryGetPlatformHandle() is not { } platform) return;
        var visible = IsVisible && WindowState != WindowState.Minimized;
        List<WindowPlacement> placements = []; List<NativeHoverArea> areas = [];
        var origin = this.PointToScreen(default); var scale = RenderScaling;
        DrawingRectangle BoundsOnScreen(Control control)
        {
            var start = control.TranslatePoint(default, this) ?? default;
            var end = control.TranslatePoint(new(control.Bounds.Width, control.Bounds.Height), this) ?? start;
            var a = PixelPoint.FromPoint(start, scale); var b = PixelPoint.FromPoint(end, scale);
            return new(origin.X + a.X, origin.Y + a.Y, Math.Max(0, b.X - a.X), Math.Max(0, b.Y - a.Y));
        }
        var viewportBounds = BoundsOnScreen(viewport);
        foreach (var panel in visible && viewport.IsVisible ? Session.CurrentPanels : [])
        {
            if (panel.Record.Linked) continue;
            if (!cards.TryGetValue(panel.Id, out var card) || !card.IsVisible || card.Slot.Bounds.Width <= 0) continue;
            var bounds = BoundsOnScreen(card.Slot); var clip = DrawingRectangle.Intersect(bounds, viewportBounds); if (clip.Width <= 0 || clip.Height <= 0) continue;
            placements.Add(new(panel.Record, bounds, clip, BoundsOnScreen(card), (int)Math.Round(7 * RenderScaling), Opacity: WindowOpacity(panel)));
            areas.Add(new(panel.Record.Handle, panel.Record.Handle, clip, true));
        }
        if (visible)
        {
            if (viewport.IsVisible) areas.Add(new(platform.Handle, platform.Handle, viewportBounds, false));
            areas.Add(new(platform.Handle, platform.Handle, BoundsOnScreen(tabScroll), false));
        }
        foreach (var view in workspaceWindows.Values) view.AppendPlacements(placements, areas);
        Session.Backend.Synchronize(new(platform.Handle, visible), placements);
        CompletePanelActivation(placements, visible || workspaceWindows.Count > 0);
        Session.Backend.UpdateHoverTargets(areas);
    }
    internal void ToggleFocus(RuntimePanel panel)
    {
        if (workspaceWindows.TryGetValue(panel.WorkspaceId, out var view)) { view.ToggleZoom(panel); return; }
        Session.FocusedPanel = Session.FocusedPanel == panel.Id ? null : panel.Id;
        if (Session.FocusedPanel is not null) viewport.Offset = default;
    }
    private WorkspaceConfig? HitTab(Point point)
    {
        var screen = this.PointToScreen(point);
        return Session.Config.Workspaces.FirstOrDefault(w => tabButtons.TryGetValue(w.Id, out var tab) && ScreenBounds(tab.Button).Contains(screen.X, screen.Y));
    }
    internal void ShowDropTarget(Point? point)
    {
        var target = point is { } p ? HitTab(p)?.Id : null;
        foreach (var (id, tab) in tabButtons)
        {
            if (id == target) { tab.Button.BorderThickness = new(1); tab.Button.BorderBrush = DockTheme.Accent; }
            else { tab.Button.ClearValue(Button.BorderThicknessProperty); tab.Button.ClearValue(Button.BorderBrushProperty); }
        }
    }
    internal void DropPanel(RuntimePanel panel, Point point)
    {
        var target = FindDropDestination(panel, point);
        if (target.Tab is { } workspace) Session.Move(Session.ActionPanels(panel), workspace);
        else if (target.Card is { } card) Session.SwapPanels(panel, card.Panel);
        else if (target.Area is { } area) Session.MovePanelToArea(panel, area);
        else if (target.Slot is { } slot) Session.MovePanelToSlot(panel, slot);
    }
    private void BackendChanged(WindowSystemEvent change) => Dispatcher.UIThread.Post(() =>
    {
        if (closing || dialogDepth > 0) return;
        UserAction(() =>
        {
            if (change.Kind == "hotkey") RunHotkey(change.Command, change.Handle);
            else if (change.Kind == "foreground")
            {
                var panel = Session.Panels.FirstOrDefault(p => p.Record.Handle == change.Handle);
                // Native activation events can arrive after a menu/dialog or for a hidden owner.
                // Only an explicit user navigation command is allowed to choose another workspace.
                if (panel is not null && (workspaceWindows.ContainsKey(panel.WorkspaceId) ||
                    panel.WorkspaceId == Session.SelectedWorkspace && cards.TryGetValue(panel.Id, out var card) && card.IsVisible))
                {
                    Session.RememberActivation(panel);
                    if (panel.AgentStatus is not ("waiting" or "error")) panel.Attention = false;
                    RefreshPanel(panel);
                    if (!panel.Record.Linked && !workspaceWindows.ContainsKey(panel.WorkspaceId) &&
                        OperatingSystem.IsWindows() && Native.GetForegroundWindow() == panel.Record.Hwnd) RaiseUpdateCard();
                }
            }
            else if (change.Kind == "attention")
            {
                var panel = Session.Panels.FirstOrDefault(p => p.Record.Handle == change.Handle);
                if (panel is not null) { panel.Attention = true; RefreshPanel(panel); }
            }
            else if (change.Kind == "agent-tray") UserAction(ToggleAgentActivity);
            else if (change.Kind == "title")
            {
                var panel = Session.Panels.FirstOrDefault(p => p.Record.Handle == change.Handle);
                if (panel is not null && Session.Backend.IsAlive(panel.Record)) panel.Title = Session.Backend.Title(panel.Record);
            }
            else if (change.Kind == "destroy") Poll();
            else if (change.Kind == "move-end" && Session.Config.Magnet && OperatingSystem.IsWindows() && Native.GetCursorPos(out var cursor) && ScreenBounds(workspace).Contains(cursor.X, cursor.Y))
            {
                var candidate = Session.DesktopWindows().FirstOrDefault(c => c.Handle == change.Handle);
                if (candidate is not null)
                {
                    var decision = RuleEngine.Evaluate(Session.Config.Rules, candidate);
                    if (!decision.Excluded) Session.Attach(candidate, link: decision.Rule?.Link == true);
                }
            }
        });
    });
    private void RunHotkey(int id, long foreground)
    {
        if (id is >= 101 and <= 109)
        {
            var index = id - 101;
            if (index < Session.Config.Workspaces.Count) OpenWorkspace(Session.Config.Workspaces[index]);
        }
        else switch (id)
        {
            case 120: if (Session.ActivePanel(Session.Current) is { } focused) { RestoreHost(); ToggleFocus(focused); } break;
            case 121: RestoreHost(); _ = AddWindowsAsync(); break;
            case 122: WindowState = WindowState.Minimized; break;
            case 123: RestoreHost(); break;
            case 124: RestoreHost(); _ = SearchAsync(); break;
            case 125: Session.Undo(); break;
            case 126: ToggleHost(); break;
            case 127: if (Session.PreviousPanel() is { } previous) ActivatePanel(previous); break;
            case 128: NextAgent(); break;
            case DockShortcuts.CaptureForeground: _ = UserActionAsync(() => CaptureForegroundAsync(foreground)); break;
        }
    }
    private void OnKeyDown(object? sender, KeyEventArgs args)
    {
        if (dialogDepth > 0) return;
        if (args.Key == Key.Escape && agentActivityPopup is { IsOpen: true })
        {
            CloseAgentActivity(focusBell: true);
            args.Handled = true;
            return;
        }
        if (args.Key == Key.Escape && dragPreview is not null) { EndPanelDrag(); args.Handled = true; return; }
        var control = args.KeyModifiers.HasFlag(KeyModifiers.Control);
        if (control && args.Key == Key.N) { _ = NewWorkspaceAsync(); args.Handled = true; }
        else if (control && args.Key == Key.K) { _ = SearchAsync(); args.Handled = true; }
        else if (control && args.Key == Key.Z) { Session.Undo(); args.Handled = true; }
        else if (control && args.Key == Key.A) { Session.SelectAll(true); args.Handled = true; }
        else if (args.Key == Key.Escape && Session.FocusedPanel is not null) { Session.FocusedPanel = null; args.Handled = true; }
    }
}
