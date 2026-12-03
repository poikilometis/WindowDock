using System.Diagnostics;
using System.Text;
using System.Text.Json;
using Avalonia.Controls;
using Avalonia.Input.Platform;
using Avalonia.Layout;

namespace WindowDock;

internal sealed class CloudAgentsWindow : EditorWindow
{
    internal string Repositories { get; private set; } = "";
    internal bool Claude { get; private set; }
    internal CloudAgentResult? Latest { get; private set; }

    internal CloudAgentsWindow(MainWindow host, CloudAgentResult cached, string? selectedId)
        : base(L10n.Get("CloudAgents.Title"), 720, 635)
    {
        var repositories = Input(host.Session.Config.CloudCopilotRepositories ?? "", true);
        repositories.MaxLength = 1200;
        var claude = Check("Claude Managed Agents", host.Session.Config.TrackClaudeCloud);
        var waiting = Check(L10n.Get("AgentServices.WaitingOnly"), false);
        var status = DockControls.Note("");
        var list = new ListBox
        {
            Height = 200,
            ItemTemplate = Rows.Template<CloudAgentItem>(item => Rows.Line(
                item.Title.Length == 0 ? item.Id : item.Title,
                string.Join(" · ", new[] { item.Provider, item.Scope, State(item.State) }.Where(value => value.Length > 0))))
        };
        var fetch = DockControls.Button(L10n.Get("AgentServices.Refresh"), "search");
        var open = DockControls.Button(L10n.Get("AgentServices.OpenSession"), "detach", () => Open(false));
        var pull = DockControls.Button(L10n.Get("AgentServices.OpenPullRequest"), "detach", () => Open(true));
        var result = cached;
        Field(L10n.Get("AgentServices.CopilotRepositories"), repositories);
        Body.Children.Add(claude);
        Note(L10n.Get("AgentServices.CloudHelp"));
        Body.Children.Add(new WrapPanel { ItemSpacing = 8, LineSpacing = 5, Children = { fetch, open, pull } });
        Body.Children.Add(waiting);
        Body.Children.Add(list);
        Body.Children.Add(status);
        var lifetime = new CancellationTokenSource();
        Closed += (_, _) => lifetime.Cancel();

        void SetList(string? selected = null)
        {
            var items = (waiting.IsChecked == true ? result.Items.Where(item => item.NeedsAttention) : result.Items).ToArray();
            list.ItemsSource = items;
            list.SelectedItem = items.FirstOrDefault(item => item.Id == selected) ?? items.FirstOrDefault();
            status.Text = result.Errors.Count > 0 ? string.Join(Environment.NewLine, result.Errors) :
                items.Length == 0 ? L10n.Get("AgentServices.NoCloudAgents") : "";
            UpdateActions();
        }

        void UpdateActions()
        {
            open.IsEnabled = list.SelectedItem is CloudAgentItem { SessionUrl: not null };
            pull.IsEnabled = list.SelectedItem is CloudAgentItem { ResultUrl: not null };
        }

        void Open(bool requestedPull)
        {
            if (list.SelectedItem is not CloudAgentItem item ||
                (requestedPull ? item.ResultUrl : item.SessionUrl) is not { } link) return;
            host.UserAction(() => Process.Start(new ProcessStartInfo(link.AbsoluteUri) { UseShellExecute = true })?.Dispose());
        }

        list.SelectionChanged += (_, _) => UpdateActions();
        list.DoubleTapped += (_, _) => Open(false);
        waiting.IsCheckedChanged += (_, _) => SetList();
        fetch.Click += async (_, _) =>
        {
            fetch.IsEnabled = repositories.IsEnabled = claude.IsEnabled = false;
            status.Text = L10n.Get("AgentServices.Loading");
            try
            {
                using var timeout = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token);
                timeout.CancelAfter(TimeSpan.FromSeconds(15));
                result = await AgentServices.CloudAgentsAsync(repositories.Text, claude.IsChecked == true, timeout.Token);
                if (!lifetime.IsCancellationRequested)
                {
                    Latest = result;
                    SetList((list.SelectedItem as CloudAgentItem)?.Id);
                }
            }
            finally { fetch.IsEnabled = repositories.IsEnabled = claude.IsEnabled = true; }
        };
        repositories.TextChanged += (_, _) => Latest = null;
        claude.IsCheckedChanged += (_, _) => Latest = null;
        Commit = () =>
        {
            var names = AgentServices.Repositories(repositories.Text);
            if (!string.IsNullOrWhiteSpace(repositories.Text) && names.Length == 0)
                throw new InvalidOperationException(L10n.Get("AgentServices.BadRepositories"));
            Repositories = string.Join("\n", names);
            Claude = claude.IsChecked == true;
        };
        SetList(selectedId);
    }

    internal static string State(string value) => L10n.Get("AgentServices.State." + value);
}

internal sealed class WorkspaceMcpWindow : EditorWindow
{
    internal bool Enabled { get; private set; }

    internal WorkspaceMcpWindow(bool enabled) : base(L10n.Get("AgentServices.Mcp"), 640, 385)
    {
        Note(L10n.Get("AgentServices.McpHelp"));
        var allow = Check(L10n.Get("AgentServices.McpEnable"), enabled);
        var json = JsonSerializer.Serialize(new
        {
            servers = new { windowdock = new { type = "stdio", command = RuntimePaths.Executable, args = new[] { "--mcp", "--data-dir", Store.DirectoryPath } } }
        }, new JsonSerializerOptions { WriteIndented = true });
        var text = Input(json, true);
        text.IsReadOnly = true;
        text.MinHeight = 120;
        Field(L10n.Get("AgentServices.McpConfig"), text);
        var copy = DockControls.Button(L10n.Get("AgentServices.Copy"), "", async () =>
        {
            if (PresentationHost.Clipboard is { } clipboard) await clipboard.SetTextAsync(json);
        });
        Body.Children.Add(allow);
        Body.Children.Add(copy);
        Commit = () => Enabled = allow.IsChecked == true;
    }
}

internal sealed class ProjectSummaryWindow : EditorWindow
{
    private sealed record Scope(string Name, string? Project, string? Tab);
    internal string Model { get; private set; } = "";

    internal ProjectSummaryWindow(MainWindow host) : base(L10n.Get("AgentServices.Summary"), 735, 685)
    {
        var session = host.Session;
        var scopes = new[] { new Scope(session.Current.Name, null, session.SelectedWorkspace) }
            .Concat(session.Config.Projects.Select(project => new Scope(project.Name, project.Id, null))).ToArray();
        var scope = Choices(scopes.Select(item => new Choice<Scope>(item, item.Name)), item => item == scopes[0]);
        var model = Input(session.Config.OllamaModel ?? "");
        model.MaxLength = 128;
        var events = Check(L10n.Get("AgentServices.IncludeEvents"), true);
        var changes = Check(L10n.Get("AgentServices.IncludeChanges"), true);
        var context = Input("", true);
        context.Height = 125;
        context.MaxLength = 16000;
        var answer = Input("", true);
        answer.Height = 145;
        answer.IsReadOnly = true;
        var inspect = DockControls.Button(L10n.Get("AgentServices.Preview"), "search");
        var generate = DockControls.Button(L10n.Get("AgentServices.Generate"), "check", primary: true);
        generate.IsEnabled = false;
        var lifetime = new CancellationTokenSource();
        Closed += (_, _) => lifetime.Cancel();
        Field(L10n.Get("AgentServices.SummaryScope"), scope);
        Field(L10n.Get("AgentServices.Model"), model);
        Body.Children.Add(events);
        Body.Children.Add(changes);
        Body.Children.Add(new WrapPanel { ItemSpacing = 8, LineSpacing = 5, Children = { inspect, generate } });
        Field(L10n.Get("AgentServices.Context"), context);
        Field(L10n.Get("AgentServices.Result"), answer);
        Note(L10n.Get("AgentServices.OllamaHelp"));

        void Update() => generate.IsEnabled = inspect.IsEnabled && !string.IsNullOrWhiteSpace(model.Text)
            && !string.IsNullOrWhiteSpace(context.Text);
        void Proceed(bool enabled)
        {
            inspect.IsEnabled = scope.IsEnabled = model.IsEnabled = events.IsEnabled = changes.IsEnabled = context.IsEnabled = enabled;
            Update();
        }
        void Invalidate() { context.Text = ""; answer.Text = ""; Update(); }
        events.IsCheckedChanged += (_, _) => Invalidate();
        changes.IsCheckedChanged += (_, _) => Invalidate();
        scope.SelectionChanged += (_, _) => Invalidate();
        model.TextChanged += (_, _) => Update();
        context.TextChanged += (_, _) => Update();
        inspect.Click += async (_, _) => await RunAsync(async () =>
        {
            var selection = Value<Scope>(scope);
            var panels = session.Panels.Where(panel => selection.Project is { } pid
                ? panel.ProjectId == pid : panel.WorkspaceId == selection.Tab).ToArray();
            var ids = panels.Select(panel => panel.Id).ToHashSet();
            var lines = new StringBuilder(selection.Name).AppendLine();
            if (events.IsChecked == true)
                foreach (var item in session.InboxEntries(DateTime.UtcNow).Where(item =>
                    (item.PanelId is { } id && ids.Contains(id)) || (selection.Project is not null && item.ProjectKey == selection.Project)).Take(40))
                    lines.Append(item.ReceivedUtc.ToString("u")).Append(" · ").Append(item.ProjectLabel ?? item.PanelLabel).Append(" · ")
                        .AppendLine(CloudAgentsWindow.State(item.Status));
            if (changes.IsChecked == true)
            {
                var commands = session.Config.Projects.FirstOrDefault(project => project.Id == selection.Project)?.Commands;
                var folders = panels.Select(session.GitFolder).Concat(commands?.Select(command => command.Directory) ?? [])
                    .OfType<string>().Where(directory => directory.Length > 0).Distinct().Take(8).ToArray();
                var checkedOut = await Task.WhenAll(folders.Select(folder => session.Git.FindAsync(folder)));
                foreach (var checkout in checkedOut.OfType<GitCheckout>().DistinctBy(item => item.Current.Path))
                {
                    lines.AppendLine(checkout.Detail);
                    var baseline = commands?.FirstOrDefault(command => GitWorktrees.SamePath(command.Directory, checkout.Current.Path))?.TaskBaseCommit;
                    var files = await TaskGit.WorktreeChangesAsync(checkout.Current.Path, baseline, lifetime.Token);
                    foreach (var file in files.Take(75))
                        lines.Append(file.IsNew || file.IsUntracked ? "+ " : "~ ").AppendLine(file.Path);
                }
            }
            if (!lifetime.IsCancellationRequested) context.Text = lines.ToString()[..Math.Min(16000, lines.Length)];
        });
        generate.Click += async (_, _) => await RunAsync(async () =>
        {
            using var timeout = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token);
            timeout.CancelAfter(TimeSpan.FromSeconds(90));
            var summary = await AgentServices.SummarizeAsync(model.Text!.Trim(), context.Text!, timeout.Token);
            if (!lifetime.IsCancellationRequested) answer.Text = summary;
        });
        Commit = () => Model = model.Text?.Trim() ?? "";

        async Task RunAsync(Func<Task> action)
        {
            Proceed(false);
            Error.IsVisible = false;
            try { await action(); }
            catch (Exception exception) when (exception is HttpRequestException or JsonException or IOException or InvalidDataException or
                InvalidOperationException or OperationCanceledException or System.ComponentModel.Win32Exception or TimeoutException or UnauthorizedAccessException)
            {
                if (lifetime.IsCancellationRequested) return;
                Error.Text = L10n.Format("AgentServices.RequestFailed", "Ollama", exception.Message);
                Error.IsVisible = true;
            }
            finally { if (!lifetime.IsCancellationRequested) Proceed(true); }
        }
    }
}
