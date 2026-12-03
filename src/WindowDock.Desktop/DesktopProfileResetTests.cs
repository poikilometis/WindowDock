using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Interactivity;
using Avalonia.VisualTree;

namespace WindowDock;

internal static class DesktopProfileResetTests
{
    internal static async Task RunAsync(MainWindow main)
    {
        var dialog = new ProfileResetWindow(Store.DirectoryPath);
        var shown = main.ShowEditorAsync(dialog);
        try
        {
            await Task.Delay(60);
            var choices = dialog.GetVisualDescendants().OfType<CheckBox>().ToArray();
            var accept = ButtonFor(dialog, "ProfileReset.Apply");
            DesktopSelfTest.Check(choices.Length == 12 && choices.All(row => row.IsChecked == false) &&
                !accept.IsEnabled && !accept.IsDefault, "Profile reset accepted an unselected or implicit default action.");
            Click(ButtonFor(dialog, "ProfileReset.SelectAll"));
            DesktopSelfTest.Check(choices.All(row => row.IsChecked == true) && accept.IsEnabled,
                "The full profile reset did not select every category.");
            Click(ButtonFor(dialog, "MainWindowCommands.ClearSelection"));
            DesktopSelfTest.Check(choices.All(row => row.IsChecked == false) && !accept.IsEnabled,
                "Clearing the profile reset selection left an active category.");

            choices.Single(row => AutomationProperties.GetName(row) == L10n.Get("ProfileReset.PendingWindows")).IsChecked = true;
            choices.Single(row => AutomationProperties.GetName(row) == L10n.Get("ProfileReset.Layout")).IsChecked = true;
            await Task.Delay(50);
            DesktopSelfTest.Snapshot(dialog, "avalonia-profile-reset.png");
            Click(accept);
            DesktopSelfTest.Check(await shown.WaitAsync(TimeSpan.FromSeconds(4)) &&
                dialog.Result == (ProfileResetOptions.PendingWindows | ProfileResetOptions.Layout),
                "The profile reset returned different categories than the selected checkboxes.");
        }
        finally
        {
            if (dialog.IsVisible) dialog.Close(false);
            await shown;
        }

        var cancelled = new ProfileResetWindow(Store.DirectoryPath);
        var cancellation = main.ShowEditorAsync(cancelled);
        try
        {
            await Task.Delay(60);
            Click(ButtonFor(cancelled, "ProfileReset.SelectAll"));
            Click(ButtonFor(cancelled, "EditorWindow.Cancel"));
            DesktopSelfTest.Check(!await cancellation.WaitAsync(TimeSpan.FromSeconds(4)) &&
                cancelled.Result == ProfileResetOptions.None, "Cancelling the profile reset accepted the selection.");
        }
        finally
        {
            if (cancelled.IsVisible) cancelled.Close(false);
            await cancellation;
        }
        DesktopSelfTest.Pass("Profile reset supports empty, full, and selective choices and requires explicit acceptance.");
    }

    private static Button ButtonFor(Window dialog, string key) => dialog.GetVisualDescendants().OfType<Button>()
        .Single(button => AutomationProperties.GetName(button) == L10n.Get(key));

    private static void Click(Button button) => button.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
}
