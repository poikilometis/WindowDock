using System.Diagnostics;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Layout;
using Avalonia.Media;

namespace WindowDock;

internal sealed class TaskReviewWindow : EditorWindow
{
    internal TaskReviewWindow(TaskRepository repo, TaskContext context, IReadOnlyList<WorktreeChange> changes, bool shared)
        : base(L10n.Get("TaskFlow.Review"), 730, 640, L10n.Get("BasicDialogs.Close"))
    {
        Note(repo.Root + " · " + repo.Branch);
        var added = changes.Count(change => change.IsNew);
        Note(L10n.Format("TaskFlow.Changes", added, changes.Count - added));
        if (shared) Note(L10n.Get("TaskFlow.Shared"));
        var lifetime = new CancellationTokenSource();
        var cancellation = lifetime.Token;
        CancellationTokenSource? activePreview = null;
        Closed += (_, _) => { lifetime.Cancel(); lifetime.Dispose(); };

        var list = new ListBox
        {
            Height = 146,
            ItemsSource = changes,
            ItemTemplate = Rows.Template<WorktreeChange>(change => Rows.Line(change.Path,
                L10n.Get(change.IsNew ? "TaskFlow.Added" : "TaskFlow.Changed")))
        };
        var preview = new TextBox
        {
            IsReadOnly = true, AcceptsReturn = true, Height = 190,
            FontFamily = new FontFamily("Consolas,monospace"), TextWrapping = TextWrapping.NoWrap
        };
        ScrollViewer.SetHorizontalScrollBarVisibility(preview, ScrollBarVisibility.Auto);
        Avalonia.Automation.AutomationProperties.SetName(list, L10n.Get("TaskFlow.ChangesList"));
        Avalonia.Automation.AutomationProperties.SetName(preview, L10n.Get("TaskFlow.FileDiff"));
        var links = new WrapPanel { ItemSpacing = 8, LineSpacing = 6 };
        var edit = DockControls.Button(L10n.Get("TaskFlow.OpenDiffInEditor"), "folder");
        var baseline = TaskGit.IsCommitId(context.BaseCommit) ? context.BaseCommit : repo.Head;
        var openingEditor = false;
        list.SelectionChanged += async (_, _) => await LoadDiffAsync();
        edit.Click += async (_, _) =>
        {
            if (openingEditor || list.SelectedItem is not WorktreeChange file) return;
            openingEditor = true;
            edit.IsEnabled = false;
            Error.IsVisible = false;
            try
            {
                await Task.Run(() => TaskDiffEditor.OpenAsync(repo.Root, file, baseline, cancellation), cancellation);
            }
            catch (Exception exception)
            {
                if (!cancellation.IsCancellationRequested)
                {
                    Error.Text = exception.Message;
                    Error.IsVisible = true;
                }
            }
            finally
            {
                openingEditor = false;
                edit.IsEnabled = list.SelectedItem is WorktreeChange;
            }
        };
        if (OperatingSystem.IsWindows()) links.Children.Add(edit);
        Action<string, Uri> addLink = (label, uri) =>
        {
            var button = DockControls.Button(label, "detach");
            button.Click += (_, _) => Act(() => OpenUri(uri));
            links.Children.Add(button);
        };
        if (TaskServices.ParseTaskLink(context.IssueUrl) is { } issue)
            addLink(L10n.Get("TaskFlow.OpenIssue"), issue.Url);

        var prStatus = DockControls.Note("");
        var checks = new ListBox { Height = 135, IsVisible = false, ItemTemplate = Rows.Template<TaskCheck>(item =>
            Rows.Line(item.Name, L10n.Get(item.StatusLabel))) };
        Avalonia.Automation.AutomationProperties.SetName(checks, L10n.Get("TaskFlow.Checks"));
        var openCheck = DockControls.Button(L10n.Get("TaskFlow.OpenCheck"), "detach");
        openCheck.IsVisible = false;
        openCheck.IsEnabled = false;
        openCheck.Click += (_, _) => { if (checks.SelectedItem is TaskCheck { Url: { } link }) Act(() => OpenUri(link)); };
        checks.DoubleTapped += (_, _) => { if (checks.SelectedItem is TaskCheck { Url: { } link }) Act(() => OpenUri(link)); };
        checks.SelectionChanged += (_, _) => openCheck.IsEnabled = checks.SelectedItem is TaskCheck { Url: not null };
        var sync = DockControls.Button(L10n.Get("TaskFlow.ReadChecks"), "search");
        var prLink = new StackPanel { Orientation = Orientation.Horizontal };
        sync.IsEnabled = repo.GitHubRepository is not null && repo.Branch != "HEAD";
        sync.Click += async (_, _) =>
        {
            if (!sync.IsEnabled) return;
            sync.IsEnabled = false;
            Error.IsVisible = false;
            prStatus.Text = L10n.Get("TaskFlow.Loading");
            prLink.Children.Clear();
            checks.ItemsSource = null;
            checks.IsVisible = openCheck.IsVisible = false;
            try
            {
                var pr = await TaskServices.PullRequestAsync(repo, cancellation);
                var summary = L10n.Format("TaskFlow.PullRequest", pr.Number, pr.Title, pr.Checks.Count(item => item.Failed));
                var review = pr.Review switch
                {
                    "APPROVED" => L10n.Get("TaskFlow.Approved"),
                    "REVIEW_REQUIRED" => L10n.Get("TaskFlow.ReviewRequired"),
                    "CHANGES_REQUESTED" => L10n.Get("TaskFlow.ChangesRequested"),
                    _ => ""
                };
                prStatus.Text = string.Join(Environment.NewLine, new[] { summary, review,
                    pr.Head.Equals(repo.Head, StringComparison.OrdinalIgnoreCase) ? "" : L10n.Get("TaskFlow.DifferentCommit")
                }.Where(text => text.Length > 0));
                var button = DockControls.Button(L10n.Get("TaskFlow.OpenPullRequest"), "detach");
                button.Click += (_, _) => Act(() => OpenUri(pr.Url));
                prLink.Children.Add(button);
                checks.ItemsSource = pr.Checks.OrderByDescending(item => item.Failed).ToArray();
                checks.IsVisible = openCheck.IsVisible = pr.Checks.Count > 0;
                checks.SelectedIndex = 0;
            }
            catch (Exception exception)
            {
                if (!cancellation.IsCancellationRequested) prStatus.Text = exception.Message;
            }
            finally { if (!cancellation.IsCancellationRequested) sync.IsEnabled = true; }
        };

        Body.Children.Add(links);
        if (repo.GitHubRepository is not null)
        {
            var commands = new WrapPanel { ItemSpacing = 8, LineSpacing = 4, Children = { sync, prLink, openCheck } };
            Body.Children.Add(commands);
            Body.Children.Add(prStatus);
            Body.Children.Add(checks);
        }
        if (changes.Count > 0)
        {
            Body.Children.Add(list);
            Body.Children.Add(preview);
            list.SelectedIndex = 0;
        }

        async Task LoadDiffAsync()
        {
            activePreview?.Cancel();
            var file = list.SelectedItem as WorktreeChange;
            edit.IsEnabled = file is not null && !openingEditor;
            if (file is null || cancellation.IsCancellationRequested) { preview.Text = ""; return; }
            preview.Text = L10n.Get("TaskFlow.Loading");
            using var load = CancellationTokenSource.CreateLinkedTokenSource(cancellation);
            activePreview = load;
            try
            {
                await Task.Delay(80, load.Token);
                var diff = await Task.Run(() => TaskGit.DiffAsync(repo.Root, file, baseline, load.Token), load.Token);
                if (!load.IsCancellationRequested && ReferenceEquals(list.SelectedItem, file)) preview.Text = diff;
            }
            catch (Exception exception)
            {
                if (!load.IsCancellationRequested && ReferenceEquals(list.SelectedItem, file)) preview.Text = exception.Message;
            }
            finally { if (ReferenceEquals(activePreview, load)) activePreview = null; }
        }

        void Act(Action action)
        {
            try { action(); }
            catch (Exception exception) { Error.Text = exception.Message; Error.IsVisible = true; }
        }
    }

    private static void OpenUri(Uri uri)
    {
        using var browser = Process.Start(new ProcessStartInfo(uri.AbsoluteUri) { UseShellExecute = true });
    }
}
