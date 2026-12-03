using System.Text.Json;
using System.Diagnostics;
using Avalonia.Controls;
using Avalonia.Threading;

namespace WindowDock;

internal sealed partial class MainWindow
{
    private WorkspaceMcpPipe? workspaceMcp;
    private CloudAgentResult cloudAgents = new([], []);
    private bool fetchingCloudAgents;
    private long nextCloudRefresh;

    private MenuItem AgentServicesMenu() => Group(L10n.Get("AgentServices.Title"),
    [
        AsyncItem(L10n.Get("CloudAgents.Title"), () => CloudAgentsAsync()),
        AsyncItem(L10n.Get("AgentServices.Summary"), ProjectSummaryAsync),
        AsyncItem(L10n.Get("AgentServices.Mcp"), ConfigureMcpAsync)
    ]);

    private async Task CloudAgentsAsync(string? selectedId = null)
    {
        var dialog = new CloudAgentsWindow(this, cloudAgents, selectedId);
        if (!await ShowEditorAsync(dialog)) return;
        var config = Session.Config;
        if (dialog.Latest is { } refreshed) cloudAgents = refreshed;
        else if (config.CloudCopilotRepositories != dialog.Repositories || config.TrackClaudeCloud != dialog.Claude)
            cloudAgents = new([], []);
        config.CloudCopilotRepositories = dialog.Repositories;
        config.TrackClaudeCloud = dialog.Claude;
        Session.Save();
        nextCloudRefresh = 0;
        PollCloudAgents();
    }

    private void PollCloudAgents()
    {
        if (fetchingCloudAgents || Environment.TickCount64 < nextCloudRefresh || Program.IsSelfTest || Program.CrashTarget != 0) return;
        var repositories = Session.Config.CloudCopilotRepositories;
        var claude = Session.Config.TrackClaudeCloud;
        if (string.IsNullOrWhiteSpace(repositories) && !claude) return;
        _ = UserActionAsync(async () =>
        {
            fetchingCloudAgents = true;
            try
            {
                using var timeout = CancellationTokenSource.CreateLinkedTokenSource(recoveryLifetime.Token);
                timeout.CancelAfter(TimeSpan.FromSeconds(15));
                var result = await AgentServices.CloudAgentsAsync(repositories, claude, timeout.Token, cloudAgents.Items);
                if (closing || repositories != Session.Config.CloudCopilotRepositories || claude != Session.Config.TrackClaudeCloud) return;
                var previous = cloudAgents.Items.ToLookup(item => (item.Provider, item.Id));
                cloudAgents = result;
                if (OperatingSystem.IsWindows() && nativeReady && Session.Config.AgentNotifications &&
                    Session.Backend is WindowsWindowBackend windows &&
                    result.Items.FirstOrDefault(item =>
                    {
                        var old = previous[(item.Provider, item.Id)].FirstOrDefault();
                        return old is not null && old.State != item.State &&
                            (item.NeedsAttention || item.State == "done" && Session.Config.NotifyOnCompletion);
                    }) is { } changed)
                {
                    windows.NotifyAgent($"{changed.Provider} · {CloudAgentsWindow.State(changed.State)}\n{changed.Title}",
                        () => Dispatcher.UIThread.Post(() => _ = UserActionAsync(() => CloudAgentsAsync(changed.Id))));
                }
            }
            finally
            {
                nextCloudRefresh = repositories == Session.Config.CloudCopilotRepositories && claude == Session.Config.TrackClaudeCloud
                    ? Environment.TickCount64 + 90_000 : 0;
                fetchingCloudAgents = false;
            }
        });
    }

    private async Task ProjectSummaryAsync()
    {
        var dialog = new ProjectSummaryWindow(this);
        if (!await ShowEditorAsync(dialog)) return;
        Session.Config.OllamaModel = dialog.Model;
        Session.Save();
    }

    private async Task ConfigureMcpAsync()
    {
        var dialog = new WorkspaceMcpWindow(Session.Config.WorkspaceMcpEnabled);
        if (!await ShowEditorAsync(dialog)) return;
        Session.Config.WorkspaceMcpEnabled = dialog.Enabled;
        Session.Save();
        ConfigureWorkspaceMcp();
    }

    private bool TryOpenOpenCodeSession(string key)
    {
        var id = Session.HookSessions.TryGetValue(key, out var current) && current.Signal.Provider == "opencode"
            ? current.Signal.ConversationId : null;
        id ??= Session.Panels.SelectMany(panel => panel.AgentSessions)
            .Concat(Session.Pending.SelectMany(panel => panel.AgentSessions ?? []))
            .FirstOrDefault(item => item.Provider == "opencode" && item.Key == key)?.Id;
        if (OpenCodeHook.SessionLink(id) is not { } link) return false;
        try
        {
            Process.Start(new ProcessStartInfo(link.AbsoluteUri) { UseShellExecute = true })?.Dispose();
            return true;
        }
        catch (Exception exception) when (exception is System.ComponentModel.Win32Exception or InvalidOperationException)
        {
            return false;
        }
    }

    private void ConfigureWorkspaceMcp()
    {
        if (!Session.Config.WorkspaceMcpEnabled)
        {
            workspaceMcp?.Dispose();
            workspaceMcp = null;
            return;
        }
        workspaceMcp ??= new(async (request, cancellation) =>
        {
            if (cancellation.IsCancellationRequested) return null;
            return await Dispatcher.UIThread.InvokeAsync(() =>
            {
                if (closing || cancellation.IsCancellationRequested || !Session.Config.WorkspaceMcpEnabled) return null;
                if (request == 1) return JsonSerializer.Serialize(Session.Config.Workspaces.Take(100).Select(tab => new
                {
                    id = tab.Id,
                    name = tab.Name,
                    selected = tab.Id == Session.SelectedWorkspace,
                    layout = tab.Layout,
                    panels = Session.Panels.Count(panel => panel.WorkspaceId == tab.Id)
                }));
                return JsonSerializer.Serialize(new
                {
                    local = Session.AgentActivities().Where(item => item.NeedsAttention).Take(100).Select(item => new
                    {
                        provider = HookProvider.Find(item.Signal.Provider)?.Name,
                        status = item.Signal.Status,
                        label = item.Panel?.Alias,
                        workspace = Session.Config.Workspaces.FirstOrDefault(tab => tab.Id == item.Panel?.WorkspaceId)?.Name,
                        since = item.StateSince
                    }),
                    cloud = cloudAgents.Items.Where(item => item.NeedsAttention).Take(30).Select(item => new
                    {
                        provider = item.Provider, status = item.State, name = item.Title
                    })
                });
            }, DispatcherPriority.Background, cancellation);
        });
    }
}
