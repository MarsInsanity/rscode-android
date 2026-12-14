#!/usr/bin/env bash
# Apply patches/rscode/*.patch to the upstream checkout and copy vendor/*/
# into source/rscode/native/vendor/. Re-running a build over an already
# patched checkout is a no-op (detected with a reverse dry-run check).
# Sourced by lib/build-common.sh; functions only.

command -v fail >/dev/null 2>&1 || fail() { echo "ERROR: $*" >&2; exit 1; }

apply_patches_and_vendor() {
    shopt -s nullglob
    local patches=("$ROOT"/patches/rscode/*.patch)
    local vendors=("$ROOT"/vendor/*/)
    local p v name

    if [[ "${DRY_RUN:-false}" == "true" ]]; then
        if [[ ${#patches[@]} -eq 0 ]]; then
            echo "+ patch -p1 -d source/rscode -i patches/rscode/<patch>.patch   # no patches in patches/rscode/ yet; would log and skip"
        else
            for p in "${patches[@]}"; do
                echo "+ patch -p1 -d source/rscode -i patches/rscode/$(basename -- "$p")"
            done
        fi
        if [[ ${#vendors[@]} -eq 0 ]]; then
            echo "+ rsync -a vendor/<crate>/ source/rscode/native/vendor/<crate>/   # no vendor/ crates yet; would log and skip"
        else
            for v in "${vendors[@]}"; do
                name="$(basename -- "$v")"
                echo "+ rsync -a vendor/$name/ source/rscode/native/vendor/$name/"
            done
        fi
        return 0
    fi

    [[ -d "$SRC_DIR" ]] || fail "source checkout $SRC_DIR does not exist; cannot apply patches."

    if [[ ${#patches[@]} -eq 0 ]]; then
        echo "  no patches in patches/rscode/ yet; skipping the patch step."
    else
        local stamp_dir="$ROOT/build/${MODE:-release}/applied-patches"
        mkdir -p "$stamp_dir"
        for p in "${patches[@]}"; do
            local name stamp
            name="$(basename -- "$p")"
            stamp="$stamp_dir/$name.stamp"
            # A later patch may touch the same file, so a reverse dry-run is
            # not reliable on its own. The stamp records our own apply.
            if [[ -f "$stamp" ]]; then
                echo "  patch already applied (stamp), skipping: $name"
                continue
            fi
            if patch -p1 -d "$SRC_DIR" --dry-run -R -i "$p" >/dev/null 2>&1; then
                echo "  patch already applied, skipping: $name"
                : > "$stamp"
            elif patch -p1 -d "$SRC_DIR" --dry-run -i "$p" >/dev/null 2>&1; then
                echo "  applying patch: $name"
                patch -p1 -d "$SRC_DIR" -i "$p" \
                    || fail "patch failed while applying: $p"
                : > "$stamp"
            else
                fail "patch does not apply cleanly (forward or reverse) to source/rscode: $p -- refresh it against $(current_ref 2>/dev/null || echo the checked-out ref)."
            fi
        done
    fi

    if [[ ${#vendors[@]} -eq 0 ]]; then
        echo "  no vendored crates in vendor/ yet; skipping the vendor copy."
    else
        mkdir -p "$SRC_DIR/native/vendor"
        for v in "${vendors[@]}"; do
            name="$(basename -- "$v")"
            echo "  vendoring $name -> native/vendor/$name"
            if command -v rsync >/dev/null 2>&1; then
                rsync -a "$v" "$SRC_DIR/native/vendor/$name/" \
                    || fail "rsync failed copying vendor/$name into source/rscode/native/vendor/"
            else
                cp -a "$v" "$SRC_DIR/native/vendor/$name" \
                    || fail "copy failed for vendor/$name (rsync not available either; install rsync)."
            fi
        done
    fi
}
