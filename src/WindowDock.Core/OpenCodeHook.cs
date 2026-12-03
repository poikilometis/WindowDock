using System.Text.Json;

namespace WindowDock;

internal static class OpenCodeHook
{
    private const string Marker = "// WindowDock managed OpenCode v2 bridge";

    internal static bool Owned(string source) => source.StartsWith(Marker, StringComparison.Ordinal);

    internal static string Render(string executable, bool legacy = false)
    {
        var binary = JsonSerializer.Serialize(Path.GetFullPath(executable));
        var manifest = JsonSerializer.Serialize(Path.Combine(Path.GetDirectoryName(Path.GetFullPath(executable))!, HookCommands.ManifestName));
        var profile = legacy ? "" : "\nconst profileDirectory = " + JsonSerializer.Serialize(Path.GetFullPath(Store.DirectoryPath));
        const string standalone = "if (env.WINDOWDOCK_OPENCODE_STANDALONE !== \"1\")";
        var environment = legacy ? standalone + " delete env.WINDOWDOCK_AGENT_ID" : standalone +
            " {\n        delete env.WINDOWDOCK_AGENT_ID\n        env.WINDOWDOCK_DATA_DIR = profileDirectory\n" +
            "      } else {\n        env.WINDOWDOCK_DATA_DIR ??= profileDirectory\n      }";
        return $$"""
            {{Marker}}
            import { Plugin } from "@opencode/plugin"
            import { spawn } from "node:child_process"
            import { readFileSync } from "node:fs"
            import { resolve } from "node:path"

            const executable = {{binary}}
            const manifestPath = {{manifest}}{{profile}}
            const supported = [
              "session.created", "session.viewed", "session.execution.started",
              "session.execution.succeeded", "session.execution.failed", "session.execution.interrupted",
              "permission.asked", "permission.replied", "form.created", "form.replied", "session.deleted",
            ] as const

            function pathKey(path: string) {
              const normalized = resolve(path)
              return process.platform === "win32" ? normalized.toLowerCase() : normalized
            }

            function utcTicks(unixMilliseconds: number | undefined) {
              return unixMilliseconds !== undefined && Number.isSafeInteger(unixMilliseconds) && unixMilliseconds > 0
                ? 621355968000000000n + BigInt(unixMilliseconds) * 10000n : 0n
            }

            export default Plugin.define({
              id: "windowdock.observer",
              setup(ctx) {
                const controller = new AbortController()
                const project = pathKey(ctx.location.directory)
                let lastTick = 0n

                async function forward(event: {
                  type: typeof supported[number], created: number, location?: { directory: string },
                  data: { sessionID?: string, parentID?: string, location?: { directory: string }, time?: { created: number } },
                }) {
                  const data = event.data
                  const id = data.sessionID
                  let ticks = utcTicks(event.created)
                  if (typeof id !== "string" || !/^ses[A-Za-z0-9._-]+$/.test(id) || id.includes("..") || id.length > 128 || ticks === 0n) return
                  const session = event.type === "session.created" ? data :
                    await ctx.session.get({ sessionID: id }).catch(() => undefined)
                  if (session?.parentID || (!session && event.type !== "session.deleted")) return
                  const cwd = session?.location?.directory ?? event.location?.directory
                  if (typeof cwd !== "string" || pathKey(cwd) !== project) return
                  const manifest = JSON.parse(readFileSync(manifestPath, "utf8"))
                  if (manifest.product !== "WindowDock" || manifest.hookProtocol !== {{HookCommands.ProtocolVersion}}) return
                  const env = { ...process.env }
                  // A shared daemon can outlive the terminal that originally started it.
                  {{environment}}
                  const sessionCreated = utcTicks(session?.time?.created ?? (event.type === "session.created" ? event.created : undefined))
                  if (ticks / 10000n === lastTick / 10000n) ticks = lastTick + 1n
                  lastTick = ticks
                  const child = spawn(executable, ["--agent-hook", "opencode", "--event", event.type, "--event-ticks", ticks.toString()],
                    { windowsHide: true, stdio: ["pipe", "ignore", "ignore"], env })
                  child.on("error", () => {})
                  child.stdin.on("error", () => {})
                  child.stdin.end(JSON.stringify({ hook_event_name: event.type, session_id: id, cwd,
                    session_created_ticks: sessionCreated.toString() }))
                }

                void (async () => {
                  for await (const event of ctx.event.subscribe({ types: [...supported], signal: controller.signal })) {
                    if (controller.signal.aborted) break
                    try { await forward(event) } catch { /* An observer never interrupts OpenCode. */ }
                  }
                })().catch(() => {})
                return () => controller.abort()
              },
            })
            """;
    }

    internal static Uri? SessionLink(string? id) =>
        AgentResume.ParseId("opencode", id) is { } valid ? new("opencode://session/" + valid) : null;
}
