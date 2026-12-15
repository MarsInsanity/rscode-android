#!/usr/bin/env bash
# Upstream fetch/checkout: resolve the requested ref, clone once into
# source/rscode, then reuse that checkout. Local changes are never reset:
# a dirty checkout is used as-is and a clean one only moves by fetch+checkout.
# Sourced by lib/build-common.sh; functions only.

command -v fail >/dev/null 2>&1 || fail() { echo "ERROR: $*" >&2; exit 1; }

UPSTREAM_URL="${UPSTREAM_URL:-https://github.com/rokartur/rscode.git}"
UPSTREAM_REPO="${UPSTREAM_REPO:-rokartur/rscode}"
SRC_DIR="$ROOT/source/rscode"
# RSCode's build scripts read the VS Code source tree for the NLS index and
# extension host; it is a separate checkout, not part of the rscode repo.
VSCODE_SRC_URL="${VSCODE_SRC_URL:-https://github.com/microsoft/vscode.git}"
VSCODE_SRC_TAG="${VSCODE_SRC_TAG:-1.150.0}"
VSCODE_SRC_DIR="$SRC_DIR/upstream"
RESOLVED_REF=""

# A ref must be a plain tag/branch name: no path traversal, no option
# injection into git clone --branch, no shell metacharacters.
validate_ref() {
    local ref="$1"
    if [[ -z "$ref" || "$ref" == -* || "$ref" == *".."* || "$ref" == *"//"* \
       || "$ref" == */ || "$ref" == *. \
       || ! "$ref" =~ ^[A-Za-z0-9][A-Za-z0-9._/-]*$ ]]; then
        echo "ERROR: invalid ref '$ref': pass a plain upstream tag or branch name (e.g. -tag=v1.150.0.1 or -main)" >&2
        return 1
    fi
}

# Latest stable release tag: gh first, then git ls-remote filtered to plain
# numeric semver tags (which excludes -insider/-pre style tags). Real runs
# only; dry-run prints these commands instead of executing them.
resolve_latest_stable_tag() {
    local tag=""
    if command -v gh >/dev/null 2>&1; then
        tag="$(gh api "repos/$UPSTREAM_REPO/releases/latest" -q .tag_name 2>/dev/null || true)"
    fi
    if [[ -z "$tag" ]]; then
        tag="$(git ls-remote --tags --sort=-v:refname "$UPSTREAM_URL" 2>/dev/null \
            | grep -v '\^{}' \
            | awk '{print $2}' \
            | sed 's|^refs/tags/||' \
            | grep -E '^v?[0-9]+(\.[0-9]+)+$' \
            | head -n 1 || true)"
    fi
    printf '%s' "$tag"
}

current_ref() {
    git -C "$SRC_DIR" describe --tags --exact-match 2>/dev/null \
        || git -C "$SRC_DIR" rev-parse HEAD 2>/dev/null \
        || true
}

checkout_source() {
    local ref_file="$ROOT/build/$MODE/source-ref.txt"

    if [[ "${DRY_RUN:-false}" == "true" ]]; then
        local local_tag=""
        if [[ -d "$SRC_DIR/.git" ]]; then
            local_tag="$(git -C "$SRC_DIR" describe --tags --exact-match 2>/dev/null || true)"
        fi
        case "${BUILD_SOURCE:-stable}" in
            stable)
                echo "+ gh api repos/$UPSTREAM_REPO/releases/latest -q .tag_name   # resolve latest stable tag"
                echo "+ git ls-remote --tags --sort=-v:refname $UPSTREAM_URL   # fallback tag list"
                RESOLVED_REF="${local_tag:-<latest-stable-tag>}"
                ;;
            main) RESOLVED_REF="main" ;;
            tag) RESOLVED_REF="$SOURCE_REF" ;;
            commit) RESOLVED_REF="$SOURCE_REF" ;;
        esac
        if [[ -d "$SRC_DIR/.git" ]]; then
            echo "  source/rscode already exists; would reuse it as-is (${local_tag:-unknown ref}; local changes are never reset)"
            echo "+ git -C source/rscode fetch --depth 1 origin $RESOLVED_REF   # only when the checkout is clean"
        elif [[ "${BUILD_SOURCE:-stable}" == "commit" ]]; then
            echo "+ git clone --filter=blob:none --no-checkout $UPSTREAM_URL source/rscode"
            echo "+ git -C source/rscode checkout --detach $RESOLVED_REF"
        else
            echo "+ git clone --depth 1 --branch $RESOLVED_REF $UPSTREAM_URL source/rscode"
        fi
        echo "+ printf '%s\\n' $RESOLVED_REF > build/$MODE/source-ref.txt"
        echo "  SOURCE_URL=$UPSTREAM_URL SOURCE_DIR=source/rscode RESOLVED_REF=$RESOLVED_REF"
        fetch_vscode_source
        return 0
    fi

    # Resolve the ref to build.
    case "${BUILD_SOURCE:-stable}" in
        stable)
            echo "  resolving the latest stable release tag of $UPSTREAM_REPO..."
            RESOLVED_REF="$(resolve_latest_stable_tag)"
            [[ -n "$RESOLVED_REF" ]] \
                || fail "could not resolve the latest stable release tag via gh/git ls-remote. Check the network, or pass -main or -tag=<tag>."
            ;;
        main) RESOLVED_REF="main" ;;
        tag) RESOLVED_REF="$SOURCE_REF" ;;
        commit) RESOLVED_REF="$SOURCE_REF" ;;
    esac
    echo "  requested ref: $RESOLVED_REF"

    mkdir -p "$ROOT/source" "$ROOT/build/$MODE"

    if [[ -d "$SRC_DIR/.git" ]]; then
        local origin
        origin="$(git -C "$SRC_DIR" remote get-url origin 2>/dev/null || true)"
        case "${origin%.git}" in
            "${UPSTREAM_URL%.git}") ;;
            *) fail "source/rscode has unexpected origin '$origin'; refusing to reuse or overwrite it. Move it aside manually." ;;
        esac
        local current dirty
        current="$(current_ref)"
        dirty="$(git -C "$SRC_DIR" status --porcelain 2>/dev/null || true)"
        if [[ -n "$dirty" ]]; then
            echo "  source/rscode has local changes; reusing it unchanged (not resetting, not switching refs)."
        elif [[ "$current" == "$RESOLVED_REF" ]]; then
            echo "  source/rscode already at $RESOLVED_REF; reusing it."
        else
            echo "  source/rscode is clean at ${current:-<unknown>}; moving to $RESOLVED_REF..."
            if git -C "$SRC_DIR" fetch --depth 1 origin "$RESOLVED_REF" >/dev/null 2>&1 \
               && git -C "$SRC_DIR" checkout "$RESOLVED_REF" >/dev/null 2>&1; then
                echo "  source/rscode updated to $RESOLVED_REF."
            else
                echo "  WARNING: could not move source/rscode to $RESOLVED_REF (network or missing ref); reusing ${current:-<unknown>}." >&2
            fi
        fi
    else
        if [[ -e "$SRC_DIR" ]]; then
            fail "source/rscode exists but is not a git checkout. Move it aside manually before retrying."
        fi
        echo "  cloning $UPSTREAM_URL (ref: $RESOLVED_REF) into source/rscode..."
        if [[ "${BUILD_SOURCE:-stable}" == "commit" ]]; then
            # A commit SHA is not a branch, so clone metadata only and check
            # the exact commit out. Patches are written against that tree.
            git clone --filter=blob:none --no-checkout "$UPSTREAM_URL" "$SRC_DIR" \
                || fail "clone of $UPSTREAM_URL failed. Check the network and free disk space, then retry."
            git -C "$SRC_DIR" checkout --detach "$RESOLVED_REF" \
                || fail "could not check out commit '$RESOLVED_REF' (is it on the main branch?)."
        else
            git clone --depth 1 --branch "$RESOLVED_REF" "$UPSTREAM_URL" "$SRC_DIR" \
                || fail "clone of $UPSTREAM_URL at ref '$RESOLVED_REF' failed. Check the ref name (-tag=), the network and free disk space, then retry."
        fi
    fi

    local actual
    actual="$(current_ref)"
    [[ -n "$actual" ]] || actual="$RESOLVED_REF"
    printf '%s\n' "$actual" > "$ref_file"
    echo "  source ref: $actual (written to build/$MODE/source-ref.txt)"
    RESOLVED_REF="$actual"

    fetch_vscode_source
}

# The VS Code tree is only read by the build, never edited. Reuse the checkout
# across builds; a dirty tree is left alone so local Android work survives.
fetch_vscode_source() {
    if [[ "${DRY_RUN:-false}" == "true" ]]; then
        if [[ -d "$VSCODE_SRC_DIR/.git" ]]; then
            echo "  source/rscode/upstream already exists; would reuse it as-is"
        else
            echo "+ git clone --depth 1 --branch $VSCODE_SRC_TAG $VSCODE_SRC_URL source/rscode/upstream"
        fi
        return 0
    fi

    if [[ -d "$VSCODE_SRC_DIR/.git" ]]; then
        echo "  source/rscode/upstream exists; reusing it (never reset)"
        return 0
    fi
    if [[ -e "$VSCODE_SRC_DIR" ]]; then
        fail "source/rscode/upstream exists but is not a git checkout. Move it aside manually before retrying."
    fi
    echo "  cloning VS Code $VSCODE_SRC_TAG into source/rscode/upstream..."
    git clone --depth 1 --branch "$VSCODE_SRC_TAG" "$VSCODE_SRC_URL" "$VSCODE_SRC_DIR" \
        || fail "clone of VS Code $VSCODE_SRC_TAG failed. Check the network and free disk space, then retry."
}
