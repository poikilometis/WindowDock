using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Input.Platform;
using Avalonia.Layout;
using Avalonia.Media;
using System.Runtime.Versioning;

namespace WindowDock;

[SupportedOSPlatform("windows")]
internal sealed class HookTestWindow : EditorWindow
{
    internal bool Started { get; private set; }

    internal HookTestWindow(MainWindow host, string project, IReadOnlyList<HookProvider> providers, RuntimePanel? panel)
        : base(L10n.Get("HookTest.Title"), 700, 470, L10n.Get("BasicDialogs.Close"))
    {
        Note(project);
        var previous = host.ActiveHookTest is { } test && AgentResume.SameDirectory(test.Project, project) ? test : null;
        var agents = Choices(providers.Select(provider => new Choice<HookProvider>(provider, provider.Name)),
            provider => provider == previous?.Provider || previous is null && provider == providers[0]);
        agents.SelectedIndex = Math.Max(0, agents.SelectedIndex);
        Field(L10n.Get("SessionDialogs.Agent"), agents);
        var selected = previous?.ExpectedPanelId ?? panel?.Id;
        var destinations = new[] { new Choice<string?>(null, L10n.Get("HookTest.DetectWindow")) }
            .Concat(host.Session.Panels.Where(candidate => TerminalAccess.IsTerminal(candidate.Record))
                .Select(candidate => new Choice<string?>(candidate.Id, candidate.Caption)));
        var windows = Choices(destinations, id => id == selected);
        windows.SelectedIndex = Math.Max(0, windows.SelectedIndex);
        Field(L10n.Get("SessionDialogs.SelectAPanel"), windows);
        Note(L10n.Get("HookTest.TerminalHelp"));
        var copy = DockControls.Button(L10n.Get("HookTest.CopyCommand"), "check", primary: true);
        var observe = DockControls.Button(L10n.Get("HookTest.ObserveAgent"), "bell");
        Body.Children.Add(new WrapPanel { ItemSpacing = 8, LineSpacing = 6, Children = { copy, observe } });
        var result = DockControls.Note("");
        result.FontWeight = FontWeight.Medium;
        AutomationProperties.SetLiveSetting(result, AutomationLiveSetting.Polite);
        var detected = DockControls.Note("");
        Body.Children.Add(new StackPanel { Spacing = 3, Children = { result, detected } });
        void Refresh()
        {
            var current = host.ActiveHookTest;
            result.IsVisible = current is not null && AgentResume.SameDirectory(current.Project, project);
            result.Text = result.IsVisible ? L10n.Format("HookTest.Status", current!.Provider.Name, current.Status) : "";
            detected.IsVisible = result.IsVisible && current!.EventReceived;
            detected.Text = !detected.IsVisible ? "" : current!.Panel is { } target
                ? L10n.Format("HookTest.ReceivedWithPanel", target.Caption) : L10n.Get("HookTest.Received");
        }
        Refresh();
        host.HookTestChanged += Refresh;
        Closed += (_, _) => host.HookTestChanged -= Refresh;
        void ResetActions(bool enabled) => copy.IsEnabled = observe.IsEnabled = enabled;
        async Task StartAsync(bool command)
        {
            ResetActions(false);
            Error.IsVisible = false;
            try
            {
                var provider = Value<HookProvider>(agents);
                var expected = Value<string?>(windows);
                _ = HookVerification.ConfiguredCommand(provider, project, RuntimePaths.Executable);
                Guid? correlation = command ? Guid.NewGuid() : null;
                if (correlation is { } id)
                {
                    if (PresentationHost.Clipboard is not { } clipboard)
                        throw new InvalidOperationException(L10n.Get("HookTest.ClipboardUnavailable"));
                    await clipboard.SetTextAsync(HookVerification.TerminalCommand(provider, project, id, RuntimePaths.Executable));
                    if (!PresentationHost.IsVisible) return;
                }
                host.BeginHookTest(provider, project, expected, correlation);
                Started = true;
                MarkAccepted();
            }
            catch (Exception exception)
            {
                Error.Text = exception.Message;
                Error.IsVisible = true;
            }
            finally { ResetActions(true); }
        }
        copy.Click += async (_, _) => await StartAsync(command: true);
        observe.Click += async (_, _) => await StartAsync(command: false);
    }
}
