using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Layout;
using Avalonia.Media;

namespace WindowDock;

internal sealed class ProfileResetWindow : EditorWindow
{
    internal ProfileResetOptions Result { get; private set; }

    internal ProfileResetWindow(string profilePath)
        : base(L10n.Get("ProfileReset.Title"), 630, 640, L10n.Get("ProfileReset.Apply"))
    {
        AcceptButton.IsDefault = false;
        Body.Spacing = 8;

        var path = DockControls.Note(profilePath);
        path.TextTrimming = TextTrimming.CharacterEllipsis;
        path.TextWrapping = TextWrapping.NoWrap;
        ToolTip.SetTip(path, profilePath);
        Body.Children.Add(new StackPanel
        {
            Spacing = 4,
            Children = { new TextBlock { Text = L10n.Get("ProfileReset.ActiveProfile"), FontWeight = FontWeight.Medium }, path }
        });
        Note(L10n.Get("ProfileReset.Scope"));

        var options = new List<(ProfileResetOptions Option, CheckBox Row)>();
        var count = DockControls.Note("");
        count.VerticalAlignment = VerticalAlignment.Center;
        var selectAll = DockControls.Button(L10n.Get("ProfileReset.SelectAll"), "check", () => SetAll(true));
        var clear = DockControls.Button(L10n.Get("MainWindowCommands.ClearSelection"), "", () => SetAll(false));
        selectAll.Classes.Add("secondary");
        clear.Classes.Add("secondary");
        Body.Children.Add(new WrapPanel { ItemSpacing = 8, LineSpacing = 4, Children = { selectAll, clear, count } });
        var fullReset = DockControls.Note(L10n.Get("ProfileReset.FullReset"));
        Body.Children.Add(fullReset);

        AddGroup("Windows", ProfileResetOptions.Layout, ProfileResetOptions.Startup, ProfileResetOptions.PendingWindows,
            ProfileResetOptions.SavedWindows, ProfileResetOptions.Projects, ProfileResetOptions.Rules);
        AddGroup("Settings", ProfileResetOptions.Appearance, ProfileResetOptions.Preferences);
        AddGroup("History", ProfileResetOptions.AgentData, ProfileResetOptions.TerminalHistory, ProfileResetOptions.Snapshots,
            ProfileResetOptions.Diagnostics);
        foreach (var (_, row) in options)
            row.IsCheckedChanged += (_, _) => RefreshSelection();
        RefreshSelection();

        Commit = () =>
        {
            var selection = ProfileResetOptions.None;
            foreach (var (option, row) in options)
                if (row.IsChecked == true) selection |= option;
            if (selection == ProfileResetOptions.None) throw new InvalidOperationException(L10n.Get("ProfileReset.ChooseCategory"));
            Result = selection;
        };

        void SetAll(bool selected)
        {
            foreach (var (_, row) in options) row.IsChecked = selected;
        }

        void RefreshSelection()
        {
            var selected = options.Count(option => option.Row.IsChecked == true);
            count.Text = L10n.Format("ProfileReset.SelectedCount", selected, options.Count);
            AcceptButton.IsEnabled = clear.IsEnabled = selected > 0;
            selectAll.IsEnabled = selected < options.Count;
            fullReset.IsVisible = selected == options.Count;
        }

        void AddGroup(string key, params ProfileResetOptions[] choices)
        {
            var list = new StackPanel();
            list.Children.Add(new TextBlock
            {
                Text = L10n.Get("ProfileReset.Group." + key), FontWeight = FontWeight.SemiBold, Margin = new(0, 4)
            });
            foreach (var option in choices)
            {
                var name = L10n.Get($"ProfileReset.{option}");
                var description = L10n.Get($"ProfileReset.{option}.Detail");
                var row = Check(name, false);
                row.MinHeight = 40;
                row.HorizontalContentAlignment = HorizontalAlignment.Stretch;
                row.Content = new StackPanel
                {
                    Spacing = 2,
                    Children =
                    {
                        new TextBlock { Text = name, TextWrapping = TextWrapping.Wrap },
                        DockControls.Note(description)
                    }
                };
                AutomationProperties.SetHelpText(row, description);
                options.Add((option, row));
                list.Children.Add(row);
            }
            Body.Children.Add(list);
        }
    }
}
