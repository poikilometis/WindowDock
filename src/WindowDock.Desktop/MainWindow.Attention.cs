using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Threading;

namespace WindowDock;

internal sealed partial class MainWindow
{
    private Popup? agentActivityPopup;
    private AgentActivityCard? agentActivityCard;
    private bool waitingAgentsOnly;

    private void ToggleAgentActivity()
    {
        if (closing || (dialogDepth > 0 && ActiveMenu is null)) return;
        if (agentActivityPopup is { IsOpen: true }) { CloseAgentActivity(focusBell: true); return; }
        ActiveMenu?.Close();
        RestoreHost();
        var card = new AgentActivityCard(Session, waitingAgentsOnly, () => CloseAgentActivity(focusBell: true),
            activity => _ = UserActionAsync(() => OpenAgentActivityAsync(activity)),
            entry => _ = UserActionAsync(() => OpenInboxEntryAsync(entry)),
            () => _ = UserActionAsync(() => CloudAgentsAsync()),
            entry => _ = UserActionAsync(() => ReviewAgentChangesAsync(entry)), CanReviewAgentChanges, WorktreeChangeSummary);
        var popup = new Popup
        {
            Child = card, PlacementTarget = toolbar, Placement = PlacementMode.BottomEdgeAlignedRight,
            HorizontalOffset = -8, VerticalOffset = 8, IsLightDismissEnabled = true,
            OverlayDismissEventPassThrough = true, OverlayInputPassThroughElement = attention,
            ShouldUseOverlayLayer = false
        };
        agentActivityPopup = popup;
        agentActivityCard = card;
        ResizeAgentActivity();
        popup.Opened += (_, _) =>
        {
            if (TopLevel.GetTopLevel(card)?.TryGetPlatformHandle() is { } handle &&
                handle.Handle != TryGetPlatformHandle()?.Handle) Session.Backend.RaiseOverlay(handle.Handle);
            Dispatcher.UIThread.Post(() => { if (popup.IsOpen) card.FocusContent(); }, DispatcherPriority.Loaded);
        };
        popup.Closed += (_, _) =>
        {
            waitingAgentsOnly = card.WaitingOnly;
            root.Children.Remove(popup);
            if (ReferenceEquals(agentActivityPopup, popup)) { agentActivityPopup = null; agentActivityCard = null; }
        };
        root.Children.Add(popup);
        popup.Open();
    }

    private void ResizeAgentActivity()
    {
        if (agentActivityCard is { } card) card.MaxHeight = Math.Clamp(ClientSize.Height - toolbar.Bounds.Height - 16, 144, 380);
    }

    private void CloseAgentActivity(bool focusBell = false)
    {
        agentActivityPopup?.Close();
        if (focusBell) attention.Focus();
    }

    private async Task OpenInboxEntryAsync(AgentInboxEntry entry)
    {
        var target = Session.InboxPanel(entry);
        if (target is null || !Session.Panels.Contains(target) || !Session.Backend.IsAlive(target.Record))
        {
            if (entry.Provider == "opencode" && TryOpenOpenCodeSession(entry.Key))
            {
                CloseAgentActivity();
                SetStatus(L10n.Get("AgentInbox.OpenCodeRequested"));
                return;
            }
            var message = L10n.Get("AgentInbox.TargetMissing");
            var saved = Session.RecoveryReportRows().Where(row => !row.Restored &&
                (row.Saved.Id == entry.PanelId || row.Saved.HookSessions?.Contains(entry.Key) == true))
                .Select(row => row.Saved).Take(2).ToArray();
            if (saved.Length == 1)
                ShowAgentIssue(message, L10n.Get("AgentInbox.RestoreWindow"), () =>
                    _ = UserActionAsync(async () => { await ShowEditorAsync(new PendingGroupsWindow(this, saved[0].Id)); }));
            else if (!entry.Key.StartsWith("panel:", StringComparison.Ordinal) && Session.Panels.Count > 0)
                ShowAgentIssue(message, L10n.Get("AgentInbox.Rebind"), () => _ = UserActionAsync(async () =>
                {
                    var picker = new PanelPicker(Session);
                    if (!await ShowEditorAsync(picker) || picker.Selected is not { } panel) return;
                    Session.BindInboxPanel(entry, panel);
                    await OpenInboxEntryAsync(entry);
                }));
            else ShowAgentIssue(message);
            return;
        }
        CloseAgentActivity();
        var result = await ActivateAgentAsync(target, entry.Key, fromNotification: true);
        if (result == AgentActivation.Exact)
        {
            Session.MarkInboxRead(entry.Id);
            lastAgentKey = entry.Key;
        }
        else if (result == AgentActivation.WindowOnly)
        {
            ShowAgentIssue(L10n.Get("AgentInbox.TargetNeedsSetup"), L10n.Get("AgentInbox.Rebind"), () =>
                _ = UserActionAsync(async () =>
                {
                    if (await EditTerminalTargetAsync(target, entry.Key)) await OpenInboxEntryAsync(entry);
                }));
        }
        else ShowAgentIssue(L10n.Get("AgentInbox.TargetUnavailable"));
    }

    private void ShowAgentIssue(string message, string? actionLabel = null, Action? action = null)
    {
        notificationHighlight.Stop();
        if (agentActivityPopup?.IsOpen != true) ToggleAgentActivity();
        agentActivityCard?.ShowUnavailable(message, actionLabel, action);
    }

    private async Task OpenAgentActivityAsync(AgentActivity selected)
    {
        CloseAgentActivity();
        if (selected.Panel is { } panel && Session.Panels.Contains(panel) && Session.Backend.IsAlive(panel.Record))
        {
            lastAgentKey = selected.Key;
            var result = await ActivateAgentAsync(panel, selected.Key);
            if (result == AgentActivation.WindowOnly)
                ShowAgentIssue(L10n.Get("AgentInbox.TargetNeedsSetup"), L10n.Get("AgentInbox.Rebind"), () =>
                    _ = UserActionAsync(() => EditTerminalTargetAsync(panel, selected.Key)));
            else if (result == AgentActivation.Unavailable) ShowAgentIssue(L10n.Get("AgentInbox.TargetUnavailable"));
        }
        else if (Session.HookSessions.ContainsKey(selected.Key))
        {
            var picker = new PanelPicker(Session);
            if (!await ShowEditorAsync(picker) || picker.Selected is not { } destination) return;
            Session.BindHook(selected.Key, destination);
            lastAgentKey = selected.Key;
            await ActivateAgentAsync(destination, selected.Key);
        }
    }
}
