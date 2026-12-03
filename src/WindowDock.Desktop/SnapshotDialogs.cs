using System.Globalization;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Platform.Storage;
using DrawingRectangle = System.Drawing.Rectangle;
using DrawingSize = System.Drawing.Size;

namespace WindowDock;

internal sealed class SnapshotLibraryWindow : EditorWindow
{
    internal WorkspaceSnapshot? Selected { get; private set; }
    internal string? TabId { get; private set; }

    internal SnapshotLibraryWindow(MainWindow host, IReadOnlyList<WorkspaceSnapshot> snapshots)
        : base(L10n.Get("Snapshots.Open"), 690, 530, L10n.Get("BasicDialogs.Close"))
    {
        if (snapshots.Count == 0) { Note(L10n.Get("Snapshots.Empty")); return; }
        var list = new ListBox
        {
            Height = 278, ItemsSource = snapshots,
            ItemTemplate = Rows.Template<WorkspaceSnapshot>(snapshot => Rows.Line(snapshot.Name,
                DateLabel(snapshot) + " · " + L10n.Format("Snapshots.TabWindowCounts", snapshot.Tabs.Count, snapshot.Panels.Count)))
        };
        var preview = DockControls.Button(L10n.Get("Snapshots.Preview"), "search", () => _ = host.UserActionAsync(PreviewAsync), true);
        preview.HorizontalAlignment = HorizontalAlignment.Right;
        Body.Children.Add(list);
        Body.Children.Add(preview);
        list.SelectedIndex = 0;
        list.SelectionChanged += (_, _) => preview.IsEnabled = list.SelectedItem is WorkspaceSnapshot;
        list.DoubleTapped += (_, _) => _ = host.UserActionAsync(PreviewAsync);

        async Task PreviewAsync()
        {
            if (list.SelectedItem is not WorkspaceSnapshot snapshot) return;
            var dialog = new SnapshotPreviewWindow(snapshot, host.Session.CompareWorkspaceSnapshot(snapshot));
            if (!await host.ShowEditorAsync(dialog, this)) return;
            Selected = snapshot;
            TabId = dialog.TabId;
            MarkAccepted();
        }
    }

    internal static string DateLabel(WorkspaceSnapshot snapshot) =>
        new DateTime(snapshot.CreatedUtc, DateTimeKind.Utc).ToLocalTime().ToString("g", CultureInfo.CurrentCulture);
}

internal sealed class SnapshotPreviewWindow : EditorWindow
{
    internal string? TabId { get; private set; }

    internal SnapshotPreviewWindow(WorkspaceSnapshot snapshot, IReadOnlyList<SnapshotTabDiff> changes)
        : base(snapshot.Name, 690, 530, L10n.Get("Snapshots.Restore"))
    {
        Note(SnapshotLibraryWindow.DateLabel(snapshot));
        var choices = new[] { new Choice<string>("", L10n.Get("Snapshots.AllTabs")) }
            .Concat(snapshot.Tabs.Select(tab => new Choice<string>(tab.Id, tab.Name)));
        var scope = Choices(choices, id => id.Length == 0);
        Field(L10n.Get("Snapshots.RestoreScope"), scope);
        var tabs = new ListBox
        {
            Height = 135,
            ItemTemplate = Rows.Template<SnapshotTabDiff>(change => Rows.Line(change.Title,
                L10n.Get("Snapshots.Change." + change.State) + " · " + Layout(change.Before) + " → " + Layout(change.After)))
        };
        var comparison = new Grid { ColumnDefinitions = new("*,*"), ColumnSpacing = 16 };
        var current = new StackPanel { Spacing = 5 };
        var saved = new StackPanel { Spacing = 5 };
        comparison.Children.Add(current);
        Grid.SetColumn(saved, 1);
        comparison.Children.Add(saved);
        Note(L10n.Get("Snapshots.RestoreHelp"));
        Body.Children.Add(tabs);
        Body.Children.Add(comparison);

        tabs.SelectionChanged += (_, _) =>
        {
            var change = tabs.SelectedItem as SnapshotTabDiff;
            ShowVersion(current, L10n.Get("Snapshots.Current"), change?.Before, change?.CurrentPanels ?? [], change?.CurrentRules ?? []);
            ShowVersion(saved, L10n.Get("Snapshots.Snapshot"), change?.After, change?.SavedPanels ?? [], change?.SavedRules ?? []);
        };
        scope.SelectionChanged += (_, _) => UpdateScope();
        UpdateScope();
        Commit = () => TabId = Value<string>(scope) is { Length: > 0 } id ? id : null;

        void UpdateScope()
        {
            var id = Value<string>(scope);
            tabs.ItemsSource = id.Length == 0 ? changes : changes.Where(change => change.After?.Id == id).ToArray();
            tabs.SelectedIndex = 0;
        }
    }

    private static void ShowVersion(StackPanel list, string label, WorkspaceConfig? tab, IReadOnlyList<SavedPanel> panels,
        IReadOnlyList<WindowRule> rules)
    {
        list.Children.Clear();
        list.Children.Add(new TextBlock { Text = tab is null ? label : label + " · " + tab.Name, FontWeight = FontWeight.Medium, TextWrapping = TextWrapping.Wrap });
        if (tab is not null) list.Children.Add(new SnapshotLayoutPreview(tab, panels));
        if (rules.Count > 0) list.Children.Add(DockControls.Note(string.Join(" · ", rules.Select(rule => rule.Name))));
        if (panels.Count == 0) list.Children.Add(DockControls.Note(L10n.Get("Snapshots.NoWindows")));
        foreach (var panel in panels)
        {
            var caption = WorkspaceSession.SnapshotCaption(panel);
            var line = new TextBlock { Text = $"{panel.Order + 1}. {caption}", TextTrimming = TextTrimming.CharacterEllipsis };
            ToolTip.SetTip(line, caption);
            list.Children.Add(line);
        }
    }

    internal static string Layout(WorkspaceConfig? tab) => tab?.Layout switch
    {
        "grid" => L10n.Get("MainWindowCommands.Grid"), "master" => L10n.Get("MainWindowCommands.MainWindowOnTheLeft"),
        "dual" => L10n.Get("MainWindowCommands.TwoMainWindowsOnTop"), "stack" => L10n.Get("Workflow.Stack"),
        "adaptive" => L10n.Get("Workflow.Adaptive"), "custom" => L10n.Get("CustomLayout.Custom"), _ => "—"
    };
}

internal sealed class SnapshotLayoutPreview : Control
{
    private readonly DrawingSize extent;
    private readonly (DrawingRectangle Rectangle, bool Occupied)[] tiles;

    internal SnapshotLayoutPreview(WorkspaceConfig tab, IReadOnlyList<SavedPanel> panels)
    {
        Height = 96;
        IsHitTestVisible = false;
        var viewport = new DrawingSize(960, 600);
        if (tab.Layout == "custom" && tab.CustomLayout is { } split)
        {
            var plan = CustomLayout.Plan(split, viewport, 96, 60, 14);
            extent = plan.Extent;
            tiles = plan.Slots.Select(pair => (pair.Value, pair.Key.PanelId is not null)).ToArray();
        }
        else
        {
            var occupied = panels.Select(panel => panel.Order).ToHashSet();
            var slots = Math.Clamp(Math.Max(tab.LayoutSlotCount, occupied.DefaultIfEmpty(-1).Max() + 1), 0, WorkspaceConfig.MaxCapacity);
            var plan = FlexibleLayout.Plan(slots, viewport, 96, 60, tab, 14);
            extent = plan.Extent.IsEmpty ? viewport : plan.Extent;
            tiles = plan.Tiles.Select((rect, index) => (rect, occupied.Contains(index))).ToArray();
        }
    }

    public override void Render(DrawingContext context)
    {
        var scale = Math.Min(Bounds.Width / extent.Width, Bounds.Height / extent.Height);
        if (scale <= 0) return;
        var border = new Pen(DockTheme.Border);
        var occupied = DockTheme.Resource("DockSelection");
        context.DrawRectangle(DockTheme.Ground, border, new Rect(0, 0, extent.Width * scale, extent.Height * scale), 5, 5);
        foreach (var (rect, hasPanel) in tiles)
            context.DrawRectangle(hasPanel ? occupied : DockTheme.Surface, null,
                new Rect(rect.X * scale, rect.Y * scale, rect.Width * scale, rect.Height * scale), 2, 2);
    }
}

internal sealed class TemplateImportWindow : EditorWindow
{
    internal WorkspaceTemplateImport? Result { get; private set; }

    internal TemplateImportWindow(WorkspaceTemplate template, IReadOnlyList<Choice<string>> displays)
        : base(L10n.Get("Snapshots.ImportTemplate"), 730, 580, L10n.Get("Snapshots.Import"))
    {
        Note(L10n.Get("Snapshots.ImportHelp"));
        var preview = template.Tabs.Select(tab => new PreviewRow(tab.Name, SnapshotPreviewWindow.Layout(tab)))
            .Concat(template.Rules.Select(rule => new PreviewRow(rule.Name, RuleDetail(rule)))).ToArray();
        Body.Children.Add(new ListBox
        {
            Height = Math.Min(156, 50 * preview.Length + 4), ItemsSource = preview,
            ItemTemplate = Rows.Template<PreviewRow>(row => Rows.Line(row.Name, row.Detail))
        });
        var displayChoices = new[] { new Choice<string>("", L10n.Get("Snapshots.MainWindow")) }.Concat(displays).ToArray();
        var values = new Dictionary<string, Func<string>>();
        var bindings = WorkspaceTemplates.Bindings(template);
        if (bindings.Count > 0) Note(L10n.Get("Snapshots.MappingHelp"));
        foreach (var binding in bindings)
        {
            var kind = L10n.Get("Snapshots.Binding." + binding.Kind);
            var label = kind + " · " + string.Join(", ", binding.UsedBy);
            if (binding.Kind == TemplateBindingKind.Display)
            {
                var options = Choices(displayChoices, value => value.Length == 0);
                Field(label, options);
                values.Add(binding.Id, () => Value<string>(options));
            }
            else
            {
                var input = Input("");
                input.MaxLength = 2048;
                var picker = binding.Kind == TemplateBindingKind.Directory ? FolderInput(input) : FileInput(input, binding.Kind);
                Field(label, picker);
                Avalonia.Automation.AutomationProperties.SetName(input, label);
                values.Add(binding.Id, () => input.Text ?? "");
            }
        }
        var enable = Check(L10n.Get("Snapshots.EnableRules"), false);
        if (template.Rules.Count > 0) Body.Children.Add(enable);
        Commit = () => Result = WorkspaceTemplates.Map(template,
            values.ToDictionary(pair => pair.Key, pair => pair.Value()), displays.Select(display => display.Value).ToHashSet(), enable.IsChecked == true);
    }

    private Control FileInput(TextBox input, TemplateBindingKind kind)
    {
        var label = L10n.Get("Snapshots.Binding." + kind);
        var browse = DockControls.Button(L10n.Get("BackgroundWindow.Browse"), "");
        browse.Classes.Add("secondary");
        browse.Click += async (_, _) =>
        {
            try
            {
                var files = await PresentationHost.StorageProvider.OpenFilePickerAsync(new()
                {
                    Title = label, AllowMultiple = false,
                    FileTypeFilter = [new(label) { Patterns = kind == TemplateBindingKind.Image ? ["*.png", "*.jpg", "*.jpeg", "*.gif", "*.webp", "*.bmp"] : ["*.exe"] }]
                });
                if (files.FirstOrDefault() is { } file)
                    using (file) input.Text = file.TryGetLocalPath() ?? throw new IOException(L10n.Get("Snapshots.LocalFileRequired"));
            }
            catch (Exception exception) { Error.Text = exception.Message; Error.IsVisible = true; }
        };
        var row = new Grid { ColumnDefinitions = new("*,Auto"), ColumnSpacing = 8 };
        row.Children.Add(input);
        Grid.SetColumn(browse, 1);
        row.Children.Add(browse);
        return row;
    }

    private static string RuleDetail(WindowRule rule) => string.Join(" · ", new[]
    {
        L10n.Get(rule.Exclude ? "Snapshots.Exclusion" : "Snapshots.CaptureRule"), rule.ProcessPattern, rule.TitlePattern
    }.Where(part => !string.IsNullOrWhiteSpace(part)));

    private sealed record PreviewRow(string Name, string Detail);
}
