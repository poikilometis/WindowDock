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

On Linux, the desktop fixture opens a private Xvfb display, an Openbox window manager, and a D-Bus accessibility session. It checks localized control names and keyboard navigation at 480 × 300 for all eleven languages. The English run creates and renames a tab, selects and opens a guest using its card action, checks that duplicate titles are distinguishable, and moves focus from the read-only hook preview to its Copy button. The fixture uses AT-SPI to inspect the accessibility tree and confirms which native window gained focus.

~~~sh
sudo apt-get install at-spi2-core dbus-daemon gir1.2-atspi-2.0 libglib2.0-bin \
  openbox python3-gi x11-utils xauth xdotool xvfb
cargo build --locked -p windowdock-desktop
/usr/bin/python3 rust/crates/windowdock-desktop/tests/linux_accessibility.py target/debug/windowdock
~~~

On a Windows test desktop, run the compact toolbar fixture to check localized UI Automation names and Win32 Tab stops in all eleven languages.

~~~powershell
cargo test --locked -p windowdock-desktop --test desktop localized_toolbar_exposes_named_buttons_and_tab_stops
~~~

On macOS, the native package probe checks names and roles of eight workspace controls at 500 × 345 points in all eleven languages. With Accessibility and event-posting permission already granted to the probe, it sends Tab to the exact fixture process and checks that every target gains focus within the compact window. Each launch uses a separate temporary profile. [Native package and Accessibility probes](UNIX-PACKAGING.md#desktop-tests)

### Screen-reader output on Windows

Windows CI checks UI Automation focus and invocation with two test-owned panels. It verifies both contextual menu names, creates a tab, then selects the original tab and confirms that its two windows are visible again. The NVDA fixture repeats that English scenario using a checksum-verified portable copy and its Speech Viewer. The test only runs NVDA on a disposable GitHub-hosted desktop and records new utterances in `announcements.json`. [Windows CI run](https://github.com/poikilometis/WindowDock/actions/runs/47515495316)

### Screen-reader output on Linux

The Orca fixture uses a temporary profile and a private Speech Dispatcher with a silent audio sink. On X11 it checks the utterances sent to the output module while creating a tab, selecting and docking two GTK windows, opening each guest from its named action, and returning the guests to the desktop. It also checks that typing reaches the selected guest. On headless Sway it verifies speech while creating a tab and opening Projects using the compositor's virtual keyboard. Use the same X11 and D-Bus packages as the AT-SPI fixture, plus the packages below.

~~~sh
sudo apt-get install gir1.2-gtk-3.0 orca speech-dispatcher speech-dispatcher-audio-plugins
cargo build --locked --release -p windowdock-desktop
/usr/bin/python3 rust/crates/windowdock-desktop/tests/linux_orca.py target/release/windowdock
~~~

Run the Sway scenario from an unprivileged Linux account. CI tests the Ubuntu 24.04 portable build with Orca on Ubuntu 24.04 under X11 and with Orca on Ubuntu 26.04 under headless Sway.

~~~sh
sudo apt-get install sway wtype
/usr/bin/python3 rust/crates/windowdock-desktop/tests/linux_orca.py target/release/windowdock --sway
~~~

### Review a locale

To review a locale, check the window picker, tabs, launcher editor, agent inbox, diagnostics, and keyboard navigation at the minimum window size. Include the locale, OS and scale, screen, existing wording, and proposed replacement in a correction. For an accessibility issue, identify the control and the screen reader or keyboard action used. [Feedback form](https://github.com/poikilometis/WindowDock/issues/new?template=localization.yml)
