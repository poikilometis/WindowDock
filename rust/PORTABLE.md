# WindowDock for Windows x64

Extract the full ZIP to a writable Windows folder and run `WindowDock.exe`. The app uses Windows system libraries. The ZIP includes the eleven interface languages, the project hook manifest, and third-party notices.

The default workspace profile is `data/` next to the executable. Use `--data-dir "D:\Profiles\Work"` or set `WINDOWDOCK_DATA_DIR` to keep it elsewhere. Close WindowDock through its own window to save your layout and return docked apps to the desktop.

## Verify the archive

Compare the ZIP's SHA-256 with the value in its accompanying `.sha256` file before extracting it.

```powershell
Get-FileHash -Algorithm SHA256 .\WindowDock-*-rust-win-x64.zip
```

The in-app updater checks GitHub Releases for stable packages with the Rust ZIP filename.

## Migrate a .NET portable installation

Close the existing WindowDock and back up its profile. Extract the Rust ZIP to a separate folder. From that folder, pass the path of the old executable to the migration command.

```powershell
& .\WindowDock.exe --migrate-portable 'D:\Apps\WindowDock\WindowDock.exe' | Out-Host
```

Open the executable at its original path when the command succeeds. The migration keeps that path and the profile so existing hooks and shortcuts still point to WindowDock. If you use a custom profile, keep the same `--data-dir` option or environment variable. The previous program files are saved in the printed `.windowdock-legacy-backup-…\previous` folder next to the profile.

To restore the previous program, close WindowDock, uninstall the Rust package with its default options, and copy the saved program files back into the installation folder. Restore your profile backup if the earlier version needs it.

## Uninstall

Run the following command from the installation folder in Windows PowerShell 5.1 or PowerShell 7. It closes the matching WindowDock process and removes the package files.

```powershell
.\Uninstall-WindowDock.ps1
```

Add `-RemoveData` to remove the default `data/` profile and `-WhatIf` to preview either operation. The uninstaller preserves custom profiles, migration backups, and other files in the folder. Remove project callbacks from the relevant project using **Agent integrations → Remove setup** before uninstalling.

[Source, issues, and release notes](https://github.com/poikilometis/WindowDock)
