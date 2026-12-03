using Avalonia.Controls;
using Avalonia.Platform.Storage;

namespace WindowDock;

internal sealed partial class MainWindow
{
    private static FilePickerFileType TemplateFileType() => new(L10n.Get("Snapshots.TemplateFile")) { Patterns = ["*.json"] };

    private MenuItem WorkspaceSnapshotsMenu() => Group(L10n.Get("Snapshots.Menu"),
    [
        AsyncItem(L10n.Get("Snapshots.Save"), SaveWorkspaceSnapshotAsync),
        AsyncItem(L10n.Get("Snapshots.Open"), BrowseWorkspaceSnapshotsAsync),
        new Separator(),
        AsyncItem(L10n.Get("Snapshots.ExportTemplate"), ExportWorkspaceTemplateAsync),
        AsyncItem(L10n.Get("Snapshots.ImportTemplate"), ImportWorkspaceTemplateAsync)
    ]);

    private async Task SaveWorkspaceSnapshotAsync()
    {
        var name = await AskNameAsync(L10n.Get("Snapshots.Save"), Session.Current.Name);
        if (name is null) return;
        var snapshot = Session.CaptureWorkspaceSnapshot(name);
        await Task.Run(() => WorkspaceSnapshots.Save(snapshot));
        if (!closing) SetStatus(L10n.Format("Snapshots.Saved", name));
    }

    private async Task BrowseWorkspaceSnapshotsAsync()
    {
        var snapshots = await Task.Run(WorkspaceSnapshots.List);
        if (closing) return;
        var dialog = new SnapshotLibraryWindow(this, snapshots);
        if (await ShowEditorAsync(dialog) && dialog.Selected is { } snapshot)
            Session.RestoreWorkspaceSnapshot(snapshot, dialog.TabId, SnapshotDisplays().Select(display => display.Value).ToHashSet());
    }

    private async Task ExportWorkspaceTemplateAsync()
    {
        var template = WorkspaceTemplates.Create(Session.Config);
        var file = await StorageProvider.SaveFilePickerAsync(new()
        {
            Title = L10n.Get("Snapshots.ExportTemplate"), SuggestedFileName = "windowdock-template", DefaultExtension = "json",
            FileTypeChoices = [TemplateFileType()]
        });
        if (file is null) return;
        using (file)
        {
            var path = file.TryGetLocalPath() ?? throw new IOException(L10n.Get("Snapshots.LocalFileRequired"));
            await Task.Run(() => Store.Write(path, template));
        }
        SetStatus(L10n.Get("Snapshots.Exported"));
    }

    private async Task ImportWorkspaceTemplateAsync()
    {
        var files = await StorageProvider.OpenFilePickerAsync(new()
        {
            Title = L10n.Get("Snapshots.ImportTemplate"), AllowMultiple = false, FileTypeFilter = [TemplateFileType()]
        });
        if (files.FirstOrDefault() is not { } file) return;
        WorkspaceTemplate template;
        using (file)
        {
            var path = file.TryGetLocalPath() ?? throw new IOException(L10n.Get("Snapshots.LocalFileRequired"));
            template = await Task.Run(() => WorkspaceTemplates.Read(path));
        }
        var dialog = new TemplateImportWindow(template, SnapshotDisplays());
        if (await ShowEditorAsync(dialog) && dialog.Result is { } result) Session.ImportWorkspaceTemplate(result);
    }

    private IReadOnlyList<Choice<string>> SnapshotDisplays() => Screens.All.Select((display, index) => new Choice<string>(ScreenKey(display),
        string.IsNullOrWhiteSpace(display.DisplayName) ? L10n.Format("Workflow.DisplayNumber", index + 1) : display.DisplayName))
        .ToArray();
}
