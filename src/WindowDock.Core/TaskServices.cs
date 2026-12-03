using System.Globalization;
using System.Net.Http.Json;
using System.Text.Json;

namespace WindowDock;

internal sealed record TaskIssueLink(string Provider, string Scope, string Id, Uri Url);
internal sealed record TaskIssueInfo(string Name, Uri Url, string? Branch);
internal sealed record TaskCheck(string Name, string State, Uri? Url)
{
    internal bool Failed => State is "FAILURE" or "ERROR" or "TIMED_OUT" or "ACTION_REQUIRED" or "STARTUP_FAILURE";
    internal string StatusLabel => Failed ? "TaskFlow.Failed" : State switch
    {
        "SUCCESS" or "NEUTRAL" or "SKIPPED" => "TaskFlow.Passed",
        "CANCELLED" or "STALE" => "TaskFlow.CancelledCheck",
        _ => "TaskFlow.Pending"
    };
}
internal sealed record TaskPullRequest(int Number, string Title, Uri Url, string Head, string Review, IReadOnlyList<TaskCheck> Checks);

internal static class TaskServices
{
    private static readonly HttpClient Linear = new(new HttpClientHandler { AllowAutoRedirect = false })
        { Timeout = TimeSpan.FromSeconds(15), MaxResponseContentBufferSize = 128 * 1024 };

    internal static TaskIssueLink? ParseTaskLink(string? value)
    {
        if (value is not { Length: > 0 and <= 2048 } || HttpsLink(value) is not { } link) return null;
        var path = LinkPath(link);
        if (Host(link, "github.com") && path.Length == 4 && path[2] == "issues" &&
            ValidGitHubName(path[0]) && ValidGitHubName(path[1]) &&
            int.TryParse(path[3], NumberStyles.None, CultureInfo.InvariantCulture, out var number) && number > 0)
            return new("github", path[0] + "/" + path[1], number.ToString(CultureInfo.InvariantCulture), link);
        if (Host(link, "linear.app") && path.Length is 3 or 4 && path[0].Length > 0 && path[1] == "issue" && IsLinearId(path[2]))
            return new("linear", path[0], path[2], link);
        return null;
    }

    internal static Uri? HttpsLink(string? text) => Uri.TryCreate(text, UriKind.Absolute, out var uri) &&
        uri.Scheme == Uri.UriSchemeHttps && uri.UserInfo.Length == 0 ? uri : null;

    internal static string? ParseGitHubRemote(string remote)
    {
        const string scp = "git@github.com:";
        string? path = null;
        if (remote.StartsWith(scp, StringComparison.OrdinalIgnoreCase)) path = remote[scp.Length..];
        else if (Uri.TryCreate(remote, UriKind.Absolute, out var uri) && Host(uri, "github.com") &&
            uri.Scheme is "https" or "ssh") path = uri.AbsolutePath;
        if (path is null) return null;
        var names = path.Trim('/').Split('/');
        if (names.Length != 2) return null;
        if (names[1].EndsWith(".git", StringComparison.OrdinalIgnoreCase)) names[1] = names[1][..^4];
        return names.All(ValidGitHubName) ? string.Join('/', names) : null;
    }

    internal static async Task<TaskIssueInfo> LookupIssueAsync(TaskIssueLink issue, string directory, string? linearToken,
        CancellationToken token = default)
    {
        if (issue.Provider == "github")
        {
            using var document = await GitHubAsync(directory, ["issue", "view", issue.Url.AbsoluteUri, "--json", "title,url"], token);
            var title = Text(document.RootElement, "title");
            if (title.Length == 0 || !SameIssue(issue, ParseTaskLink(Text(document.RootElement, "url"))))
                throw new InvalidOperationException(L10n.Get("TaskFlow.IssueNotFound"));
            return new(title, issue.Url, null);
        }

        linearToken = (string.IsNullOrWhiteSpace(linearToken) ? Environment.GetEnvironmentVariable("WINDOWDOCK_LINEAR_API_KEY") : linearToken)?.Trim();
        if (linearToken is not { Length: > 0 and <= 1024 } || linearToken.Any(character => character < '!' || character > '~'))
            throw new InvalidOperationException(L10n.Get("TaskFlow.LinearTokenRequired"));
        using var request = new HttpRequestMessage(HttpMethod.Post, "https://api.linear.app/graphql");
        request.Headers.Add("Authorization", linearToken);
        request.Content = JsonContent.Create(new
        {
            query = "query Task($id: String!) { issue(id: $id) { title url gitBranchName } }",
            variables = new { id = issue.Id }
        });
        using var response = await Linear.SendAsync(request, token);
        if (!response.IsSuccessStatusCode)
            throw new InvalidOperationException(L10n.Format("TaskFlow.LinearFailure", (int)response.StatusCode));
        using var json = JsonDocument.Parse(await response.Content.ReadAsByteArrayAsync(token));
        return ParseLinearIssue(issue, json.RootElement);
    }

    internal static TaskIssueInfo ParseLinearIssue(TaskIssueLink issue, JsonElement root)
    {
        if (root.ValueKind != JsonValueKind.Object ||
            root.TryGetProperty("errors", out var errors) && errors.ValueKind == JsonValueKind.Array && errors.GetArrayLength() > 0 ||
            !root.TryGetProperty("data", out var data) || data.ValueKind != JsonValueKind.Object ||
            !data.TryGetProperty("issue", out var match) || match.ValueKind != JsonValueKind.Object ||
            ParseTaskLink(Text(match, "url")) is not { Provider: "linear" } canonical ||
            !SameIssue(issue, canonical) || Text(match, "title") is not { Length: > 0 } title)
            throw new InvalidOperationException(L10n.Get("TaskFlow.IssueNotFound"));
        return new(title, canonical.Url, Text(match, "gitBranchName"));
    }

    internal static async Task<TaskPullRequest> PullRequestAsync(TaskRepository repo, CancellationToken token = default)
    {
        if (repo.GitHubRepository is not { } slug || repo.Branch == "HEAD")
            throw new InvalidOperationException(L10n.Get("TaskFlow.GitHubUnavailable"));
        var target = slug;
        var number = await FindPullRequestNumberAsync(repo, slug, target, token);
        if (number is null && await TaskGit.GitHubRemoteAsync(repo.Root, "upstream", token) is { } upstream &&
            !upstream.Equals(slug, StringComparison.OrdinalIgnoreCase))
        {
            target = upstream;
            number = await FindPullRequestNumberAsync(repo, slug, target, token);
        }
        if (number is null) throw new InvalidOperationException(L10n.Get("TaskFlow.NoPullRequest"));
        const string fields = "number,title,url,headRefOid,headRefName,headRepository,headRepositoryOwner,reviewDecision,statusCheckRollup";
        using var document = await GitHubAsync(repo.Root,
            ["pr", "view", "--repo", "github.com/" + target, "--json", fields, "--", number.Value.ToString(CultureInfo.InvariantCulture)], token);
        var pull = ParsePullRequest(document.RootElement, repo, slug, target);
        if (pull.Number != number) throw new InvalidOperationException(L10n.Get("TaskFlow.PullRequestMismatch"));
        return pull;
    }

    private static async Task<int?> FindPullRequestNumberAsync(TaskRepository repo, string slug, string target, CancellationToken token)
    {
        const string fields = "number,state,headRefOid,headRefName,headRepository,headRepositoryOwner";
        using var document = await GitHubAsync(repo.Root,
            ["pr", "list", "--repo", "github.com/" + target, "--head=" + repo.Branch, "--state", "all", "--limit", "30",
                "--json", fields], token);
        return FindPullRequestNumber(document.RootElement, repo, slug);
    }

    internal static int? FindPullRequestNumber(JsonElement results, TaskRepository repo, string slug)
    {
        if (results.ValueKind != JsonValueKind.Array) return null;
        return results.EnumerateArray().Where(item => MatchesHead(item, repo, slug))
            .Select(item => new { Number = PullNumber(item), State = Text(item, "state"), Head = Text(item, "headRefOid") })
            .Where(item => item.Number is not null).OrderByDescending(item => item.State == "OPEN")
            .ThenByDescending(item => item.Head.Equals(repo.Head, StringComparison.OrdinalIgnoreCase))
            .ThenByDescending(item => item.Number).FirstOrDefault()?.Number;
    }

    private static bool MatchesHead(JsonElement root, TaskRepository repo, string slug)
    {
        if (root.ValueKind != JsonValueKind.Object) return false;
        var owner = root.TryGetProperty("headRepositoryOwner", out var ownerNode) ? Text(ownerNode, "login") : "";
        var repository = root.TryGetProperty("headRepository", out var repoNode) ? Text(repoNode, "name") : "";
        return (owner + "/" + repository).Equals(slug, StringComparison.OrdinalIgnoreCase) &&
            Text(root, "headRefName").Equals(repo.Branch, StringComparison.Ordinal);
    }

    internal static TaskPullRequest ParsePullRequest(JsonElement root, TaskRepository repo, string slug, string? target = null)
    {
        var head = Text(root, "headRefOid");
        if (!MatchesHead(root, repo, slug) || !TaskGit.IsCommitId(head) || PullNumber(root) is not { } number ||
            HttpsLink(Text(root, "url")) is not { } url || !Host(url, "github.com") ||
            LinkPath(url) is not [var owner, var repository, "pull", var segment] ||
            !(owner + "/" + repository).Equals(target ?? slug, StringComparison.OrdinalIgnoreCase) ||
            segment != number.ToString(CultureInfo.InvariantCulture))
            throw new InvalidOperationException(L10n.Get("TaskFlow.PullRequestMismatch"));
        var checks = new List<TaskCheck>();
        if (root.TryGetProperty("statusCheckRollup", out var rollup) && rollup.ValueKind == JsonValueKind.Array)
        {
            foreach (var check in rollup.EnumerateArray())
            {
                var name = Text(check, "name");
                if (name.Length == 0) name = Text(check, "context");
                var state = Text(check, "conclusion");
                if (state.Length == 0) state = Text(check, "state");
                if (state.Length == 0) state = Text(check, "status");
                var link = HttpsLink(Text(check, "detailsUrl")) ?? HttpsLink(Text(check, "targetUrl"));
                if (name.Length > 0) checks.Add(new(name, state, link));
            }
        }
        return new(number, Text(root, "title"), url, head, Text(root, "reviewDecision"), checks);
    }

    private static async Task<JsonDocument> GitHubAsync(string directory, string[] arguments, CancellationToken token)
    {
        var gh = TaskProcesses.FindExecutable("gh") ?? throw new InvalidOperationException(L10n.Get("TaskFlow.GitHubCliMissing"));
        var result = await TaskProcesses.RunAsync(gh, directory, arguments, true, 256 * 1024, TimeSpan.FromSeconds(15), token);
        if (result.ExitCode != 0) throw new InvalidOperationException(L10n.Format("TaskFlow.GitHubError", result.Error.Trim()));
        if (result.OutputTruncated) throw new IOException(L10n.Get("TaskFlow.OutputTooLarge"));
        return JsonDocument.Parse(result.Output);
    }

    private static int? PullNumber(JsonElement node) => node.ValueKind == JsonValueKind.Object &&
        node.TryGetProperty("number", out var number) && number.ValueKind == JsonValueKind.Number &&
        number.TryGetInt32(out var id) && id > 0 ? id : null;
    private static string[] LinkPath(Uri uri) => uri.AbsolutePath[1..].TrimEnd('/').Split('/');
    private static bool SameIssue(TaskIssueLink expected, TaskIssueLink? actual) => actual is not null &&
        expected.Provider == actual.Provider && expected.Scope.Equals(actual.Scope, StringComparison.OrdinalIgnoreCase) &&
        expected.Id.Equals(actual.Id, StringComparison.OrdinalIgnoreCase);
    private static string Text(JsonElement node, string key) => node.ValueKind == JsonValueKind.Object &&
        node.TryGetProperty(key, out var value) && value.ValueKind == JsonValueKind.String ? value.GetString() ?? "" : "";
    private static bool Host(Uri uri, string host) => uri.IsDefaultPort && uri.IdnHost.Equals(host, StringComparison.OrdinalIgnoreCase);
    private static bool ValidGitHubName(string name) => name is { Length: > 0 and <= 100 } && name is not ("." or "..") &&
        name.All(c => char.IsAsciiLetterOrDigit(c) || c is '.' or '_' or '-');
    private static bool IsLinearId(string value)
    {
        var index = value.LastIndexOf('-');
        return value is { Length: > 2 and <= 96 } && index > 0 && index < value.Length - 1 &&
            value[..index].All(c => char.IsAsciiLetterOrDigit(c) || c == '-') && value[(index + 1)..].All(char.IsAsciiDigit);
    }
}
