# Packaging on Linux and macOS

Build with the Rust toolchain pinned in `rust-toolchain.toml`. Both package commands use the locked workspace and write a SHA-256 file beside every archive. Use a fresh output directory to avoid replacing an existing package.

## Linux

Build on an x64 or arm64 Linux system with a C toolchain, `pkg-config`, and Python 3. WindowDock uses the system's X11 or Wayland libraries, XKB, and OpenGL or EGL. The CI package is built on Ubuntu 24.04 and uses its glibc baseline.

```sh
sudo apt-get install build-essential dpkg-dev pkg-config python3 libdbus-1-dev \
  libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-dev libegl1 libgl1
```

```sh
bash tools/package-unix.sh dist/unix
# Build the portable archive and a Debian package in one run.
bash tools/package-unix.sh --deb dist/unix-deb
```

Extract the portable archive and run `./windowdock` from its folder. On Debian or Ubuntu, install the `.deb` with `sudo apt install ./windowdock_…_amd64.deb` or the corresponding arm64 file. The package adds a **WindowDock** application menu entry.

## macOS

Build on an Intel or Apple Silicon Mac with Xcode command line tools and Python 3.

```sh
bash tools/package-unix.sh dist/unix
```

The ZIP contains `WindowDock.app` for the build machine's architecture. Extract it and move the application to **Applications**. On first launch, grant the app permission under **System Settings → Privacy & Security → Accessibility** before arranging or focusing another app's windows.

The default development bundle uses an ad-hoc signature. For distribution, import a **Developer ID Application** certificate into the build account's keychain. Store the notary credentials in a named keychain profile with `xcrun notarytool store-credentials windowdock-notary`. The package script enables the hardened runtime, verifies the Developer ID signature, and notarizes and staples the bundle when a notary profile is configured. [Apple distribution and notarization documentation](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow/)

```sh
WINDOWDOCK_MACOS_SIGN_IDENTITY='Developer ID Application: NAME (TEAM_ID)' \
WINDOWDOCK_MACOS_NOTARY_PROFILE=windowdock-notary \
bash tools/package-unix.sh dist/signed
```

Omit the profile for a Developer ID-signed build without submission to Apple's service. Keep the certificate's private key and notary credentials in the keychain. If a submission fails and the script returns a request ID, read Apple's report with `xcrun notarytool log <id> --keychain-profile windowdock-notary`.

## GitHub Releases

Release tags build and verify the Linux portable archive and `.deb` on x64 and arm64 alongside the Windows and source archives. GitHub Releases receives one SHA-256 file per package. The Debian package metadata sorts `-rc`, `-beta`, and `-alpha` versions before the corresponding stable version. The download filename keeps the product's SemVer spelling.

The regular macOS CI artifacts are development builds with an ad-hoc signature. To include notarized macOS packages in a tagged release, create a GitHub Actions environment named `macos-distribution` for release tags. Add these environment secrets before enabling the repository variable `WINDOWDOCK_MACOS_DISTRIBUTION` with value `true`:

| Secret | Value |
| --- | --- |
| `APPLE_CERTIFICATE_BASE64` | Base64 of a password-protected `.p12` containing one Developer ID Application identity and private key |
| `APPLE_CERTIFICATE_PASSWORD` | Password for the `.p12` |
| `APPLE_NOTARY_KEY_BASE64` | Base64 of an App Store Connect team API private key (`.p8`) authorized for notarization |
| `APPLE_NOTARY_KEY_ID` | Key ID for that team API key |
| `APPLE_NOTARY_ISSUER_ID` | Issuer ID for the App Store Connect team |

The signing jobs use an ephemeral keychain on the two hosted Mac runners. Each starts from the native package built and tested for that tag. Publication waits for a verified Developer ID signature and a valid stapled Apple ticket on both architectures. [GitHub runner keychain documentation](https://docs.github.com/en/actions/how-tos/deploy/deploy-to-third-party-platforms/sign-xcode-applications) · [Apple notarization documentation](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow/)

## Desktop tests

Unix CI compiles and tests the native x64 and arm64 targets and smoke-tests the extracted packages. The Linux jobs run X11 fixtures with Xvfb and Openbox and a Wayland fixture with headless Sway. The macOS jobs verify the bundle signature and architecture and check that an untrusted app exits with an Accessibility error when asked to list windows.

The GitHub-hosted Mac jobs attempt to launch the extracted bundle with a temporary profile. The probe uses public AppKit and Core Graphics APIs to confirm the new app process displays a window. It reports when the runner lacks a desktop session and fails on launch or window detection errors in an available session. The window manipulation fixture runs only if the test executable already has Accessibility permission. [Quartz Window Services](https://developer.apple.com/documentation/coregraphics/quartz-window-services)

The compact workspace probe also checks localized Accessibility names and roles in the packaged app. It exercises Tab with events scoped to the fixture PID when the probe already has event-posting permission. The workflow reports missing permissions separately. [Localization checks](LOCALIZATION.md#checks)

On a logged-in Mac, launch an extracted bundle with a separate profile for a manual check.

```sh
open -n '/path/to/WindowDock.app' --args --data-dir "$(mktemp -d)"
```

Run the macOS window fixture on a Mac with a logged-in desktop session and a user-granted Accessibility permission for the test executable. The fixture creates two AppKit windows and changes only windows owned by that fixture process.

```sh
WINDOWDOCK_MACOS_LIVE_TEST=1 cargo test --locked -p windowdock-macos --test live_desktop
```

The workflow dispatch input `macos_desktop` runs the same test from main on a designated self-hosted macOS runner labelled `windowdock-desktop`.
