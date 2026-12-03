using Avalonia.Controls;
using Avalonia.Layout;

namespace WindowDock;

internal sealed class TaskLaunchWindow : EditorWindow
{
    internal WorkspaceTaskRequest? Result { get; private set; }

    internal TaskLaunchWindow(WorkspaceSession session) : base(L10n.Get("TaskFlow.NewAgent"), 660, 650, L10n.Get("TaskFlow.CreateAndLaunch"))
    {
        AcceptButton.IsDefault = false;
        var choices = session.Config.Projects.SelectMany(project => project.Commands
            .Where(command => !string.IsNullOrWhiteSpace(command.Executable))
            .Select(command => new Choice<TaskLauncher>(new(project, command), project.Name + " · " + command.Name))).ToArray();
        if (choices.Length == 0)
        {
            Note(L10n.Get("TaskFlow.NoLaunchers"));
            AcceptButton.IsEnabled = false;
            return;
        }

        AcceptButton.IsEnabled = false;
        var launchers = Choices(choices, item => item.Project.WorkspaceId == session.SelectedWorkspace);
        launchers.SelectedItem ??= choices[0];
        var root = Input(Value<TaskLauncher>(launchers).Command.Directory);
        var rootInput = FolderInput(root);
        var bases = Choices(Array.Empty<Choice<string>>(), _ => false);
        var name = Input("");
        name.MaxLength = 100;
        var branch = Input("");
        branch.MaxLength = 100;
        var output = Input("");
        var issue = Input("");
        var token = new TextBox { PasswordChar = '●', PlaceholderText = L10n.Get("TaskFlow.LinearToken") };
        token.IsVisible = false;
        var repoInfo = DockControls.Note("");
        var issueInfo = DockControls.Note("");
        var lookup = DockControls.Button(L10n.Get("TaskFlow.LoadIssue"), "search");
        var load = DockControls.Button(L10n.Get("TaskFlow.ReadBranches"), "search");
        load.HorizontalAlignment = HorizontalAlignment.Right;
        lookup.HorizontalAlignment = HorizontalAlignment.Right;

        Field(L10n.Get("TaskFlow.Launcher"), launchers);
        Field(L10n.Get("TaskFlow.Repository"), rootInput);
        Body.Children.Add(load);
        Body.Children.Add(repoInfo);
        Field(L10n.Get("TaskFlow.BaseBranch"), bases);
        Field(L10n.Get("TaskFlow.IssueOptional"), issue);
        Body.Children.Add(token);
        Body.Children.Add(lookup);
        Body.Children.Add(issueInfo);
        Field(L10n.Get("TaskFlow.Label"), name);
        Field(L10n.Get("TaskFlow.NewBranch"), branch);
        Field(L10n.Get("TaskFlow.WorktreeFolder"), output);
        Note(L10n.Get("TaskFlow.WorktreeHelp"));

        TaskRepository? repository = null;
        var defaultBranch = "";
        var defaultFolder = "";
        var loadedFolder = "";
        var lifetime = new CancellationTokenSource();
        var cancellation = lifetime.Token;
        Closed += (_, _) => { lifetime.Cancel(); lifetime.Dispose(); };

        launchers.SelectionChanged += (_, _) =>
        {
            if (launchers.SelectedItem is Choice<TaskLauncher> item) root.Text = item.Value.Command.Directory;
        };
        root.TextChanged += (_, _) => Refresh();
        bases.SelectionChanged += (_, _) => Refresh();
        issue.TextChanged += (_, _) =>
        {
            var link = TaskServices.ParseTaskLink(issue.Text);
            token.IsVisible = link?.Provider == "linear";
            if (issue.IsEnabled) issueInfo.Text = "";
            Refresh();
        };
        name.TextChanged += (_, _) => SuggestBranch(TaskGit.ProposeBranch(name.Text ?? ""));
        branch.TextChanged += (_, _) => SuggestFolder();
        output.TextChanged += (_, _) => Refresh();
        load.Click += async (_, _) => await LoadAsync();
        lookup.Click += async (_, _) => await LookupAsync();
        Opened += async (_, _) =>
        {
            if (!string.IsNullOrWhiteSpace(root.Text)) await LoadAsync();
        };
        Refresh();
        Commit = () =>
        {
            if (repository is null || root.Text != loadedFolder || bases.SelectedItem is not Choice<string> source)
                throw new InvalidOperationException(L10n.Get("TaskFlow.ReadBranches"));
            var url = issue.Text?.Trim();
            if (!string.IsNullOrEmpty(url) && TaskServices.ParseTaskLink(url) is null)
                throw new InvalidOperationException(L10n.Get("TaskFlow.InvalidIssue"));
            var destination = Environment.ExpandEnvironmentVariables(output.Text?.Trim() ?? "");
            if (!Path.IsPathFullyQualified(destination))
                throw new InvalidOperationException(L10n.Get("TaskFlow.AbsolutePath"));
            Result = new(repository, source.Value, Required(branch, L10n.Get("TaskFlow.NewBranch")),
                Path.GetFullPath(destination), Required(name, L10n.Get("TaskFlow.Label")), Value<TaskLauncher>(launchers), url);
        };

        void SuggestBranch(string suggested)
        {
            if (string.IsNullOrWhiteSpace(branch.Text) || branch.Text == defaultBranch) branch.Text = suggested;
            defaultBranch = suggested;
            Refresh();
        }

        void SuggestFolder()
        {
            if (repository is null || branch.Text is not { Length: > 0 } current) return;
            var proposed = repository.DefaultDirectory(current);
            if (string.IsNullOrWhiteSpace(output.Text) || output.Text == defaultFolder) output.Text = proposed;
            defaultFolder = proposed;
            Refresh();
        }

        void Refresh()
        {
            load.IsEnabled = rootInput.IsEnabled && !string.IsNullOrWhiteSpace(root.Text);
            lookup.IsEnabled = issue.IsEnabled && TaskServices.ParseTaskLink(issue.Text) is not null;
            repoInfo.IsVisible = !string.IsNullOrWhiteSpace(repoInfo.Text);
            issueInfo.IsVisible = !string.IsNullOrWhiteSpace(issueInfo.Text);
            AcceptButton.IsEnabled = issue.IsEnabled && rootInput.IsEnabled && repository is not null && root.Text == loadedFolder &&
                bases.SelectedItem is not null && !string.IsNullOrWhiteSpace(name.Text) && !string.IsNullOrWhiteSpace(branch.Text) &&
                !string.IsNullOrWhiteSpace(output.Text);
        }

        async Task LoadAsync()
        {
            if (!rootInput.IsEnabled || string.IsNullOrWhiteSpace(root.Text)) return;
            var input = root.Text;
            rootInput.IsEnabled = launchers.IsEnabled = false;
            repository = null;
            repoInfo.Text = L10n.Get("TaskFlow.Loading");
            Error.IsVisible = false;
            Refresh();
            try
            {
                repository = await TaskGit.InspectAsync(input, cancellation);
                loadedFolder = input;
                var options = repository.Bases.Select(item => new Choice<string>(item, item)).ToArray();
                bases.ItemsSource = options;
                bases.SelectedItem = options.FirstOrDefault(item => item.Value == repository.Branch) ?? options.FirstOrDefault();
                repoInfo.Text = repository.Root;
                SuggestFolder();
            }
            catch (Exception exception)
            {
                if (!cancellation.IsCancellationRequested)
                {
                    repoInfo.Text = "";
                    Error.Text = exception.Message;
                    Error.IsVisible = true;
                }
            }
            finally { rootInput.IsEnabled = launchers.IsEnabled = true; Refresh(); }
        }

        async Task LookupAsync()
        {
            if (!issue.IsEnabled || TaskServices.ParseTaskLink(issue.Text) is not { } link) return;
            issue.IsEnabled = token.IsEnabled = false;
            issueInfo.Text = L10n.Get("TaskFlow.Loading");
            Error.IsVisible = false;
            Refresh();
            try
            {
                var directory = repository?.Root ?? Environment.CurrentDirectory;
                var data = await TaskServices.LookupIssueAsync(link, directory, token.Text, cancellation);
                issue.Text = data.Url.AbsoluteUri;
                issueInfo.Text = data.Name;
                if (string.IsNullOrWhiteSpace(name.Text)) name.Text = data.Name[..Math.Min(name.MaxLength, data.Name.Length)];
                if (!string.IsNullOrWhiteSpace(data.Branch) && data.Branch.Length <= branch.MaxLength) SuggestBranch(data.Branch);
            }
            catch (Exception exception)
            {
                if (!cancellation.IsCancellationRequested)
                {
                    issueInfo.Text = "";
                    Error.Text = exception.Message;
                    Error.IsVisible = true;
                }
            }
            finally
            {
                token.Text = "";
                issue.IsEnabled = token.IsEnabled = true;
                Refresh();
            }
        }
    }
}
