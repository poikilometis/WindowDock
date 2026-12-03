namespace WindowDock;

internal sealed partial class MainWindow
{
    private async Task CaptureForegroundAsync(long handle)
    {
        var candidate = FindCandidate();
        if (candidate is null)
        {
            RestoreHost();
            SetStatus(L10n.Get("ForegroundCapture.Unavailable"));
            return;
        }

        var decision = RuleEngine.Evaluate(Session.Config.Rules, candidate);
        RestoreHost();
        if (decision.Excluded)
        {
            SetStatus(L10n.Format("ForegroundCapture.Excluded", decision.Rule.Name));
            return;
        }
        var targets = Session.ForegroundCaptureTargets();
        if (targets.Count == 0)
        {
            SetStatus(L10n.Get("ForegroundCapture.NoSpace"));
            return;
        }

        var editor = new ForegroundCaptureWindow(candidate, targets, decision.Rule?.WorkspaceId ?? Session.SelectedWorkspace,
            Session.SelectedWorkspace, decision.Rule?.Link == true);
        if (!await ShowEditorAsync(editor) || editor.Tab is not { } target || closing) return;
        if (FindCandidate() is not { } live || !WorkspaceSession.SameCaptureWindow(candidate, live))
        {
            SetStatus(L10n.Get("ForegroundCapture.Unavailable"));
            return;
        }
        if (!Session.ForegroundCaptureTargets().Any(option => option.Tab == target))
        {
            SetStatus(L10n.Get("ForegroundCapture.NoSpace"));
            return;
        }

        var panel = Session.Attach(live, target, link: editor.Link);
        ActivatePanel(panel);
        SetStatus(L10n.Format("ForegroundCapture.Captured", panel.Caption, target.Name));

        WindowCandidate? FindCandidate() => handle == 0 ? null : Session.DesktopWindows()
            .FirstOrDefault(window => window.Handle == (nint)handle);
    }
}
