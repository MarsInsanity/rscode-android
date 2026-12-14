#!/usr/bin/env bash
# Prepare the VS Code checkout: pnpm dependencies + compiled built-in
# extensions, via tools/prepare-upstream.sh. Needed before the extension
# host bundle (it links the checkout's node_modules) and before assets
# are staged (extensions ship their compiled out/).
# Sourced by lib/build-common.sh; functions only.

command -v fail >/dev/null 2>&1 || fail() { echo "ERROR: $*" >&2; exit 1; }

prepare_upstream() {
    if [[ "${SKIP_EXTHOST:-false}" == "true" ]]; then
        echo "  -skip-exthost set; pnpm dependencies and built-in extension compilation not needed."
        return 0
    fi
    if [[ "${DRY_RUN:-false}" == "true" ]]; then
        echo "+ bash tools/prepare-upstream.sh"
        return 0
    fi
    echo "  installing VS Code pnpm dependencies and compiling built-in extensions..."
    bash "$ROOT/tools/prepare-upstream.sh" \
        || fail "could not prepare the VS Code checkout (pnpm dependencies or core built-in extensions; see output above)."
}
