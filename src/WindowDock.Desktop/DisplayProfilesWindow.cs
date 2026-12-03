using Avalonia.Controls;

namespace WindowDock;

internal sealed class DisplayProfilesWindow : EditorWindow
{
    internal IReadOnlyDictionary<string, string> Names { get; private set; } = new Dictionary<string, string>();

    internal DisplayProfilesWindow(IReadOnlyList<DisplayLayoutProfile> profiles, string? activeTopology)
        : base(L10n.Get("DisplayProfiles.Title"), 625, 385)
    {
        Note(L10n.Get("DisplayProfiles.Help"));
        var drafts = profiles.ToDictionary(profile => profile.Topology, profile => profile.Name);
        var field = Input("");
        field.MaxLength = 48;
        var list = new ListBox
        {
            Height = 142, ItemsSource = profiles,
            ItemTemplate = Rows.Template<DisplayLayoutProfile>(profile => Rows.Line(
                drafts[profile.Topology], L10n.Format(
                    profile.Topology == activeTopology ? "DisplayProfiles.Active" : "DisplayProfiles.Inactive",
                    profile.MonitorCount)))
        };
        DisplayLayoutProfile? selected = null;
        list.SelectionChanged += (_, _) =>
        {
            StoreName();
            selected = list.SelectedItem as DisplayLayoutProfile;
            field.IsEnabled = selected is not null;
            field.Text = selected is null ? "" : drafts[selected.Topology];
        };
        list.SelectedItem = profiles.FirstOrDefault(profile => profile.Topology == activeTopology) ?? profiles.FirstOrDefault();
        field.IsEnabled = AcceptButton.IsEnabled = selected is not null;
        Body.Children.Add(list);
        Field(L10n.Get("EditorWindow.Name"), field);
        Commit = () =>
        {
            StoreName();
            if (drafts.Values.Any(string.IsNullOrWhiteSpace))
                throw new InvalidOperationException(L10n.Get("DisplayProfiles.EmptyName"));
            Names = drafts;
        };

        void StoreName()
        {
            if (selected is not null) drafts[selected.Topology] = field.Text?.Trim() ?? "";
        }
    }
}
