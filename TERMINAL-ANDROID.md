# Terminal on Android: PTY helper plus node-pty shim

## Real pseudo-terminal: `libptyrun.so`

`tools/ptyrun/ptyrun.c` is built for arm64 by `tools/build-ptyrun-android.sh`
into `android/jniLibs/arm64-v8a/libptyrun.so` (static ELF, executable from
nativeLibraryDir). The node-pty shim finds it beside `libnode_bin.so`
(`path.dirname(process.env.RSCODE_NODE_BIN)/libptyrun.so`) and spawns it with
the requested shell/command. `ptyrun` opens a pty with `forkpty()`, runs the
program as its session leader with the initial `COLUMNS`/`LINES` as the pty
window size, and relays bytes between the pty master and stdin/stdout.

What this buys over pipes: `isatty()` is true and `tty` reports `/dev/pts/N`;
line discipline provides echo, canonical/raw modes, `stty size`, colours and
line editing (mksh readline is active); Ctrl-C (0x03 byte from the terminal)
sends SIGINT to the foreground process group; Ctrl-Z/SIGTSTP and job control
work. The shim passes a control pipe on fd 3 (`PTYRUN_CONTROL=1`): each
`resize(cols, rows)` writes `COLS ROWS\n`, `ptyrun` applies `TIOCSWINSZ` and
the kernel sends SIGWINCH to the foreground process group. A pty-run helper
tested on the host (TTY, initial size, resize, Ctrl-C, exit codes) and on a
Xiaomi Pad 8 (Android 17) covers these paths.

When `libptyrun.so` is absent (a build without the helper), the shim falls
back to the plain pipe path described below.

## Node-pty shim (pipe fallback and IPty surface)

`android/app/src/main/assets/shims/node-pty.js` is staged by the build over
`node_modules/node-pty/lib/index.js` (see `tools/stage-runtime.sh`). `spawn()`
starts a real child process with Node's `child_process.spawn()` and drives the
`IPty` surface VS Code expects:

| IPty member | Shim behaviour |
|---|---|
| `pid`, `cols`, `rows`, `process` | Child pid (own pid only if spawn failed); size from `cols`/`columns`/`terminalWidth` and `rows`/`lines`/`terminalHeight` (default 80x24); `process` is the spawned file |
| `onData` | stdout **and** stderr, each through its own UTF-8 `StringDecoder` (split multibyte characters survive), delivered as strings. Returns a disposable that removes the listener |
| `onExit` | Fired exactly once from the child's `close` (after stdio is flushed): `{ exitCode, signal }`. Signalled children report `128 + signal number` (e.g. SIGTERM -> 143) with `signal` set. Disposable removes the listener |
| `write(data)` | String or Buffer forwarded verbatim to child stdin; silently dropped if the child is gone |
| `resize(cols, rows)` | Updates `cols`/`rows`, `COLUMNS`/`LINES` in `process.env` and the spawn env, and sends `SIGWINCH` (see limits) |
| `kill(signal)` | Forwards the signal to the child (`SIGTERM` when omitted, per `ChildProcess.kill()`) |
| `pause()` / `resume()` | Pause/resume stdout and stderr flow |
| `clear()` | No-op |

Options honoured: `cwd`, `env` (replaces `process.env` when given, except a
missing `PATH` is inherited so a bare `sh` still resolves), `name` (exported
as `TERM`), `cols`/`rows` and `terminalWidth`/`terminalHeight` (also exported
as `COLUMNS`/`LINES`). `open()` still returns a process-less object;
`fork`/`createTerminal` alias `spawn`; `native` is `{}` as before.

Spawn failure never throws: the returned object emits
`[rscode node-pty shim] failed to spawn "<file>": <error>` through `onData`
and then `onExit({ exitCode: 1, signal: null })`, deferred a tick so
listeners registered just after `spawn()` still receive both.

## Host smoke test (WSL, not on device)

Run in WSL Ubuntu 24.04 with `/opt/node/bin/node` (Node v24.20.0), from the
repo root. Nothing is added to the repo: stage a byte-identical copy as
`.cjs` in `/tmp` first, because `android/app/src/main/assets/package.json`
has `"type": "module"` (Node would load the shim as an ES module from that
path), while the installed copy sits under `node_modules/node-pty/lib/`,
whose package is CommonJS, and is loaded by the exthost with `require(...)`.

```sh
cp android/app/src/main/assets/shims/node-pty.js /tmp/node-pty-shim.cjs
/opt/node/bin/node --check android/app/src/main/assets/shims/node-pty.js
/opt/node/bin/node --check /tmp/node-pty-shim.cjs
```

Save this as `/tmp/pty-smoke.js` on the host and run
`/opt/node/bin/node /tmp/pty-smoke.js`:

```js
'use strict';
const assert = require('assert');
const { spawn } = require('/tmp/node-pty-shim.cjs');

const pty = spawn('/bin/sh', ['-c', 'echo hi; exit 0'], {});
let out = '';
pty.onData((d) => { out += d; });
pty.onExit((e) => {
  console.log('output=' + JSON.stringify(out));
  console.log('exit=' + JSON.stringify(e));
  console.log('pid=' + pty.pid + ' process=' + pty.process);
  assert.ok(out.includes('hi'));
  assert.strictEqual(e.exitCode, 0);
  assert.strictEqual(e.signal, null);
  console.log('SMOKE_OK');
});
```

Exact result of that run (`pid` varies per run):

```
v24.20.0
node-check-original:OK
node-check-cjs:OK
output="hi\n"
exit={"exitCode":0,"signal":null}
pid=568850 process=/bin/sh
SMOKE_OK
```

An extended throwaway version of the same script also passed in the same
environment: `write(Buffer)` reaching a `read` shell loop
(`got:hello`), `cwd`/`env`/`name`/`terminalWidth`+`terminalHeight`
(`xterm-test:99:33:bar` in `/tmp`, `resize(120, 40)` updating the fields and
`process.env.COLUMNS`), a multibyte `é` split across two writes 50 ms apart
arriving intact, `kill('SIGTERM')` on an `exec sleep 30` child
(`{"exitCode":143,"signal":"SIGTERM"}`), a disposed `onData` listener
receiving nothing, a nonexistent shell producing the
`failed to spawn ... ENOENT` line plus exit code 1, and output still
arriving after `pause()`/`resume()`.

## Bundled fastfetch

`tools/stage-fastfetch-android.sh` fetches the pinned official
`fastfetch-android-aarch64` release (2.72.0, SHA256 checked) and stages its
binary as `android/jniLibs/arm64-v8a/libfastfetch.so`. `GpuiBridge.gitBinDir()`
also creates a `fastfetch` symlink in the PATH directory that `runtime.rs` adds
for `git`, so the terminal's `/system/bin/sh` resolves `fastfetch`. The release
binary needs only Android system libraries; verified on a Xiaomi Pad 8
(Android 17): `fastfetch` in the integrated terminal prints OS, kernel, host,
uptime, memory and CPU.

## Android limits (pipe fallback without `libptyrun.so`)

These follow from using pipes instead of a real PTY; with `libptyrun.so`
staged (the normal APK build) the shell runs under a real pseudo-terminal and
these do not apply. `kill()` signals the ptyrun process; its exit closes the
pty master, so the foreground process group receives SIGHUP. The shell is
still `/system/bin/sh` (mksh) on the device's own filesystem (no bundled Linux
userland or package manager; `git` and `fastfetch` are staged separately).

- **Shell path.** There is no bundled Android `node-pty` build and no
  executable shell can be shipped in app-private storage for exec purposes
  (Android restricts executing files from app data, W^X): use a system
  binary such as `/system/bin/sh` (mksh on Android, not dash/bash). A
  configured shell path that does not exist (`bash`, `zsh`, a Termux path)
  fails soft with the error line above and exit code 1. `/system/bin/sh`
  behaviour on device (prompt/job-control quirks of mksh fed by a pipe) is
  **not yet verified** — the tests above ran on the Linux host only.
- **No TTY, no job control.** The child sees pipes, not a terminal:
  `isatty()` checks fail (no colours/pager/full-screen UI from `ls`,
  `less`, `vim`, `top`, REPLs; output may be block-buffered by the program
  and arrive late), Ctrl-C typed in the terminal is just an ETX byte on
  stdin rather than `SIGINT` to a foreground process group, and `fg`/`bg`/
  Ctrl-Z job control does not work. Interactive mksh without a TTY reads
  commands without job control or line editing.
- **Resize is advisory.** A pipe has no window size to change after spawn:
  `resize()` updates the object's fields and `COLUMNS`/`LINES` and sends
  `SIGWINCH`, which helps programs that re-read the environment or handle
  the signal, but the child's already-copied environment does not change
  and `stty size`/`tput` have no TTY to query. Size is only reliably
  honoured at spawn time.
- **Signals go to the shell only.** `kill()` signals the spawned pid, not a
  process group (there is none). A shell waiting on a foreground external
  command may defer handling `SIGTERM` until that command finishes
  (observed with host dash and `sleep`; Android mksh behaviour unverified),
  so long-running foreground commands are not reliably interrupted by
  `kill()`. `SIGKILL` to the shell works but can orphan its children.
- **`cwd` must exist and be reachable by the app UID.** Relative paths
  resolve against the exthost's working directory; app-sandbox and shared
  storage paths are subject to Android storage permissions, and system
  paths such as `/data/data/<other-app>` fail — all surface as the soft
  spawn-failure error line, not a crash.
- **Merged, decoded output.** stdout and stderr arrive interleaved on one
  stream (as with a real PTY master) and are decoded as UTF-8; invalid
  byte sequences become U+FFFD. `pause()` stops pipe reads, so a chatty
  child can block on a full pipe while paused.
- **Lifecycle on app death is unverified.** The child is not detached; if
  the app process dies, the shell keeps the pipes until Android reaps it
  or it hits EOF/SIGPIPE. Confirm on device that no orphan `/system/bin/sh`
  lingers after the app is swiped away.
