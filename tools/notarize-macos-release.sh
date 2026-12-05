#!/usr/bin/env bash
set -euo pipefail
umask 077

[[ $# == 2 && -f $1 && -d $2 ]] || {
    echo 'Expected MACOS_ARCHIVE and an existing OUTPUT_DIRECTORY.' >&2
    exit 1
}
repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
archive="$(cd "$(dirname "$1")" && pwd -P)/$(basename "$1")"
name="$(basename "$archive")"
output="$(cd "$2" && pwd -P)"
[[ ! -e $output/$name && ! -e $output/$name.sha256 ]]

for setting in APPLE_CERTIFICATE_BASE64 APPLE_CERTIFICATE_PASSWORD APPLE_NOTARY_KEY_BASE64 \
    APPLE_NOTARY_KEY_ID APPLE_NOTARY_ISSUER_ID; do
    if [[ -z ${!setting:-} ]]; then
        printf 'The macos-distribution environment needs %s.\n' "$setting" >&2
        exit 1
    fi
done

work="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/windowdock-notarize.XXXXXX")"
keychain="$work/windowdock-signing.keychain-db"
cleanup() {
    if [[ -f $keychain ]]; then security delete-keychain "$keychain" || true; fi
    if [[ -d $work && ! -L $work && $(basename "$work") == windowdock-notarize.* ]]; then
        rm -rf -- "$work"
    fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

expected=$(cat "$archive.sha256")
actual=$(cd "$(dirname "$archive")" && shasum -a 256 "$name")
[[ $expected == "$actual" ]] || { echo "Invalid CI package checksum for $name." >&2; exit 1; }
mkdir "$work/unpack"
ditto -x -k "$archive" "$work/unpack"
app="$work/unpack/WindowDock.app"
codesign --verify --deep --strict "$app"

password=$(openssl rand -hex 32)
printf '%s' "$APPLE_CERTIFICATE_BASE64" | base64 -D > "$work/certificate.p12"
printf '%s' "$APPLE_NOTARY_KEY_BASE64" | base64 -D > "$work/AuthKey.p8"
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$work/certificate.p12" -k "$keychain" -P "$APPLE_CERTIFICATE_PASSWORD" \
    -f pkcs12 -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain"
rm -- "$work/certificate.p12"
unset APPLE_CERTIFICATE_BASE64 APPLE_CERTIFICATE_PASSWORD APPLE_NOTARY_KEY_BASE64 password

identity=$(LC_ALL=C security find-identity -v -p codesigning "$keychain" \
    | sed -nE 's/^[[:space:]]*[0-9]+\) ([[:xdigit:]]{40}) "Developer ID Application:.*"$/\1/p')
[[ $identity =~ ^[[:xdigit:]]{40}$ ]] || { echo 'Import one Developer ID Application identity.' >&2; exit 1; }
xcrun notarytool store-credentials windowdock-ci --keychain "$keychain" \
    --key "$work/AuthKey.p8" --key-id "$APPLE_NOTARY_KEY_ID" --issuer "$APPLE_NOTARY_ISSUER_ID"
rm -- "$work/AuthKey.p8"
unset APPLE_NOTARY_KEY_ID APPLE_NOTARY_ISSUER_ID

WINDOWDOCK_MACOS_SIGN_IDENTITY="$identity" WINDOWDOCK_MACOS_NOTARY_PROFILE=windowdock-ci \
    WINDOWDOCK_MACOS_KEYCHAIN="$keychain" bash "$repo/tools/sign-macos-app.sh" "$app" "$work"
ditto -c -k --keepParent "$app" "$output/$name"
(cd "$output" && shasum -a 256 "$name" > "$name.sha256")
