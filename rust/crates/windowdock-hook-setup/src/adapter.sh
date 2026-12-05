@@marker@@; provider=@@provider@@; event=@@event@@
if [ -z "${WINDOWDOCK_DATA_DIR:-}" ]; then
    WINDOWDOCK_DATA_DIR=@@profile@@
fi
export WINDOWDOCK_DATA_DIR
if [ -x @@executable@@ ] && [ -f @@manifest@@ ]; then
    @@executable@@ --agent-hook '@@provider@@' --event '@@event@@' --protocol @@protocol@@ >/dev/null 2>&1
fi
printf '%s' '{}'
