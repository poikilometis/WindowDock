namespace WindowDock;

internal sealed record ForegroundCaptureTarget(WorkspaceConfig Tab, int Slot);

internal sealed partial class WorkspaceSession
{
    internal IReadOnlyList<ForegroundCaptureTarget> ForegroundCaptureTargets() =>
        Config.Workspaces.Where(tab => PanelsIn(tab).Count() < tab.Capacity && FreeLayoutSlots(tab).Any())
            .Select(tab => new ForegroundCaptureTarget(tab, ChooseLayoutSlot(tab, null))).ToList();

    internal static bool SameCaptureWindow(WindowCandidate captured, WindowCandidate current) =>
        captured.Handle == current.Handle && captured.ProcessId == current.ProcessId &&
        WindowMatching.SameClass(captured.ClassName, current.ClassName) &&
        (captured.ProcessStartTicks != 0 ? current.ProcessStartTicks == captured.ProcessStartTicks : current.Title == captured.Title);
}
