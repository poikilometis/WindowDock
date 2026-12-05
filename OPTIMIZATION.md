# Performance notes

## Native Rust build

WindowDock batches foreign-window moves with `DeferWindowPos`. It synchronizes pane positions in the native Windows move loop and clips the visible viewport without resizing or rescaling partly visible windows. Wallpaper decoding runs off the UI thread, and the worker drops obsolete requests when the active background changes. Windows Terminal pane selection uses a worker with a bounded wait; repeated notification clicks retain the most recent pending destination.

WindowDock reuses native tab and panel controls as their captions and positions change. Moving the host reuses the buffer for screen coordinates. Animation invalidates the visible controls that use flowing gradients. Background autosave keeps one profile write in flight, and the inbox acknowledges pending callbacks after their shared write completes.

The Unix desktop refreshes window discovery on demand and operates on the last snapshot while users type or switch views. Agent sockets wait on workers, coalesce inbox persistence after a batch, and wake the interface only when an event arrives. Read-only MCP responses use cached summaries rebuilt on workspace or agent changes. X11 caches the desktop compositor capability between scans.

Run `./build.ps1 -Test -Publish` to exercise geometry, focus-preserving scrolling, recovery, local agent delivery, and portable installation using isolated Windows fixtures. Comparing end-to-end speed against 0.3.0 requires the same workload and display configuration on both builds.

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
