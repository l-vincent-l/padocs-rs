import * as Y from "yjs";
import * as encoding from "lib0/encoding";
import * as decoding from "lib0/decoding";
import * as syncProtocol from "y-protocols/sync";
import * as awarenessProtocol from "y-protocols/awareness";

const MSG_SYNC = 0;
const MSG_AWARENESS = 1;

type Listener = (...args: any[]) => void;

export interface ControlHandlers {
  onTitleChanged?: (title: string | null, updatedAt: string) => void;
  onPresence?: (peers: Array<{ user_id: string; label: string; color: string }>) => void;
  onAccessChanged?: (editable: boolean) => void;
  onRevoked?: () => void;
}

/**
 * Lightweight Yjs WebSocket provider talking directly to Topcoat's native
 * Rust `yrs` WebSocket endpoint using standard y-protocols sync & awareness.
 */
export class TopcoatYjsProvider {
  public readonly doc: Y.Doc;
  public readonly awareness: awarenessProtocol.Awareness;
  public synced = false;

  private ws: WebSocket | null = null;
  private url: string;
  private readonly: boolean;
  private destroyed = false;
  private reconnectDelay = 800;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private listeners = new Map<string, Set<Listener>>();
  private controls: ControlHandlers;

  constructor(url: string, doc: Y.Doc, readonly: boolean, controls: ControlHandlers = {}) {
    this.url = url;
    this.doc = doc;
    this.readonly = readonly;
    this.controls = controls;
    this.awareness = new awarenessProtocol.Awareness(doc);

    this.doc.on("update", this.onDocUpdate);
    this.awareness.on("update", this.onAwarenessUpdate);
    window.addEventListener("online", this.onOnline);
    window.addEventListener("offline", this.onOffline);
    window.addEventListener("beforeunload", this.onBeforeUnload);

    this.connect();
  }

  on(event: string, fn: Listener) {
    let set = this.listeners.get(event);
    if (!set) {
      set = new Set();
      this.listeners.set(event, set);
    }
    set.add(fn);
  }

  off(event: string, fn: Listener) {
    this.listeners.get(event)?.delete(fn);
  }

  private emit(event: string, ...args: any[]) {
    this.listeners.get(event)?.forEach((fn) => fn(...args));
  }

  private sendBinary(data: Uint8Array) {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(data);
    }
  }

  private onDocUpdate = (update: Uint8Array, origin: unknown) => {
    if (origin === this || this.readonly) return;
    const enc = encoding.createEncoder();
    encoding.writeVarUint(enc, MSG_SYNC);
    syncProtocol.writeUpdate(enc, update);
    this.sendBinary(encoding.toUint8Array(enc));
  };

  private onAwarenessUpdate = (
    { added, updated, removed }: { added: number[]; updated: number[]; removed: number[] },
    origin: unknown,
  ) => {
    if (origin === this || this.readonly) return;
    const changed = added.concat(updated).concat(removed);
    const enc = encoding.createEncoder();
    encoding.writeVarUint(enc, MSG_AWARENESS);
    encoding.writeVarUint8Array(
      enc,
      awarenessProtocol.encodeAwarenessUpdate(this.awareness, changed),
    );
    this.sendBinary(encoding.toUint8Array(enc));
  };

  private onOnline = () => {
    if (!this.destroyed && (!this.ws || this.ws.readyState !== WebSocket.OPEN)) {
      this.connect();
    }
  };

  private onOffline = () => {
    this.synced = false;
    this.emit("status", { status: "disconnected" });
    this.emit("sync", false);
  };

  private onBeforeUnload = () => {
    awarenessProtocol.removeAwarenessStates(this.awareness, [this.doc.clientID], "window unload");
  };

  connect() {
    if (this.destroyed) return;
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }

    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    const ws = new WebSocket(`${proto}//${location.host}${this.url}`);
    ws.binaryType = "arraybuffer";
    this.ws = ws;

    ws.addEventListener("open", () => {
      if (this.ws !== ws) return;
      this.reconnectDelay = 800;
      this.emit("status", { status: "connected" });

      // Send SyncStep1 (our state vector)
      const enc = encoding.createEncoder();
      encoding.writeVarUint(enc, MSG_SYNC);
      syncProtocol.writeSyncStep1(enc, this.doc);
      this.sendBinary(encoding.toUint8Array(enc));

      // Send initial awareness state
      if (!this.readonly && this.awareness.getLocalState() !== null) {
        const aEnc = encoding.createEncoder();
        encoding.writeVarUint(aEnc, MSG_AWARENESS);
        encoding.writeVarUint8Array(
          aEnc,
          awarenessProtocol.encodeAwarenessUpdate(this.awareness, [this.doc.clientID]),
        );
        this.sendBinary(encoding.toUint8Array(aEnc));
      }
    });

    ws.addEventListener("message", (ev) => {
      if (typeof ev.data === "string") {
        this.handleControlMessage(ev.data);
        return;
      }
      const bytes = new Uint8Array(ev.data as ArrayBuffer);
      const dec = decoding.createDecoder(bytes);
      const msgType = decoding.readVarUint(dec);

      if (msgType === MSG_SYNC) {
        const enc = encoding.createEncoder();
        encoding.writeVarUint(enc, MSG_SYNC);
        const syncType = syncProtocol.readSyncMessage(dec, enc, this.doc, this);
        if (encoding.length(enc) > 1) {
          this.sendBinary(encoding.toUint8Array(enc));
        }
        if (syncType === syncProtocol.messageYjsSyncStep2 && !this.synced) {
          this.synced = true;
          this.emit("sync", true);
        }
      } else if (msgType === MSG_AWARENESS) {
        awarenessProtocol.applyAwarenessUpdate(
          this.awareness,
          decoding.readVarUint8Array(dec),
          this,
        );
      }
    });

    ws.addEventListener("close", () => {
      if (this.ws !== ws) return;
      this.ws = null;
      this.synced = false;
      this.emit("status", { status: "disconnected" });
      this.emit("sync", false);
      if (!this.destroyed) {
        const delay = this.reconnectDelay;
        this.reconnectDelay = Math.min(this.reconnectDelay * 1.6, 8000);
        this.reconnectTimer = setTimeout(() => this.connect(), delay);
      }
    });

    ws.addEventListener("error", () => {
      ws.close();
    });
  }

  private handleControlMessage(raw: string) {
    let msg: any;
    try {
      msg = JSON.parse(raw);
    } catch {
      return;
    }
    if (msg.type === "title_changed") {
      this.controls.onTitleChanged?.(msg.title ?? null, msg.updated_at ?? "");
    } else if (msg.type === "presence") {
      this.controls.onPresence?.(msg.peers ?? []);
    } else if (msg.type === "access_changed") {
      this.readonly = !msg.editable;
      this.controls.onAccessChanged?.(!!msg.editable);
    } else if (msg.type === "revoked") {
      this.controls.onRevoked?.();
    }
  }

  destroy() {
    this.destroyed = true;
    if (this.reconnectTimer) clearTimeout(this.reconnectTimer);
    this.doc.off("update", this.onDocUpdate);
    this.awareness.off("update", this.onAwarenessUpdate);
    window.removeEventListener("online", this.onOnline);
    window.removeEventListener("offline", this.onOffline);
    window.removeEventListener("beforeunload", this.onBeforeUnload);
    awarenessProtocol.removeAwarenessStates(this.awareness, [this.doc.clientID], "destroy");
    this.awareness.destroy();
    this.ws?.close();
    this.ws = null;
  }
}
