namespace WindowDock;

internal sealed partial class MainWindow
{
    private long nextOutboxPoll;
    private bool replayingOutbox;

    private async void PollAgentOutbox()
    {
        if (replayingOutbox || Environment.TickCount64 < nextOutboxPoll) return;
        nextOutboxPoll = Environment.TickCount64 + 3000;
        replayingOutbox = true;
        try
        {
            var profile = Store.DirectoryPath;
            var items = await Task.Run(() => AgentOutbox.Read(profile, DateTime.UtcNow));
            if (!closing && items.Length > 0 && Session.ReplayAgentOutbox(items))
                await Task.Run(() => AgentOutbox.Acknowledge(items));
        }
        catch (Exception exception) { Store.Log("Agent outbox replay: " + exception.Message); }
        finally { replayingOutbox = false; }
    }
}
