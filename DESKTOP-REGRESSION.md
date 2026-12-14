# Desktop behaviour and Android path fallback

Two issues found in a read-only review of the first commit are fixed in
`patches/rscode/0001-android-user-data.patch` and
`patches/rscode/0002-android-shell.patch`.

## Windows subsystem attribute

The first version of patch 0002 moved the crate-level
`#![cfg_attr(windows, windows_subsystem = "windows")]` onto `fn main`. A
crate-level attribute on a function is ignored (`unused_attributes`), so a
desktop Windows build would open a console window. It had been moved because
the library target used `include!("main.rs")`, and inner attributes are not
allowed inside an `include!` expansion (`E0753`).

The corrected patch keeps one shared body in `native/crates/app/src/main.rs`
with no inner attributes. Two thin crate roots include it:

- `src/bin_main.rs` carries the crate-level `windows_subsystem` attribute and
  `fn main()` calling `run()`; `Cargo.toml`'s `[[bin]] path` points here.
- `src/lib.rs` is just `include!("main.rs")`, used by the Android cdylib and
  native tests.

Because every later patch edits `main.rs` only, there is no duplicated body to
drift. Verified on a fresh checkout with all patches applied in order: `lib.rs`
and `bin_main.rs` are thin includes, while `main.rs` contains the empty-argv
fix, the Android user-data fallback and the rest.

## Android user-data fallback

Patch 0001 previously fell back to the relative path `rscode-user-data` if
`RSCODE_HOME`/`RSCODE_USER_DATA` were unset. On Android the process starts in
`/`, so writing there fails with `EROFS`. The Android branch now uses
`std::env::temp_dir().join("rscode-user-data")`, an absolute writable path.
The desktop path is unchanged.

## Verification

- All patches apply cleanly in order to a fresh LF checkout of upstream:
  `patch -p1 --dry-run` and a real apply both succeed.
- `rustc` 1.100.1 minimal harness: including a file with inner attributes fails
  with `E0753`; the thin-root shape compiles as both `bin` and `lib`; a
  `windows_subsystem` attribute on `fn main` produces `unused_attributes`.
- Not run: full desktop Windows build and on-device Android verification of
  these two patches. The Android build currently in use predates the
  restructured patch 0002; the next clean build will exercise it.
