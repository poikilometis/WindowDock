#!/usr/bin/env bash
set -euo pipefail

fail() {
    printf 'WindowDock packaging: %s\n' "$*" >&2
    exit 1
}

build_deb=false
if [[ ${1:-} == --deb ]]; then
    build_deb=true
    shift
fi
if [[ ${1:-} == --help ]]; then
    printf 'Usage: bash tools/package-unix.sh [--deb] [OUTPUT_DIRECTORY]\n'
    exit 0
fi
[[ $# -le 1 && ${1:-} != -* ]] || fail 'Expected [--deb] [OUTPUT_DIRECTORY].'

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
case "$(uname -s):$(uname -m)" in
    Linux:x86_64) platform=linux; arch=x64; deb_arch=amd64; target=x86_64-unknown-linux-gnu ;;
    Linux:aarch64|Linux:arm64) platform=linux; arch=arm64; deb_arch=arm64; target=aarch64-unknown-linux-gnu ;;
    Darwin:x86_64) platform=macos; arch=x64; target=x86_64-apple-darwin ;;
    Darwin:arm64) platform=macos; arch=arm64; target=aarch64-apple-darwin ;;
    *) fail 'Use an x64 or arm64 Linux or macOS build machine.' ;;
esac
if $build_deb; then
    [[ $platform == linux ]] || fail 'Debian packaging requires Linux.'
    for command in dpkg-deb dpkg-shlibdeps; do
        command -v "$command" >/dev/null || fail "Install $command for --deb."
    done
fi
command -v python3 >/dev/null || fail 'Python 3 is required to collect bundled dependency licenses.'
if [[ $platform == macos ]]; then
    export MACOSX_DEPLOYMENT_TARGET=11.0
    mac_sign_identity=${WINDOWDOCK_MACOS_SIGN_IDENTITY:--}
    mac_notary_profile=${WINDOWDOCK_MACOS_NOTARY_PROFILE:-}
    if [[ -n $mac_notary_profile ]]; then
        [[ $mac_sign_identity != - ]] || fail 'Apple notarization requires a Developer ID Application signing identity.'
        xcrun --find notarytool >/dev/null || fail 'Install Xcode command line tools with notarytool.'
        xcrun --find stapler >/dev/null || fail 'Install Xcode command line tools with stapler.'
    fi
    for command in codesign ditto iconutil plutil shasum sips; do
        command -v "$command" >/dev/null || fail "Install the macOS packaging tool $command."
    done
fi

output_arg=${1:-"$repo/dist/unix"}
mkdir -p "$output_arg"
output="$(cd "$output_arg" && pwd -P)"
cd "$repo"
package_id="$(cargo pkgid --locked -p windowdock-desktop)"
version=${package_id##*#}
version=${version##*@}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][A-Za-z0-9.+-]+)?$ ]] || fail 'Could not read the Cargo package version.'

name="WindowDock-$version-$platform-$arch"
case "$platform" in
    linux) asset="$name.tar.gz" ;;
    macos) asset="$name.zip" ;;
esac
if $build_deb; then
    deb_version=${version/-/\~}
    deb_asset="windowdock_${deb_version}_${deb_arch}.deb"
fi
for planned in "$asset" ${deb_asset:+"$deb_asset"}; do
    if [[ -e "$output/$planned" || -L "$output/$planned" ||
          -e "$output/$planned.sha256" || -L "$output/$planned.sha256" ]]; then
        fail "Choose a new output directory. $planned already exists."
    fi
done

umask 022
work="$(mktemp -d "$output/.windowdock-package.XXXXXX")"
cleanup() {
    if [[ -d "$work" && ! -L "$work" && "$work" == "$output"/.windowdock-package.* ]]; then
        rm -rf -- "$work"
    fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
target_dir=${CARGO_TARGET_DIR:-"$repo/target"}
cargo build --locked --release --target "$target" --target-dir "$target_dir" -p windowdock-desktop --bin windowdock
binary="$target_dir/$target/release/windowdock"
cargo metadata --locked --format-version 1 --filter-platform "$target" \
    | python3 "$repo/tools/write-package-notices.py" "$work/notices"

publish() {
    local file="$1"
    if [[ $platform == linux ]]; then
        (cd "$work" && sha256sum "$file" > "$file.sha256")
    else
        (cd "$work" && shasum -a 256 "$file" > "$file.sha256")
    fi
    ln "$work/$file" "$output/$file"
    if ! ln "$work/$file.sha256" "$output/$file.sha256"; then
        rm -- "$output/$file"
        fail "Could not publish the checksum for $file."
    fi
    printf '%s\n' "$output/$file"
}

bundle_identifier=io.github.poikilometis.WindowDock
if [[ $platform == linux ]]; then
    portable="$work/$name"
    mkdir "$portable"
    install -m 755 "$binary" "$portable/windowdock"
    install -m 644 "$repo/WindowDock.integration.json" "$portable/"
    install -m 644 "$repo/LICENSE" "$portable/LICENSE"
    install -m 644 "$repo/docs/UNIX-PACKAGING.md" "$portable/README.md"
    cp -R "$work/notices/." "$portable/"
    tar -C "$work" -czf "$work/$asset" "$name"

    if $build_deb; then
        package="$work/deb"
        launcher="$package/usr/share/applications"
        icons="$package/usr/share/icons/hicolor/256x256/apps"
        docs="$package/usr/share/doc/windowdock"
        mkdir -p "$package/DEBIAN" "$package/usr/bin" "$package/usr/share/windowdock" \
            "$launcher" "$icons" "$docs" "$work/debian"
        install -m 755 "$binary" "$package/usr/bin/windowdock"
        install -m 644 "$repo/WindowDock.integration.json" "$package/usr/share/windowdock/"
        install -m 644 "$repo/assets/windowdock.png" "$icons/$bundle_identifier.png"
        install -m 644 "$repo/LICENSE" "$docs/copyright"
        install -m 644 "$repo/docs/UNIX-PACKAGING.md" "$docs/README.md"
        cp -R "$work/notices/." "$docs/"

        cat > "$launcher/$bundle_identifier.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=WindowDock
Comment=Organize application windows into workspaces
Exec=windowdock
Icon=$bundle_identifier
StartupWMClass=$bundle_identifier
Terminal=false
Categories=Utility;
DESKTOP
        cat > "$work/debian/control" <<CONTROL
Source: windowdock
Section: utils
Priority: optional
Maintainer: WindowDock contributors <poikilometis@users.noreply.github.com>

Package: windowdock
Architecture: any
Description: Application window organizer
CONTROL
        shlibs="$(cd "$work" && dpkg-shlibdeps -O -e"$package/usr/bin/windowdock")"
        depends="$(printf '%s\n' "$shlibs" | sed -n 's/^shlibs:Depends=//p')"
        [[ -n $depends ]] || fail 'Could not determine the Debian shared library dependencies.'
        cat > "$package/DEBIAN/control" <<CONTROL
Package: windowdock
Version: $deb_version
Architecture: $deb_arch
Maintainer: WindowDock contributors <poikilometis@users.noreply.github.com>
Homepage: https://github.com/poikilometis/WindowDock
Section: utils
Priority: optional
Depends: $depends, libegl1, libgl1, libwayland-client0, libwayland-cursor0, libx11-6, libxkbcommon0, libxkbcommon-x11-0
Recommends: fontconfig
Suggests: fonts-noto-cjk, fonts-noto-core
Description: Application window organizer
 Group and arrange existing windows in named workspaces.
CONTROL
        dpkg-deb --build --root-owner-group "$package" "$work/$deb_asset"
    fi
else
    app="$work/WindowDock.app"
    contents="$app/Contents"
    resources="$contents/Resources"
    mkdir -p "$contents/MacOS" "$resources" "$work/WindowDock.iconset"
    install -m 755 "$binary" "$contents/MacOS/windowdock"
    install -m 644 "$repo/WindowDock.integration.json" "$resources/"
    install -m 644 "$repo/LICENSE" "$resources/LICENSE"
    install -m 644 "$repo/docs/UNIX-PACKAGING.md" "$resources/README.md"
    cp -R "$work/notices/." "$resources/"
    for size in 16 32 128 256 512; do
        sips -z "$size" "$size" "$repo/assets/windowdock.png" \
            --out "$work/WindowDock.iconset/icon_${size}x${size}.png" >/dev/null
        retina=$((size * 2))
        sips -z "$retina" "$retina" "$repo/assets/windowdock.png" \
            --out "$work/WindowDock.iconset/icon_${size}x${size}@2x.png" >/dev/null
    done
    iconutil -c icns "$work/WindowDock.iconset" -o "$resources/WindowDock.icns"
    bundle_version=${version%%[-+]*}
    cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "https://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleDisplayName</key><string>WindowDock</string>
    <key>CFBundleExecutable</key><string>windowdock</string>
    <key>CFBundleIconFile</key><string>WindowDock.icns</string>
    <key>CFBundleIdentifier</key><string>$bundle_identifier</string>
    <key>CFBundleName</key><string>WindowDock</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$bundle_version</string>
    <key>CFBundleVersion</key><string>$bundle_version</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
    <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
</dict>
</plist>
PLIST
    plutil -lint "$contents/Info.plist"
    if [[ $mac_sign_identity == - ]]; then
        codesign --force --sign - "$app"
    else
        codesign --force --options runtime --timestamp --sign "$mac_sign_identity" "$app"
        # Apple Developer ID CA and Developer ID Application certificate extensions.
        developer_id_requirement='anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] and certificate leaf[field.1.2.840.113635.100.6.1.13]'
        codesign --verify --test-requirement "$developer_id_requirement" "$app" \
            || fail 'Sign WindowDock with a Developer ID Application certificate.'
    fi
    codesign --verify --deep --strict "$app"
    if [[ -n $mac_notary_profile ]]; then
        ditto -c -k --keepParent "$app" "$work/notarization.zip"
        notarization_exit=0
        xcrun notarytool submit "$work/notarization.zip" --wait \
            --keychain-profile "$mac_notary_profile" --output-format json > "$work/notary.json" \
            || notarization_exit=$?
        status="$(plutil -extract status raw -o - "$work/notary.json" 2>/dev/null || true)"
        if [[ $notarization_exit != 0 || $status != Accepted ]]; then
            request_id="$(plutil -extract id raw -o - "$work/notary.json" 2>/dev/null || true)"
            if [[ -n $request_id ]]; then
                fail "Apple notarization returned ${status:-an error} for request $request_id. Check the request with xcrun notarytool log."
            fi
            fail "Apple notarization returned no accepted request (exit status $notarization_exit)."
        fi
        xcrun stapler staple "$app"
        xcrun stapler validate "$app"
    fi
    ditto -c -k --keepParent "$app" "$work/$asset"
fi

publish "$asset"
if $build_deb; then
    publish "$deb_asset"
fi
