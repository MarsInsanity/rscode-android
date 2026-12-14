// Android shim for node-pty (installed over node_modules/node-pty/lib/index.js,
// which is the package "main" entry).
//
// Upstream lib/index.js loads lib/unixTerminal.js on non-Windows platforms,
// which loads the native pty .node addon at require time. No Android build is
// shipped (only darwin/linux/win32 prebuilds), so require('node-pty') throws
// and kills anything that imports it (e.g. the terminal pty host).
//
// This shim exports the same surface as upstream (spawn, fork, createTerminal,
// open, native) and returns an idle IPty-shaped object: no process is started,
// write() discards input, and no data/exit events ever fire. VS Code's
// TerminalProcess drives shutdown itself after kill(), so a silent kill() is
// enough for a terminal tab to open and close cleanly.
//
// pid is reported as our own pid rather than 0: VS Code treats pid 0 as
// "shell not started yet" and waits for a first data event (which will never
// come) before signalling process-ready, which would hang terminal shutdown.
// kill() stays a no-op, so no signal can reach that pid through this object.
'use strict';

function toListenerSet() {
	return new Set();
}

class FakePty {
	constructor(file, args, options) {
		const opts = options || {};
		this.pid = typeof process.pid === 'number' ? process.pid : 0;
		this.cols = typeof opts.cols === 'number' && opts.cols > 0 ? opts.cols : 80;
		this.rows = typeof opts.rows === 'number' && opts.rows > 0 ? opts.rows : 24;
		this.process = typeof file === 'string' ? file : '';
		this.handleFlowControl = !!opts.handleFlowControl;
		this._dataListeners = toListenerSet();
		this._exitListeners = toListenerSet();

		const self = this;
		this.onData = function (listener) {
			self._dataListeners.add(listener);
			return { dispose: function () { self._dataListeners.delete(listener); } };
		};
		this.onExit = function (listener) {
			self._exitListeners.add(listener);
			return { dispose: function () { self._exitListeners.delete(listener); } };
		};
		void args;
	}

	// Minimal EventEmitter-style alias used by some node-pty consumers.
	on(event, listener) {
		if (event === 'data') return this.onData(listener);
		if (event === 'exit') return this.onExit(listener);
		return { dispose: function () {} };
	}

	write(data) { void data; }
	kill(signal) { void signal; }
	pause() {}
	resume() {}
	clear() {}

	resize(cols, rows, pixelSize) {
		void pixelSize;
		if (typeof cols === 'number' && cols > 0) this.cols = cols;
		if (typeof rows === 'number' && rows > 0) this.rows = rows;
	}

	setParentWindow(handle) { void handle; return false; }
}

function spawn(file, args, options) {
	return new FakePty(file, args, options);
}

exports.spawn = spawn;
exports.fork = spawn;
exports.createTerminal = spawn;
exports.open = function (options) {
	return new FakePty('', [], options || {});
};
// Upstream exposes the native binding here (null on Windows). An empty object
// keeps property access from throwing on Android.
exports.native = {};
