# Localization

## Selection

WindowDock reads the operating system interface language before creating the workspace interface. It uses the Windows display language, the Unix session locale, or the preferred system language on macOS. The next launch picks up changes. Native Windows dialogs can use the language set for Windows.

`--language <code>` overrides automatic selection. Use `WINDOWDOCK_LANGUAGE` as the environment-variable alternative. The command-line option takes precedence. Unsupported values fall back to English.

Country variants use their parent language. Chinese is resolved by script first: `zh-Hans` is simplified, `zh-Hant` is traditional. Without an explicit script, Taiwan, Hong Kong, and Macao select traditional; mainland China, Singapore, and neutral `zh` select simplified.

Existing workspace names, panel aliases, project names, commands, protocol tokens, and provider names are not translated. Newly created default names use the selected interface language.

The Unix interface looks up a system font for Chinese, Japanese, Korean, and Thai. On Debian or Ubuntu, install `fontconfig`, `fonts-noto-cjk`, and `fonts-noto-core` if the corresponding glyphs are missing.

## Resource files

Edit the UTF-8 JSON files in [windowdock-l10n/locales](../rust/crates/windowdock-l10n/locales). `en.json` defines the resource keys and fallback messages. Cargo checks that the catalogs agree and compiles them into the executable.

## Editing a translation

1. Edit the value in the appropriate locale's JSON file.
2. Preserve keys, placeholders such as `{0}` and `{1}`, and literal launch macros such as `{agentId}`. Preserve intentional leading and trailing spaces in message fragments.
3. Preserve product names, `/hooks`, `PATH`, `KEY=value`, and keyboard shortcuts. Avoid translating protocol identifiers.
4. Keep labels concise. Supporting text may wrap; button labels should remain readable in compact controls.
5. Run `cargo test --locked -p windowdock-l10n`. Verify edited screens with `--language <code>` and a separate `--data-dir`.

For a new language, add its catalog to the locale list in `windowdock-l10n/build.rs`. Update the selection tests and the README language table. Keep singular and plural forms where the language uses them.

## Checks

The build checks unique keys, matching key sets, nonempty messages, and preserved placeholders. Locale tests cover system-language aliases and count labels. Test changed dialogs at their minimum size with long translations and Windows display scaling enabled.

To review a locale, check the window picker, tabs, launcher editor, agent inbox, diagnostics, and keyboard navigation at the minimum window size. Include the locale, OS and scale, screen, existing wording, and proposed replacement in a correction. For an accessibility issue, identify the control and the screen reader or keyboard action used. [Feedback form](https://github.com/poikilometis/WindowDock/issues/new?template=localization.yml)
