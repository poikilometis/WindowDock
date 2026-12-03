namespace WindowDock;

internal sealed record TaskLauncher(ProjectProfile Project, ProjectCommand Command);
internal sealed record WorkspaceTaskRequest(TaskRepository Repository, string BaseBranch, string Branch, string Directory,
    string Name, TaskLauncher Launcher, string? IssueUrl);
internal sealed record TaskContext(string Directory, string? IssueUrl, string? BaseCommit, string? BaseDirectory = null);

internal sealed partial class WorkspaceSession
{
    private ProjectProfile? UnambiguousTaskProject(AgentDirectoryHint? directory)
    {
        if (directory is null) return null;
        var matches = Config.Projects.Where(project => project.Commands.Any(command =>
            AgentDirectoryHint.FromPath(command.Directory)?.Key == directory.Key)).Take(2).ToArray();
        return matches is [{ Commands.Count: 1 } match] ? match : null;
    }

    internal TaskContext? AgentTaskContext(AgentInboxEntry entry)
    {
        if (InboxPanel(entry) is { } panel && GitFolder(panel) is { Length: > 0 } directory)
        {
            var command = Config.Projects.FirstOrDefault(project => project.Id == panel.ProjectId)?.Commands
                .FirstOrDefault(item => item.Id == panel.CommandId);
            return new(directory, command?.TaskIssueUrl, command?.TaskBaseCommit, command?.Directory);
        }

        // A task can be reviewed after its terminal closes. Multiple launchers
        // in an older project are ambiguous without a matched session panel.
        var savedProject = Config.Projects.FirstOrDefault(project => project.Id == entry.ProjectKey);
        return savedProject?.Commands is [{ Directory.Length: > 0 } commandOnly]
            ? new(commandOnly.Directory, commandOnly.TaskIssueUrl, commandOnly.TaskBaseCommit) : null;
    }

    internal ProjectProfile LaunchNewTask(WorkspaceTaskRequest request, string baseCommit)
    {
        var project = SaveNewTask(request, baseCommit);
        var tab = Config.Workspaces.FirstOrDefault(candidate => candidate.Id == project.WorkspaceId) ?? Current;
        var candidates = DesktopWindows().Select(window => window.Handle.ToInt64()).ToHashSet();
        LaunchCommand(project, project.Commands[0], tab, candidates, saved: null, useResumeArguments: false, resumePlan: null, freshConversation: true);
        SelectedWorkspace = tab.Id;
        return project;
    }

    internal ProjectProfile SaveNewTask(WorkspaceTaskRequest request, string baseCommit)
    {
        var template = request.Launcher;
        var tab = Config.Workspaces.FirstOrDefault(candidate => candidate.Id == template.Project.WorkspaceId) ?? Current;
        var project = ProjectProfile.Create(tab.Id);
        project.Name = request.Name;
        var command = GroupPersistence.Clone(template.Command);
        command.Id = Guid.NewGuid().ToString("N");
        command.Name = request.Name;
        command.Directory = request.Directory;
        command.ReuseProcess = command.ReuseTitle = command.ResumeArguments = "";
        command.ResumeSessionKey = null;
        command.TaskIssueUrl = request.IssueUrl;
        command.TaskBaseCommit = baseCommit;
        project.Commands.Add(command);
        project.Validate();

        // Keep the new worktree available from Projects even if a launcher
        // fails to start. Its reusable template stays separate.
        Config.Projects.Add(project);
        RequestSave();
        return project;
    }
}
