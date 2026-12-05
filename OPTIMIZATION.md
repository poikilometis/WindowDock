# Performance notes

## Native Rust build

WindowDock batches foreign-window moves with `DeferWindowPos`. It synchronizes pane positions in the native Windows move loop and clips the visible viewport without resizing or rescaling partly visible windows. Wallpaper decoding runs off the UI thread, and the worker drops obsolete requests when the active background changes. Windows Terminal pane selection uses a worker with a bounded wait; repeated notification clicks retain the most recent pending destination.

WindowDock reuses native tab and panel controls as their captions and positions change. Moving the host reuses the buffer for screen coordinates. Animation invalidates the visible controls that use flowing gradients. Background autosave keeps one profile write in flight, and the inbox acknowledges pending callbacks after their shared write completes.

The Unix desktop refreshes window discovery on demand and operates on the last snapshot while users type or switch views. Agent sockets wait on workers, coalesce inbox persistence after a batch, and wake the interface only when an event arrives. Read-only MCP responses use cached summaries rebuilt on workspace or agent changes. X11 caches the desktop compositor capability between scans.

Run `./build.ps1 -Test -Publish` to exercise geometry, focus-preserving scrolling, recovery, local agent delivery, and portable installation using isolated Windows fixtures. Comparing end-to-end speed against 0.3.0 requires the same workload and display configuration on both builds.

## X11 discovery and layout benchmarks

X11 now sends independent metadata requests in batches of 32 windows. It reads current window attributes, ownership, titles, and bounds on every scan. Window changes still verify the live target's identity before applying a move or attaching it to a board.

The table gives p50 and p95 in milliseconds. Each cell reports the median of the corresponding percentiles across three runs with Rust 1.100.1 in release mode on Ubuntu 26.04 x64 under WSL2. The host CPU was an AMD Ryzen 9 9950X. The private 1600 × 900 Xvfb server ran without a window manager. One X11 client created disposable windows, using an EWMH UTF-8 title for three quarters and `WM_NAME` for the rest. The first-scan sample starts after the backend connects and includes observing windows for the first time. The repeated scan uses the same connection and does a fresh read of window metadata. Each run takes 32 first-scan samples and 96 repeated-scan samples per window count.

| Windows | First scan before | First scan batched | Repeated scan before | Repeated scan batched |
| ---: | ---: | ---: | ---: | ---: |
| 8 | 3.55 / 3.74 | 1.17 / 1.34 | 3.01 / 3.24 | 0.57 / 0.66 |
| 20 | 8.50 / 8.90 | 2.39 / 2.59 | 7.27 / 7.63 | 0.99 / 1.10 |
| 64 | 26.83 / 28.06 | 7.20 / 7.69 | 22.67 / 23.79 | 2.57 / 2.78 |

The shared layout benchmark cycles through 1920 × 1080, 1100 × 720, and 1440 × 900 viewports, using the Unix workspace's 220 × 120 minimum tile size and 8-unit gap. The custom layout uses a balanced split tree with one panel per leaf. Each run takes 96 timed batches of 384 plans per case. The table gives p50 and p95 of the mean time per plan in microseconds, using the median of three runs.

| Panels | Grid | Adaptive | Custom split |
| ---: | ---: | ---: | ---: |
| 8 | 0.153 / 0.175 | 0.154 / 0.180 | 0.164 / 0.190 |
| 20 | 0.237 / 0.268 | 0.230 / 0.257 | 0.382 / 0.409 |
| 25 | 0.269 / 0.296 | 0.260 / 0.289 | 0.483 / 0.513 |

From a checkout, run the layout benchmark directly. On Linux, launch discovery on a fresh Xvfb display with `xvfb-run` and `xauth`. Both commands print one JSON record per case.

```sh
cargo test --locked --release -p windowdock-layout --test performance \
  profile_workspace_layout -- --ignored --nocapture --test-threads=1

env -u WAYLAND_DISPLAY -u SWAYSOCK -u XDG_SESSION_TYPE \
  xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp -extension GLX' sh -c '
    export WINDOWDOCK_X11_TEST_DISPLAY="$DISPLAY"
    cargo test --locked --release -p windowdock-linux profile_x11_discovery \
      -- --ignored --nocapture --test-threads=1
  '
```

## X11 board repaint benchmark

When docking a group, WindowDock attaches the first guest, then requests withdrawal for the remaining eligible windows together. The first guest can paint while the rest are being prepared. The backend keeps each guest's recovery snapshot and checks its live identity again before reparenting it. One declined placement leaves other placements eligible to proceed.

The opt-in workload opens disposable terminal-like X11 windows in a private Xvfb desktop with Openbox. It measures input-to-pixel latency for workspace selection, initial docking, and applying a wider board layout. Each guest paints a marker containing its current frame number and drawable size. The `picom` mode reads the Composite Overlay Window from Picom's XRender backend. The `none` mode reads the X server's root window. The elapsed time includes local input dispatch and polling. The terminal-like fixture measures its own redraw path, up to pixels readable on the virtual display.

The table gives p50 and p95 in milliseconds. Each cell reports the median of those percentiles from three runs of 30 samples after four warmups. The builds used Rust 1.100.1 in release mode on Ubuntu 26.04.1 x64 under WSL2, an AMD Ryzen 9 9950X, Openbox 3.6.1 and, for overlay readback, Picom 12.5. The baseline uses the sequential docking path at `5134bbf`.

| Pixel readback | Windows | First dock frame before | First dock frame after | All dock frames before | All dock frames after |
| --- | ---: | ---: | ---: | ---: | ---: |
| Openbox root window | 8 | 18.91 / 20.54 | 26.50 / 28.98 | 103.32 / 104.70 | 45.45 / 47.10 |
| Openbox root window | 12 | 18.61 / 21.33 | 31.45 / 34.74 | 152.58 / 156.03 | 55.66 / 59.18 |
| Picom overlay | 8 | 23.12 / 25.44 | 36.06 / 38.43 | 113.67 / 115.95 | 57.13 / 59.05 |
| Picom overlay | 12 | 22.31 / 25.89 | 43.16 / 58.19 | 164.01 / 166.71 | 68.19 / 72.17 |

With Picom and 12 guests, applying the wider layout reaches the last frame in 26.54 / 31.71 ms, compared with 26.11 / 29.43 ms before. A separate syscall trace of one 12-guest dock recorded 13 ten-millisecond withdrawal waits before the change and three after it. The table uses samples collected without tracing.

```sh
cargo build --locked --release -p windowdock-desktop
/usr/bin/python3 rust/crates/windowdock-desktop/tests/linux_repaint.py \
  target/release/windowdock --windows 12 --samples 30 --warmup 4 --compositor picom
```

Install the X11 and D-Bus [localization fixture dependencies](docs/LOCALIZATION.md#checks), `libxtst6`, `libxcomposite1`, and `picom` for compositor readback. The script starts and closes its own processes and writes one JSON record per run.

## Historical .NET builds

### 0.3.0 workspace and native audit

The built-in Windows workload used eight disposable windows with .NET 10.0.15. The baseline is one run at `a096a63`. The audited results are medians across three runs on the same machine.

| Workload | Baseline | Audited |
| --- | ---: | ---: |
| Time to process handlers for 24 consecutive tab selections | 2,097 ms | 16 ms |
| Native geometry settling after resize, mean of 20 cycles | 102 ms | 96 ms |
| Native geometry settling after resize, p95 | 152 ms | 126 ms |
| Capture eight windows | 439 ms | 423 ms |
| Longest native synchronization during the resize run | 137 ms | 90 ms |

Tab selection now lets consecutive events share the next native layout pass. The tab-selection row measures the batched handlers and excludes the final paint. The resize rows wait for the fixture HWNDs to reach their final geometry. Results vary with display setup, target applications, and machine load.

### Earlier measurements

The private 3.3 development build (before public 0.1.0 versioning) compared the same built-in scenario on one Windows machine, using .NET 10.0.15 and eight disposable fixture applications. User windows and data were excluded. These are measurements from that run, not a performance guarantee for other hardware or target applications.

| Scenario | 3.2 baseline | Optimized |
| --- | ---: | ---: |
| 300 agent status events, total handler time | 3,912 ms | 2.05 ms |
| File writes in those event handlers | 600 | 0 |
| Grid recalculations in those event handlers | 300 | 0 |
| Allocations during 300 background polls | 8,527 KiB | 52 KiB |
| Time for those polls | 5.13 ms | 0.44 ms |
| 24 tab switches, total | 657 ms | 393 ms |
| File writes in switch handlers | 46 | 0 |
| Capture eight windows | 344 ms | 275 ms |
| Geometry settling after maximize/restore, mean of 20 cycles | 114 ms | 85 ms |
| Same resize cycles, p95 | 168 ms | 111 ms |
| Container private memory at end of scenario | 76.4 MiB | 42.1 MiB |

### Implementation at 0.3.0

Status events update only the affected panel and tab indicators. They do not persist transient status or invalidate the entire layout. Four named-pipe listeners accept concurrent notifications.

Autosaves coalesce for 250 ms. The UI takes immutable snapshots; file I/O runs in the background. Ordered snapshots and a shared write gate prevent a late background write from replacing a newer explicit save. Atomic replacement, durable group backups, and recovery journaling before native attachment are retained.

Native placement uses final rectangles in a batch rather than first moving to the previous size. Ordinary host movement updates grouped windows in the Windows move loop. Divider updates coalesce to a frame, selection changes only decoration, and geometry/mask verification runs periodically. The panel-card cache is bounded at 96 entries.

Window titles update through native events. Automatic discovery is cached for 2.5 seconds and invalidated by window creation/closure; a manual picker requests a fresh list. Unresponsive target windows are skipped on ordinary synchronization and modal-input paths, then reconciled after recovery.

Background decoding runs in a pool of at most two workers. Superseded loads are cancelled. Static images are scaled to a bounded useful display resolution. GIF frames reuse the previous frame and copy directly into the bitmap buffer. Theme changes do not reread the file; minimizing pauses animation. In the test image case, persistent pixel buffers fell from about 96 MiB to 14 MiB at a 1920 × 960 target size; driver/GPU resources are not included.

### Reproduce the historical workload

Run `WindowDock.exe --perf-test ./artifacts/performance.json` using the executable from the tagged `v0.3.0` release. The scenario uses a separate profile and its own windows. Compare the same machine, display scaling, runtime, build configuration, and scenario. Keep raw measurements when evaluating a change.

Third-party applications paint their own contents. Container optimizations reduce redundant work in WindowDock; they do not accelerate another application's rendering engine.
