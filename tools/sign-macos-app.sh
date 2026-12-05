#!/usr/bin/env bash
set -euo pipefail

fail() {
    printf 'WindowDock signing: %s\n' "$*" >&2
    exit 1
}

[[ $# == 2 && -d $1/Contents && -d $2 ]] || fail 'Expected APP_BUNDLE and an existing WORK_DIRECTORY.'
app=$1
work=$2
identity=${WINDOWDOCK_MACOS_SIGN_IDENTITY:--}
profile=${WINDOWDOCK_MACOS_NOTARY_PROFILE:-}
keychain=()
if [[ -n ${WINDOWDOCK_MACOS_KEYCHAIN:-} ]]; then
    keychain=(--keychain "$WINDOWDOCK_MACOS_KEYCHAIN")
fi

if [[ $identity == - ]]; then
    [[ -z $profile ]] || fail 'Apple notarization requires a Developer ID Application signing identity.'
    codesign --force --sign - "$app"
else
    codesign --force --options runtime --timestamp ${keychain[@]+"${keychain[@]}"} --sign "$identity" "$app"
    # Apple Developer ID CA and Developer ID Application certificate extensions.
    developer_id='anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] and certificate leaf[field.1.2.840.113635.100.6.1.13]'
    codesign --verify --test-requirement "$developer_id" "$app" \
        || fail 'Sign WindowDock with a Developer ID Application certificate.'
fi
codesign --verify --deep --strict "$app"

if [[ -n $profile ]]; then
    ditto -c -k --keepParent "$app" "$work/notarization.zip"
    notarization_exit=0
    xcrun notarytool submit "$work/notarization.zip" --wait \
        --keychain-profile "$profile" ${keychain[@]+"${keychain[@]}"} --output-format json > "$work/notary.json" \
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
    codesign --verify --deep --strict "$app"
fi
