namespace WindowDock;

internal sealed partial class MainWindow
{
    private async Task ResetProfileAsync()
    {
        if (restoringWork || installingUpdate || creatingWorkspaceTask)
        {
            SetStatus(L10n.Get("ProfileReset.Busy"));
            return;
        }
        var editor = new ProfileResetWindow(Store.DirectoryPath);
        if (!await ShowEditorAsync(editor) || editor.Result == ProfileResetOptions.None || closing) return;
        if (restoringWork || installingUpdate || creatingWorkspaceTask)
        {
            SetStatus(L10n.Get("ProfileReset.Busy"));
            return;
        }

        Session.FlushForProfileReset();
        ProfileResetStore.Queue(editor.Result, Session.Pending.Select(panel => panel.Id).ToHashSet());
        Program.RestartForProfileReset = true;
        try { Close(); }
        finally
        {
            if (!closing)
            {
                Program.RestartForProfileReset = false;
                ProfileResetStore.Cancel();
            }
        }
    }
}
