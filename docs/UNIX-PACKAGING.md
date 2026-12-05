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

The default development bundle uses an ad-hoc signature. For distribution, import a **Developer ID Application** certificate into the build account's keychain. Store the notary credentials in a named keychain profile with `xcrun notarytool store-credentials windowdock-notary`. The package script signs the application with the hardened runtime and notarizes and staples it when a notary profile is configured. [Apple distribution and notarization documentation](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow/)

```sh
WINDOWDOCK_MACOS_SIGN_IDENTITY='Developer ID Application: NAME (TEAM_ID)' \
WINDOWDOCK_MACOS_NOTARY_PROFILE=windowdock-notary \
bash tools/package-unix.sh dist/signed
```

Omit the profile for a Developer ID-signed build without submission to Apple's service. Keep the certificate's private key and notary credentials in the keychain.

## Desktop tests

Unix CI compiles and tests the native x64 and arm64 targets and smoke-tests the extracted packages. The Linux jobs run X11 fixtures with Xvfb and Openbox and a Wayland fixture with headless Sway.

Run the macOS window fixture on a Mac with a logged-in desktop session and a user-granted Accessibility permission for the test executable. The fixture creates two AppKit windows and changes only windows owned by that fixture process.

```sh
WINDOWDOCK_MACOS_LIVE_TEST=1 cargo test --locked -p windowdock-macos --test live_desktop
```

The workflow dispatch input `macos_desktop` runs the same test from main on a designated self-hosted macOS runner labelled `windowdock-desktop`.
