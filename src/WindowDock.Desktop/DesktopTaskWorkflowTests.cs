using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Runtime.Versioning;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Interactivity;
using Avalonia.VisualTree;

namespace WindowDock;

[SupportedOSPlatform("windows")]
internal static class DesktopTaskWorkflowTests
{
    internal static async Task RunAsync(MainWindow main)
    {
        if (GitWorktrees.FindGit() is not { } git) return;
        var root = Directory.CreateDirectory(Path.Combine(Store.DirectoryPath, "task-wizard-repo")).FullName;
        var hooks = Directory.CreateDirectory(Path.Combine(root, "empty-hooks")).FullName;
        await Git("init", "--initial-branch=main", "--template=" + hooks);
        File.WriteAllText(Path.Combine(root, "tracked.txt"), "before\n");
        await Git("add", "--", "tracked.txt");
        await Git("-c", "user.name=WindowDock Test", "-c", "user.email=fixture@example.invalid",
            "-c", "core.hooksPath=" + hooks, "commit", "--no-gpg-sign", "-m", "Task wizard fixture");

        var token = "wizard-" + Guid.NewGuid().ToString("N");
        var shortcutPath = Path.Combine(root, "task-fixture.lnk");
        var type = Type.GetTypeFromProgID("WScript.Shell")!;
        dynamic shell = Activator.CreateInstance(type)!;
        dynamic? shortcut = null;
        try
        {
            shortcut = shell.CreateShortcut(shortcutPath);
            shortcut.TargetPath = RuntimePaths.Executable;
            shortcut.Arguments = "--test-window " + token;
            shortcut.WorkingDirectory = root;
            shortcut.Save();
        }
        finally
        {
            if (shortcut is not null) Marshal.ReleaseComObject((object)shortcut);
            Marshal.ReleaseComObject((object)shell);
        }

        var session = main.Session;
        var template = ProjectProfile.Create(session.SelectedWorkspace);
        var command = ProjectCommand.Create();
        command.Executable = shortcutPath;
        command.Arguments = "";
        command.Directory = root;
        command.TitlePattern = "WindowDock test " + token;
        template.Commands.Add(command);
        session.Config.Projects.Insert(0, template);
        ProjectProfile? started = null;
        RuntimePanel? panel = null;
        try
        {
            var wizard = new TaskLaunchWindow(session);
            var opened = main.ShowEditorAsync(wizard);
            try
            {
                await Task.Delay(60);
                ControlFor<TextBox>(wizard, "TaskFlow.Label").Text = "Wizard task";
                var button = ControlFor<Button>(wizard, "TaskFlow.CreateAndLaunch");
                await Until(() => button.IsEnabled, "Task wizard did not load Git branches.");
                DesktopSelfTest.Snapshot(wizard, "avalonia-task-launch.png");
                Click(button);
                DesktopSelfTest.Check(await opened.WaitAsync(TimeSpan.FromSeconds(4)), "Task wizard did not confirm the launch.");
            }
            finally
            {
                if (wizard.IsVisible) wizard.Close(false);
                await opened;
            }
            var launch = wizard.Result ?? throw new InvalidOperationException("Wizard returned no task choices.");
            DesktopSelfTest.Check(launch.Launcher.Command == command && launch.Branch == "task/wizard-task" &&
                launch.BaseBranch == "main", "Task wizard saved the wrong launcher or Git branches.");
            var commit = await TaskGit.CreateAsync(launch);
            started = session.LaunchNewTask(launch, commit);
            await Until(() =>
            {
                session.Poll();
                panel = session.Panels.SingleOrDefault(item => item.ProjectId == started.Id);
                return panel is not null;
            }, "Task shortcut did not launch a discoverable window.", milliseconds: 12_000);
            var attached = panel!;
            var process = Process.GetProcessById(attached.Record.ProcessId);
            DesktopSelfTest.subjects.Add(process);
            DesktopSelfTest.Check(attached.Alias == launch.Name && command.Directory == root &&
                AgentResume.SameDirectory(attached.Record.ProjectDirectory, launch.Directory) && !process.HasExited,
                "The task did not dock into its new worktree or changed the template launcher.");

            var key = "task-fixture:" + Guid.NewGuid().ToString("N");
            File.WriteAllText(Path.Combine(launch.Directory, "tracked.txt"), "finished\n");
            File.WriteAllText(Path.Combine(launch.Directory, "new.txt"), "initialized\n");
            session.ReceiveAgentSignal(new()
            {
                SessionKey = key, Handle = attached.Record.Handle, Directory = launch.Directory, Status = "done", Provider = "codex"
            });
            var bell = main.GetVisualDescendants().OfType<Button>().Single(button => button.Content is StackPanel row &&
                row.Children.OfType<DockIcon>().Any(icon => icon.Kind == "bell"));
            Click(bell);
            var popup = main.GetVisualDescendants().OfType<Popup>().Single(child => child.Child is AgentActivityCard);
            try
            {
                var card = (AgentActivityCard)popup.Child!;
                await Until(() => card.GetVisualDescendants().OfType<ListBox>().SingleOrDefault()?.Items
                    .OfType<AgentActivityCard.InboxRow>().Any(row => row.Entry.Key == key &&
                        row.Changes == L10n.Format("TaskFlow.Changes", 1, 1)) == true, "Completion card omitted the worktree counts.");
                DesktopSelfTest.Snapshot(card, "avalonia-task-inbox.png");
            }
            finally { popup.Close(); }
            session.ReceiveAgentSignal(new() { SessionKey = key, Handle = attached.Record.Handle, Status = "clear" });
            var repo = await TaskGit.InspectAsync(launch.Directory);
            var changes = await TaskGit.WorktreeChangesAsync(repo.Root, commit);
            var review = new TaskReviewWindow(repo, new(repo.Root, null, commit), changes, shared: false);
            var reviewTask = main.ShowEditorAsync(review);
            try
            {
                await Task.Delay(60);
                ControlFor<ListBox>(review, "TaskFlow.ChangesList").SelectedItem = changes.Single(change => !change.IsNew);
                var diff = ControlFor<TextBox>(review, "TaskFlow.FileDiff");
                await Until(() => diff.Text?.Contains("+finished", StringComparison.Ordinal) == true, "Task review did not display the tracked diff.");
                DesktopSelfTest.Snapshot(review, "avalonia-task-review.png");
            }
            finally
            {
                if (review.IsVisible) review.Close(false);
                await reviewTask;
            }
        }
        finally
        {
            if (panel is not null) session.ReleasePanels([panel], checkpoint: false);
            session.Config.Projects.Remove(template);
            if (started is not null) session.Config.Projects.Remove(started);
        }
        DesktopSelfTest.Pass("Task wizard creates a real worktree, preserves a saved Windows shortcut, docks the launched window, and reviews its changes from completion.");

        async Task Git(params string[] args)
        {
            var result = await TaskProcesses.RunAsync(git, root, args, false, 4096, TimeSpan.FromSeconds(15));
            DesktopSelfTest.Check(result.ExitCode == 0, "Could not prepare task wizard repository: " + result.Error);
        }
    }

    private static T ControlFor<T>(Window window, string label) where T : Control => window.GetVisualDescendants().OfType<T>()
        .Single(control => AutomationProperties.GetName(control) == L10n.Get(label));

    private static void Click(Button button) => button.RaiseEvent(new RoutedEventArgs(Button.ClickEvent, button));

    private static async Task Until(Func<bool> ready, string message, int milliseconds = 6000)
    {
        var end = Environment.TickCount64 + milliseconds;
        while (!ready())
        {
            if (Environment.TickCount64 >= end) throw new TimeoutException(message);
            await Task.Delay(35);
        }
    }
}
