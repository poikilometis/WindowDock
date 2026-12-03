namespace WindowDock;

internal sealed partial class MainWindow
{
    private long nextGitRefresh;
    private bool loadingGitLabels;

    private void PollGitLabels()
    {
        if (loadingGitLabels || Environment.TickCount64 < nextGitRefresh || WindowState == Avalonia.Controls.WindowState.Minimized)
            return;
        var folders = Session.Panels.Select(Session.GitFolder).OfType<string>().Distinct().ToArray();
        if (folders.Length == 0) { nextGitRefresh = Environment.TickCount64 + 2_000; return; }
        _ = UserActionAsync(async () =>
        {
            loadingGitLabels = true;
            try
            {
                await Task.WhenAll(folders.Select(folder => Session.Git.FindAsync(folder)));
                if (closing) return;
                foreach (var panel in Session.Panels)
                {
                    if (cards.TryGetValue(panel.Id, out var card)) card.RefreshGit();
                    if (workspaceWindows.TryGetValue(panel.WorkspaceId, out var workspace)) workspace.CardFor(panel)?.RefreshGit();
                }
            }
            finally
            {
                nextGitRefresh = Environment.TickCount64 + 8_000;
                loadingGitLabels = false;
            }
        });
    }
}
