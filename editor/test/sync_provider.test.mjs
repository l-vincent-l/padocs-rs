// Tests TopcoatYjsProvider (editor/provider.ts) sync, offline/online, read-only, and control events.
import { test, describe, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import path from "node:path";
import os from "node:os";
import fs from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";
import { buildSync } from "esbuild";
import * as Y from "yjs";
import * as encoding from "lib0/encoding";
import * as decoding from "lib0/decoding";
import * as syncProtocol from "y-protocols/sync";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const tmpOut = path.resolve(__dirname, `.tmp-provider-${process.pid}.mjs`);
buildSync({
  entryPoints: [path.resolve(__dirname, "../provider.ts")],
  bundle: true,
  format: "esm",
  external: ["yjs", "lib0/*", "y-protocols/*"],
  outfile: tmpOut,
});
let TopcoatYjsProvider;
try {
  ({ TopcoatYjsProvider } = await import(pathToFileURL(tmpOut).href));
} finally {
  fs.rmSync(tmpOut, { force: true });
}

class FakeWebSocket {
  static OPEN = 1;
  static CLOSED = 3;
  static instances = [];

  constructor(url) {
    this.url = url;
    this.readyState = 0;
    this.sent = [];
    this.listeners = new Map();
    FakeWebSocket.instances.push(this);
  }
  addEventListener(ev, fn) {
    if (!this.listeners.has(ev)) this.listeners.set(ev, new Set());
    this.listeners.get(ev).add(fn);
  }
  send(data) {
    this.sent.push(data);
  }
  close() {
    this.readyState = FakeWebSocket.CLOSED;
  }
  emit(ev, payload) {
    for (const fn of this.listeners.get(ev) || []) fn(payload);
  }
  open() {
    this.readyState = FakeWebSocket.OPEN;
    this.emit("open", {});
  }
  receive(data) {
    this.emit("message", { data });
  }
}

describe("TopcoatYjsProvider", () => {
  let origWindow, origLocation, origWS;
  let winListeners;

  beforeEach(() => {
    origWindow = globalThis.window;
    origLocation = globalThis.location;
    origWS = globalThis.WebSocket;
    FakeWebSocket.instances = [];
    winListeners = new Map();
    globalThis.location = { protocol: "http:", host: "127.0.0.1:3000" };
    globalThis.WebSocket = FakeWebSocket;
    globalThis.window = {
      addEventListener(ev, fn) {
        if (!winListeners.has(ev)) winListeners.set(ev, new Set());
        winListeners.get(ev).add(fn);
      },
      removeEventListener(ev, fn) {
        winListeners.get(ev)?.delete(fn);
      },
      dispatch(ev) {
        for (const fn of winListeners.get(ev) || []) fn();
      },
    };
  });

  afterEach(() => {
    globalThis.window = origWindow;
    globalThis.location = origLocation;
    globalThis.WebSocket = origWS;
  });

  test("completes Yjs SyncStep1/SyncStep2 handshake and emits connected + sync", () => {
    const doc = new Y.Doc();
    const statuses = [];
    const syncs = [];
    const provider = new TopcoatYjsProvider("/ws/doc/1", doc, false);
    try {
      provider.on("status", (s) => statuses.push(s.status));
      provider.on("sync", (v) => syncs.push(v));

      const ws = FakeWebSocket.instances[0];
      assert.equal(ws.url, "ws://127.0.0.1:3000/ws/doc/1");
      ws.open();
      assert.deepEqual(statuses, ["connected"]);
      // Writable provider sends SyncStep1 + initial Awareness frame on open
      assert.equal(ws.sent.length, 2);

      // Server replies with SyncStep2 carrying a text update
      const serverDoc = new Y.Doc();
      serverDoc.getText("t").insert(0, "Bonjour");
      const enc = encoding.createEncoder();
      encoding.writeVarUint(enc, 0);
      syncProtocol.writeSyncStep2(enc, serverDoc);
      const bytes = encoding.toUint8Array(enc);
      ws.receive(bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength));

      assert.equal(doc.getText("t").toString(), "Bonjour");
      assert.equal(provider.synced, true);
      assert.deepEqual(syncs, [true]);

      // Offline event flips synced to false and emits disconnected
      globalThis.window.dispatch("offline");
      assert.equal(provider.synced, false);
      assert.equal(statuses.at(-1), "disconnected");
      assert.equal(syncs.at(-1), false);
    } finally {
      provider.destroy();
    }
  });

  test("readonly provider drops local doc edits and awareness broadcasts", () => {
    const doc = new Y.Doc();
    const provider = new TopcoatYjsProvider("/ws/public/tok", doc, true);
    try {
      const ws = FakeWebSocket.instances[0];
      ws.open();
      const initialCount = ws.sent.length;

      doc.getText("t").insert(0, "blocked");
      provider.awareness.setLocalState({ user: { name: "Anon" } });
      assert.equal(ws.sent.length, initialCount);
    } finally {
      provider.destroy();
    }
  });

  test("routes JSON control messages to handlers", () => {
    const doc = new Y.Doc();
    const events = [];
    const provider = new TopcoatYjsProvider("/ws/doc/1", doc, false, {
      onTitleChanged: (title) => events.push(["title", title]),
      onPresence: (peers) => events.push(["presence", peers.length]),
      onAccessChanged: (ed) => events.push(["access", ed]),
      onRevoked: () => events.push(["revoked"]),
    });
    try {
      const ws = FakeWebSocket.instances[0];
      ws.open();

      // Verify local edits sent as binary MSG_SYNC frames while writable
      const before = ws.sent.length;
      doc.getText("t").insert(0, "ok");
      assert.equal(ws.sent.length, before + 1);
      const dec = decoding.createDecoder(ws.sent.at(-1));
      assert.equal(decoding.readVarUint(dec), 0);

      ws.receive(JSON.stringify({ type: "title_changed", title: "Nouveau", updated_at: "2026-01-01" }));
      ws.receive(JSON.stringify({ type: "presence", peers: [{ user_id: "1", label: "a@b.c", color: "#000" }] }));
      ws.receive(JSON.stringify({ type: "access_changed", editable: false }));
      ws.receive(JSON.stringify({ type: "revoked" }));

      assert.deepEqual(events, [
        ["title", "Nouveau"],
        ["presence", 1],
        ["access", false],
        ["revoked"],
      ]);

      // After access_changed(false), local edits are dropped
      const afterDowngrade = ws.sent.length;
      doc.getText("t").insert(2, "blocked");
      assert.equal(ws.sent.length, afterDowngrade);
    } finally {
      provider.destroy();
    }
  });
});
