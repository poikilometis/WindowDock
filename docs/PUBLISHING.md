# Publishing and delivery

WindowDock uses GitHub Actions for validation and GitHub Releases for desktop distribution. Native application docking currently ships for Windows x64.

## CI

Every push to `main` and every pull request into it runs **Required checks** on Windows. The workflow checks both supported Rust toolchains, tests the desktop against the verified native package, exercises tab and pane routing in a pinned portable Windows Terminal, and checks that the committed source archive builds on its own. Reports and archives are kept for 14 days.

Unix CI checks Linux and macOS on x64 and arm64. Tagged releases reuse `ci.yml` and `unix.yml` to run the same tests and packaging commands. Actions are pinned to reviewed commit SHAs. Dependabot proposes package and action updates. Workflow tokens default to read-only access, with specific additional permissions for Windows build attestation and publication.

## A release

1. Set the version under `[workspace.package]` in `Cargo.toml`, increase the Windows file counter in `rust/windows-file-version.txt`, and add a versioned entry to `docs/CHANGELOG.md`.
2. Run `cargo check --workspace` to refresh `Cargo.lock`, commit the lockfile, and run `./build.ps1 -Test -Publish`.
3. Merge the reviewed change into `main` after CI succeeds.
4. Create an annotated tag matching the version, for example `git tag -a v0.1.0 -m "WindowDock 0.1.0"`, and push that exact tag.
5. The release workflow validates the tag, repeats the platform checks, generates Windows build provenance attestations, and publishes the verified packages and SHA-256 files to GitHub Releases. Beta and RC tags produce prereleases. Normal tags update the latest stable release.

Version tags are protected from updates and deletion. The workflow resumes interrupted draft uploads and only publishes after checking the uploaded digests. It refuses to modify a published release. Fixes receive a new version. Deployment is recorded in the `github-release` environment, restricted to version tags.

Rust packages use `WindowDock-<version>-rust-win-x64.zip` and `WindowDock-<version>-source.zip`. Earlier portable installations use the migration command from the new archive. [Portable migration guide](../rust/PORTABLE.md#migrate-a-net-portable-installation)

Each Linux architecture has a portable `.tar.gz` and a `.deb`. Tagged macOS packages use Developer ID signing and notarization when the repository has `macos-distribution` configured. [Unix package formats and signing setup](UNIX-PACKAGING.md#github-releases)

The release notes come from the matching changelog entry. Windows archives are currently unsigned; provenance attestations identify the build workflow and do not replace Windows code signing.

## Initial repository setup

The maintainer helper `tools/Publish-GitHub.ps1 -Release` creates the public repository if needed, pushes the already committed source, configures metadata and Actions, enables security notifications/private reporting, waits for CI, protects `main`, restricts release deployment to tags, and creates/pushes the release tag. It never force-pushes or silently changes an existing repository's visibility.

Use GitHub CLI authenticated as the repository owner with repository and workflow permissions. `-GhConfigDirectory <folder>` selects an existing dedicated CLI profile. No token is written into source or command arguments. Run this helper from a normal PowerShell with working Git/GitHub networking; native desktop build scripts use PowerShell 7.

Main requires passing checks, resolved review conversations, and pull requests; zero approvals support a solo maintainer. Administrators retain the normal recovery bypass. Version-tag rules prevent updates/deletion. Repository Actions allow official GitHub actions, with default read-only tokens and no PR approval by workflows.

Before first publication, review the entire source inventory, license and screenshots. Exclude local workspace data, caches, hook backups, and internal notes. Enable branch/tag protections only after the initial checked commit is available.
