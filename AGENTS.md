# Agent rules for rscode-android

Work here is split into small, reviewable tasks. Follow these rules.

1. **Build-time patching, no upstream fork.** The upstream rscode tree is fetched
   into `source/rscode/` at build time and is never edited by hand in git.
   Every change to upstream belongs in `patches/rscode/` (a patch file) or in a
   vendored crate under `vendor/` that the build copies into the checkout.
   `source/`, `build/`, `output/` and `out-exthost/` are gitignored.
2. **Edit only the files your task names.** Do not touch another agent's group.
   If a fix needs a file outside your group, describe it precisely in your reply.
3. **No commits.** The lead commits after review and passing checks.
4. **Review.** When you finish, state what you changed, how you verified it, and
   what is unverified or blocked. Another model reviews the work.
5. **Tests before claims.** Run the narrowest check that covers your change.
   Do not claim a build works unless you ran it.
6. **Windows host, Android target.** The host is Windows + PowerShell; builds
   run in WSL Ubuntu 24.04 with the NDK toolchain. Use LF line endings in shell
   scripts and make new executables with `git update-index --chmod=+x` later.
7. **Privacy.** Never put the owner's email or private details in any file.
8. **Budget.** Keep output small; do not reread unchanged files.

Repository layout and the port tactic are in `README.md` and `PORT-PLAN.md`.
