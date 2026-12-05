# Windows compatibility testing

Use a spare WindowDock profile and a disposable window for each case. Record the Windows build, app version, graphics driver, monitor scale, and input method when they affect the result. Run both the embedded and linked modes where available. Keeping the same target window makes the results easier to compare.

## Save a report

From the folder containing `WindowDock.exe`, run this PowerShell command after reproducing the issue.

```powershell
$report = Start-Process -FilePath '.\WindowDock.exe' -WindowStyle Hidden -Wait -PassThru `
  -ArgumentList @('--window-diagnostics', '.\windowdock-compatibility.json')
$report.ExitCode
```

Exit code `0` means the JSON file was written. Use a new filename for each capture. The command keeps any existing file at that path. The default report includes up to 256 visible-style top-level windows. Add `--hwnd` and the target's hexadecimal or decimal handle to report one window, including an already embedded child. For example, replace the argument list with `@('--window-diagnostics', '.\windowdock-target.json', '--hwnd', '0x1234')` after looking up the current handle in Spy++. Handles can change when an application recreates a window.

The report contains executable basenames, Win32 class names, current window and process identifiers, monitor geometry and DPI, token elevation and integrity levels, keyboard layout metadata, and window state. Window titles, full executable paths, screen contents, typed input, terminal history, and profile data are excluded. Review the report before sharing it because executable and class names can identify running software. WindowDock saves the report to the chosen path and sends no data over the network.

## Test matrix

Windows CI exercises two controlled Win32 windows. One uses legacy DPI awareness and a native Edit control with an associated IME context. The other opts out of redirected DWM bitmaps and uses per-monitor DPI awareness. The test verifies the reported window metadata, preservation of the Edit context through docking and resizing, and restoration of the original owner, geometry, and styles. Download the targeted JSON files from the run's `windows-test-reports` artifact.

The nonredirected fixture also renders through a real DirectComposition surface using the Direct3D 11 WARP software adapter. It checks a different BGRA pixel before docking, while docked and resized, and after restoration. `directcomposition-frames.json` records those pixels and the time for drawing, readback and the completed compositor transaction. Run the fixture on an interactive test desktop.

```powershell
cargo test --locked -p windowdock-windows --test native_windows -- --compatibility-fixture ./artifacts/compatibility-report
```

A helper with a low-integrity token also tries to attach the fixture's higher-integrity window. The test checks the permission message and verifies that the window's owner, position, styles, and visibility stay intact. The runner reports a skip if Windows denies creation of the restricted process because a required privilege is unavailable.

The fixture exercises DPI awareness modes on the runner's display. The multi-monitor and active IME candidate scenarios below use a desktop with those devices and input methods configured. Use an application that renders actual GPU content to reproduce a rendering issue.

| Case | Reproduction | Record |
| --- | --- | --- |
| Standard window | Add a disposable Notepad or Explorer window. Resize the workspace, switch tabs, then remove the window. | Input and scrolling continue to work. Removing the window restores its native frame and placement. |
| Terminal host | Repeat with Windows Terminal and legacy Console Host. Change tabs, resize both directions, and scroll an inactive pane by hovering. | Check for blank frames, stale scrollbars, focus changes, paint delays, and differences between hosts. |
| Mixed DPI | Move the workspace between monitors at different scales, such as 100% and 150%. Repeat with a detached tab on the second display. | Compare the target's DPI awareness, window DPI, and report geometry before and after the move. Check clipping and hit testing near the border. [Microsoft DPI reference](https://learn.microsoft.com/en-us/windows/win32/hidpi/high-dpi-reference) |
| GPU rendering | Add a browser with hardware acceleration enabled or a GPU-rendered editor using sample content. Resize, minimize and restore, and try its popup menus. Repeat as a linked window. | Record whether stale or blank frames follow an action and whether linked mode corrects it. [Win32 window styles](https://learn.microsoft.com/en-us/windows/win32/winmsg/extended-window-styles) |
| Elevated target | Use a disposable window with known higher integrity than WindowDock. Record whether it can be added, focused, or arranged. | Record `reporter_security` and the target's `security`. Expect Windows to restrict actions across integrity levels. [Microsoft integrity model](https://learn.microsoft.com/en-us/windows/win32/secauthz/mandatory-integrity-control) |
| IME composition | With a configured Japanese, Korean, or Chinese IME, type disposable text, open and select a candidate, move to a second monitor, and make another selection. | Verify candidate position, commit behavior, keyboard focus, and whether the same sequence works in linked mode. [Microsoft input method API](https://learn.microsoft.com/en-us/windows/win32/api/imm/nf-imm-immisime) |
| Fullscreen or capture-restricted window | Switch a disposable app from windowed to borderless fullscreen, or use a test app with display affinity enabled. Return it to windowed mode and retry if permitted. | Record `borderless_fullscreen` and `display_affinity` and identify the first failed action. [Microsoft display affinity API](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getwindowdisplayaffinity) |

An observation such as `higher_target_integrity` or `compositor_sensitive_style` flags a condition worth checking. Win32 metadata cannot establish the rendering backend or determine how a particular IME positions its candidate window. A `null` value means Windows could not supply the metadata. `GetDpiForWindow` reports DPI according to the target window's own awareness. [Microsoft window DPI API](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getdpiforwindow)

If embedding leaves a window blank or breaks input, choose **Link without docking** from its panel menu. To recover a pending window, choose **Workspaces → Pending windows → Choose open window** and enable **Link without docking**. This retains the saved role and its settings. WindowDock checks known integrity levels before trying to embed a higher-integrity window. Protected windows may also limit actions in linked mode. Closing WindowDock normally restores embedded windows. After a crash, the recovery journal and guardian can restore them if the application and its profile remain available.

Include exact steps, expected behavior, actual behavior, one targeted JSON report, and whether the issue reproduces in linked mode when filing an issue. The display, GPU, and IME sequences require testing on the affected Windows desktop.
