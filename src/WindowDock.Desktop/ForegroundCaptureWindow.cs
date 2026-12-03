using Avalonia.Controls;

namespace WindowDock;

internal static class CaptureMode
{
    internal static string Label(bool link) => L10n.Get(link ? "ForegroundCapture.Link" : "ForegroundCapture.Dock");
    internal static Choice<bool>[] Options() => [new(false, Label(false)), new(true, Label(true))];
}

internal sealed class ForegroundCaptureWindow : EditorWindow
{
    internal WorkspaceConfig? Tab { get; private set; }
    internal bool Link { get; private set; }

    internal ForegroundCaptureWindow(WindowCandidate window, IReadOnlyList<ForegroundCaptureTarget> targets,
        string preferred, string active, bool link)
        : base(L10n.Get("ForegroundCapture.Title"), 625, 360, L10n.Get("ForegroundCapture.Add"))
    {
        Body.Children.Add(Rows.Line(window.Title, Rows.WindowDetail(window)));
        var initial = targets.FirstOrDefault(target => target.Tab.Id == preferred) ??
            targets.FirstOrDefault(target => target.Tab.Id == active) ?? targets.FirstOrDefault();
        var tab = Choices(targets.Select(target => new Choice<ForegroundCaptureTarget>(target, TargetLabel(target))),
            target => target == initial);
        Field(L10n.Get("Models.Tab"), tab);
        var mode = Choices(CaptureMode.Options(), value => value == link);
        Field(L10n.Get("ForegroundCapture.Mode"), mode);
        AcceptButton.IsEnabled = initial is not null;
        Commit = () =>
        {
            Tab = Value<ForegroundCaptureTarget>(tab).Tab;
            Link = Value<bool>(mode);
        };
        Opened += (_, _) => tab.Focus();
    }

    private static string TargetLabel(ForegroundCaptureTarget target) => target.Tab.Layout == "custom"
        ? L10n.Format("ForegroundCapture.FirstArea", target.Tab.Name)
        : L10n.Format("ForegroundCapture.Slot", target.Tab.Name, target.Slot + 1);
}
