// Padocs-rs zero-framework vanilla ES rich-text collaborative block editor.
// Syncs structured blocks with the Rust Yrs DocRoom over WebSocket, caches
// offline edits in IndexedDB, supports Markdown shortcuts, slash commands,
// floating formatting toolbar, image upload, remote cursors, and history preview.

const IDB_NAME = "padocs-offline-v1";
const IDB_STORE = "docs";

const SLASH_COMMANDS = [
  { type: "paragraph", label: "Text", hint: "P" },
  { type: "h1", label: "Heading 1", hint: "#" },
  { type: "h2", label: "Heading 2", hint: "##" },
  { type: "h3", label: "Heading 3", hint: "###" },
  { type: "bullet", label: "Bullet list", hint: "-" },
  { type: "numbered", label: "Numbered list", hint: "1." },
  { type: "check", label: "Checklist", hint: "[]" },
  { type: "quote", label: "Quote", hint: ">" },
  { type: "code", label: "Code block", hint: "```" },
  { type: "hr", label: "Divider", hint: "---" },
];

function uid() {
  return (crypto.randomUUID && crypto.randomUUID()) || Math.random().toString(36).slice(2);
}

function openOfflineDb() {
  return new Promise((resolve) => {
    if (!window.indexedDB) return resolve(null);
    const req = indexedDB.open(IDB_NAME, 1);
    req.onupgradeneeded = () => {
      if (!req.result.objectStoreNames.contains(IDB_STORE)) {
        req.result.createObjectStore(IDB_STORE);
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => resolve(null);
  });
}

async function idbGet(key) {
  const db = await openOfflineDb();
  if (!db) return null;
  return new Promise((resolve) => {
    const tx = db.transaction(IDB_STORE, "readonly");
    const req = tx.objectStore(IDB_STORE).get(key);
    req.onsuccess = () => resolve(req.result || null);
    req.onerror = () => resolve(null);
  });
}

async function idbPut(key, val) {
  const db = await openOfflineDb();
  if (!db) return;
  return new Promise((resolve) => {
    const tx = db.transaction(IDB_STORE, "readwrite");
    tx.objectStore(IDB_STORE).put(val, key);
    tx.oncomplete = () => resolve();
    tx.onerror = () => resolve();
  });
}

class PadocsEditor {
  constructor(root) {
    this.root = root;
    this.docId = root.dataset.documentId;
    this.publicToken = root.dataset.publicToken || "";
    this.userId = root.dataset.userId || "";
    this.editable = root.dataset.editable === "true";
    this.placeholder = root.dataset.placeholder || "Start writing, or type / for commands…";
    this.clientId = uid();

    this.blocks = [];
    this.peers = [];
    this.ws = null;
    this.reconnectDelay = 800;
    this.offlineDirty = false;
    this.previewingVersion = false;
    this.destroyed = false;
    this.sendTimer = null;

    this.skeleton = root.querySelector("[data-skeleton]");
    this.host = root.querySelector("[data-editor]");
    this.host.classList.add("padocs-editor");
    this.toast = root.querySelector("[data-sync-status]");
    this.toolbar = this.buildToolbar();
    this.slashMenu = this.buildSlashMenu();
    this.slashBlockId = null;
    this.slashIdx = 0;

    this.bindEvents();
    this.start();
  }

  async start() {
    if (!this.publicToken) {
      const cached = await idbGet(this.docId);
      if (cached && Array.isArray(cached.blocks) && cached.blocks.length) {
        this.blocks = cached.blocks;
        this.offlineDirty = !!cached.dirty;
        this.renderBlocks();
        this.showEditor();
      }
    }
    this.connect();
  }

  setSyncState(state) {
    document.querySelectorAll("[data-sync-indicator]").forEach((el) => {
      el.setAttribute("data-state", state);
    });
    if (this.toast) {
      if (state === "offline" || state === "server-down") {
        this.toast.setAttribute("data-state", state);
      } else {
        this.toast.setAttribute("data-state", "hidden");
      }
    }
  }

  showEditor() {
    if (this.skeleton) this.skeleton.hidden = true;
    this.host.hidden = false;
  }

  connect() {
    if (this.destroyed) return;
    this.setSyncState(navigator.onLine ? "syncing" : "offline");
    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    const path = this.publicToken
      ? `/ws/public/${encodeURIComponent(this.publicToken)}`
      : `/ws/documents/${encodeURIComponent(this.docId)}?client_id=${encodeURIComponent(this.clientId)}`;

    try {
      this.ws = new WebSocket(`${proto}//${location.host}${path}`);
    } catch {
      this.scheduleReconnect();
      return;
    }

    this.ws.addEventListener("open", () => {
      this.reconnectDelay = 800;
      this.setSyncState("syncing");
    });

    this.ws.addEventListener("message", (ev) => {
      let msg;
      try { msg = JSON.parse(ev.data); } catch { return; }
      this.handleServerMessage(msg);
    });

    this.ws.addEventListener("close", () => {
      if (this.destroyed) return;
      this.setSyncState(navigator.onLine ? "server-down" : "offline");
      this.scheduleReconnect();
    });

    this.ws.addEventListener("error", () => {
      this.ws?.close();
    });
  }

  scheduleReconnect() {
    if (this.destroyed) return;
    const delay = this.reconnectDelay;
    this.reconnectDelay = Math.min(this.reconnectDelay * 1.6, 8000);
    setTimeout(() => this.connect(), delay);
  }

  handleServerMessage(msg) {
    if (msg.type === "init") {
      this.editable = !!msg.editable && !this.previewingVersion;
      if (this.offlineDirty && this.editable && this.blocks.length) {
        this.pushUpdateNow();
        this.offlineDirty = false;
      } else {
        this.blocks = msg.blocks && msg.blocks.length ? msg.blocks : [this.makeBlock("paragraph", "")];
        this.renderBlocks();
      }
      this.peers = msg.peers || [];
      this.renderViewers();
      this.updateLastTimestamp(msg.updated_at);
      this.showEditor();
      this.setSyncState("synced");
      this.cacheLocal(false);
    } else if (msg.type === "sync") {
      this.updateLastTimestamp(msg.updated_at);
      if (msg.sender_id !== this.clientId && !this.previewingVersion) {
        this.blocks = msg.blocks || [];
        this.renderBlocks(true);
      }
      if (msg.title) this.syncTitle(msg.title);
      this.setSyncState("synced");
      this.cacheLocal(false);
    } else if (msg.type === "title_changed") {
      if (msg.title !== undefined) this.syncTitle(msg.title);
      this.updateLastTimestamp(msg.updated_at);
    } else if (msg.type === "presence") {
      this.peers = msg.peers || [];
      this.renderViewers();
      this.renderRemoteCursors();
    } else if (msg.type === "access_changed") {
      this.editable = !!msg.editable && !this.previewingVersion;
      this.renderBlocks();
    } else if (msg.type === "revoked") {
      this.destroyed = true;
      this.ws?.close();
      window.location.href = this.publicToken ? location.href : "/documents";
    }
  }

  syncTitle(title) {
    const el = document.getElementById("document-title");
    if (el && document.activeElement !== el) {
      el.value = title || "";
      el.style.height = "auto";
      el.style.height = el.scrollHeight + "px";
    }
    const pubTitle = document.getElementById("public-title");
    if (pubTitle) pubTitle.textContent = title || pubTitle.dataset.untitled || "Untitled";
    const crumb = document.getElementById("breadcrumb-current");
    if (crumb && title) crumb.textContent = title;
  }

  updateLastTimestamp(iso) {
    if (!iso) return;
    const el = document.getElementById("last-update-time");
    if (el) el.textContent = iso.replace("T", " ").slice(0, 19) + " UTC";
  }

  renderViewers() {
    const list = document.getElementById("viewers");
    if (!list) return;
    const others = this.peers.filter((p) => p.user_id !== this.userId);
    list.innerHTML = "";
    const seen = new Set();
    for (const peer of others) {
      if (seen.has(peer.user_id)) continue;
      seen.add(peer.user_id);
      const li = document.createElement("li");
      li.title = peer.label;
      li.className =
        "flex size-6 items-center justify-center rounded-[3px] border border-(--color-border-strong) bg-base-100 font-mono text-[10.5px] font-medium uppercase text-base-content";
      li.style.borderColor = peer.color;
      li.textContent = (peer.label[0] || "?").toUpperCase();
      list.appendChild(li);
    }
  }

  renderRemoteCursors() {
    this.host.querySelectorAll(".padocs-remote-cursor").forEach((el) => el.remove());
    for (const peer of this.peers) {
      if (peer.user_id === this.userId || !peer.block_id) continue;
      const blockEl = this.host.querySelector(`[data-block-id="${CSS.escape(peer.block_id)}"]`);
      if (!blockEl) continue;
      const tag = document.createElement("span");
      tag.className = "padocs-remote-cursor";
      tag.style.backgroundColor = peer.color;
      tag.textContent = peer.label.split("@")[0];
      blockEl.appendChild(tag);
    }
  }

  makeBlock(type, html = "") {
    return { id: uid(), type, html, checked: false };
  }

  renderBlocks(preserveFocus = false) {
    let focusedBlockId = null;
    if (preserveFocus) {
      focusedBlockId = document.activeElement?.closest?.("[data-block-id]")?.dataset.blockId || null;
    }

    this.host.innerHTML = "";
    let numIdx = 0;
    this.blocks.forEach((block, i) => {
      if (block.type === "numbered") numIdx += 1;
      else numIdx = 0;

      const wrap = document.createElement("div");
      wrap.className = "padocs-block";
      wrap.dataset.blockId = block.id;
      wrap.dataset.type = block.type;
      if (block.type === "check") wrap.dataset.checked = String(!!block.checked);

      if (block.type === "hr") {
        const hr = document.createElement("hr");
        wrap.appendChild(hr);
        if (this.editable) {
          wrap.tabIndex = 0;
          wrap.addEventListener("keydown", (e) => {
            if (e.key === "Backspace" || e.key === "Delete") {
              e.preventDefault();
              this.removeBlockAt(i);
            } else if (e.key === "Enter") {
              e.preventDefault();
              this.insertBlockAfter(i, this.makeBlock("paragraph", ""));
            }
          });
        }
        this.host.appendChild(wrap);
        return;
      }

      if (block.type === "image") {
        const fig = document.createElement("figure");
        const img = document.createElement("img");
        img.src = block.url || "";
        img.alt = block.caption || "";
        img.loading = "lazy";
        fig.appendChild(img);
        const cap = document.createElement("figcaption");
        cap.contentEditable = String(this.editable);
        cap.textContent = block.caption || "";
        if (this.editable) {
          cap.addEventListener("input", () => {
            block.caption = cap.textContent;
            this.scheduleSync();
          });
        }
        fig.appendChild(cap);
        wrap.appendChild(fig);
        this.host.appendChild(wrap);
        return;
      }

      if (block.type === "bullet") {
        const m = document.createElement("span");
        m.className = "padocs-marker";
        m.textContent = "•";
        wrap.appendChild(m);
      } else if (block.type === "numbered") {
        const m = document.createElement("span");
        m.className = "padocs-marker";
        m.textContent = `${numIdx}.`;
        wrap.appendChild(m);
      } else if (block.type === "check") {
        const cb = document.createElement("input");
        cb.type = "checkbox";
        cb.checked = !!block.checked;
        cb.disabled = !this.editable;
        cb.addEventListener("change", () => {
          block.checked = cb.checked;
          wrap.dataset.checked = String(cb.checked);
          this.scheduleSync();
        });
        wrap.appendChild(cb);
      }

      const content = document.createElement("div");
      content.className = "padocs-block-content flex-1";
      content.contentEditable = String(this.editable);
      content.innerHTML = block.html || "";
      if (i === 0 && block.type === "paragraph") {
        content.dataset.placeholder = this.placeholder;
      }

      if (this.editable) {
        content.addEventListener("focus", () => this.sendCursor(block.id));
        content.addEventListener("input", () => this.onBlockInput(block, content, i));
        content.addEventListener("keydown", (e) => this.onBlockKeydown(e, block, content, i));
      }

      wrap.appendChild(content);
      this.host.appendChild(wrap);
    });

    this.renderRemoteCursors();

    if (focusedBlockId) {
      const target = this.host.querySelector(
        `[data-block-id="${CSS.escape(focusedBlockId)}"] .padocs-block-content`
      );
      if (target) this.focusEnd(target);
    }
  }

  onBlockInput(block, el, index) {
    const plain = el.textContent || "";

    // Slash menu trigger
    if (plain.startsWith("/") && !plain.includes(" ")) {
      this.openSlashMenu(block.id, el, plain.slice(1).toLowerCase());
    } else if (this.slashBlockId === block.id) {
      this.closeSlashMenu();
    }

    // Markdown block shortcuts at start of paragraph
    if (block.type === "paragraph") {
      const rules = [
        [/^#\s$/, "h1"],
        [/^##\s$/, "h2"],
        [/^###\s$/, "h3"],
        [/^[-*]\s$/, "bullet"],
        [/^1\.\s$/, "numbered"],
        [/^\[\]\s$/, "check"],
        [/^>\s$/, "quote"],
        [/^```$/, "code"],
        [/^---$/, "hr"],
      ];
      for (const [re, nextType] of rules) {
        if (re.test(plain)) {
          block.type = nextType;
          block.html = "";
          if (nextType === "hr") {
            this.blocks.splice(index + 1, 0, this.makeBlock("paragraph", ""));
          }
          this.renderBlocks();
          const focusIdx = nextType === "hr" ? index + 1 : index;
          this.focusBlock(focusIdx, true);
          this.scheduleSync();
          return;
        }
      }
    }

    block.html = el.innerHTML;
    this.scheduleSync();
  }

  onBlockKeydown(e, block, el, index) {
    if (this.slashBlockId === block.id) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        this.moveSlashSelection(1);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        this.moveSlashSelection(-1);
        return;
      }
      if (e.key === "Enter") {
        e.preventDefault();
        this.applySlashSelection();
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        this.closeSlashMenu();
        return;
      }
    }

    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
      if (block.type === "code") return; // Enter inserts newline inside code block
      e.preventDefault();
      const continueType =
        (block.type === "bullet" || block.type === "numbered" || block.type === "check") &&
        (el.textContent || "").trim() !== ""
          ? block.type
          : "paragraph";

      if (
        (block.type === "bullet" || block.type === "numbered" || block.type === "check") &&
        (el.textContent || "").trim() === ""
      ) {
        block.type = "paragraph";
        this.renderBlocks();
        this.focusBlock(index, true);
        this.scheduleSync();
        return;
      }

      const next = this.makeBlock(continueType, "");
      this.insertBlockAfter(index, next);
      return;
    }

    if (e.key === "Backspace" && (el.textContent || "") === "") {
      if (block.type !== "paragraph") {
        e.preventDefault();
        block.type = "paragraph";
        this.renderBlocks();
        this.focusBlock(index, true);
        this.scheduleSync();
      } else if (index > 0) {
        e.preventDefault();
        this.removeBlockAt(index);
      }
      return;
    }

    if (e.key === "ArrowUp" && index > 0 && this.atStart(el)) {
      e.preventDefault();
      this.focusBlock(index - 1, true);
    } else if (e.key === "ArrowDown" && index < this.blocks.length - 1 && this.atEnd(el)) {
      e.preventDefault();
      this.focusBlock(index + 1, false);
    }
  }

  insertBlockAfter(index, block) {
    this.blocks.splice(index + 1, 0, block);
    this.renderBlocks();
    this.focusBlock(index + 1, false);
    this.scheduleSync();
  }

  removeBlockAt(index) {
    if (this.blocks.length <= 1) {
      this.blocks[0] = this.makeBlock("paragraph", "");
      this.renderBlocks();
      this.focusBlock(0, false);
      this.scheduleSync();
      return;
    }
    this.blocks.splice(index, 1);
    this.renderBlocks();
    this.focusBlock(Math.max(0, index - 1), true);
    this.scheduleSync();
  }

  focusBlock(index, toEnd = false) {
    const b = this.blocks[index];
    if (!b) return;
    const el = this.host.querySelector(
      `[data-block-id="${CSS.escape(b.id)}"] .padocs-block-content`
    );
    if (!el) return;
    if (toEnd) this.focusEnd(el);
    else el.focus();
  }

  focusEnd(el) {
    el.focus();
    const range = document.createRange();
    range.selectNodeContents(el);
    range.collapse(false);
    const sel = window.getSelection();
    sel.removeAllRanges();
    sel.addRange(range);
  }

  atStart(el) {
    const sel = window.getSelection();
    if (!sel || !sel.rangeCount) return false;
    const r = sel.getRangeAt(0);
    return r.collapsed && r.startOffset === 0 && (r.startContainer === el || r.startContainer === el.firstChild);
  }

  atEnd(el) {
    const sel = window.getSelection();
    if (!sel || !sel.rangeCount) return false;
    const r = sel.getRangeAt(0);
    const len = r.endContainer.nodeType === 3 ? r.endContainer.length : r.endContainer.childNodes.length;
    return r.collapsed && r.endOffset === len;
  }

  scheduleSync() {
    this.cacheLocal(true);
    clearTimeout(this.sendTimer);
    this.sendTimer = setTimeout(() => this.pushUpdateNow(), 180);
  }

  pushUpdateNow() {
    if (!this.editable || this.previewingVersion) return;
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ type: "update", blocks: this.blocks }));
    } else {
      this.offlineDirty = true;
      this.setSyncState(navigator.onLine ? "server-down" : "offline");
    }
  }

  sendCursor(blockId) {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ type: "cursor", block_id: blockId }));
    }
  }

  cacheLocal(dirty) {
    if (this.publicToken) return;
    idbPut(this.docId, { blocks: this.blocks, dirty, savedAt: Date.now() });
  }

  // --- Floating formatting toolbar ---
  buildToolbar() {
    const bar = document.createElement("div");
    bar.className = "padocs-toolbar";
    bar.hidden = true;
    const actions = [
      { label: "B", cmd: "bold", title: "Bold" },
      { label: "I", cmd: "italic", title: "Italic" },
      { label: "U", cmd: "underline", title: "Underline" },
      { label: "S", cmd: "strikeThrough", title: "Strikethrough" },
      { label: "</>", cmd: "code", title: "Inline code" },
      { label: "Link", cmd: "link", title: "Add link" },
    ];
    for (const a of actions) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.textContent = a.label;
      btn.title = a.title;
      btn.addEventListener("mousedown", (e) => {
        e.preventDefault();
        if (a.cmd === "code") {
          const sel = window.getSelection();
          if (sel && sel.rangeCount) {
            const text = sel.toString();
            document.execCommand("insertHTML", false, `<code>${text.replace(/</g, "&lt;")}</code>`);
          }
        } else if (a.cmd === "link") {
          const url = prompt("URL:");
          if (url && /^https?:\/\/|^\//.test(url.trim())) {
            document.execCommand("createLink", false, url.trim());
          }
        } else {
          document.execCommand(a.cmd, false);
        }
        this.syncFocusedBlock();
      });
      bar.appendChild(btn);
    }
    document.body.appendChild(bar);
    return bar;
  }

  syncFocusedBlock() {
    const blockEl = document.activeElement?.closest?.("[data-block-id]");
    if (!blockEl) return;
    const b = this.blocks.find((x) => x.id === blockEl.dataset.blockId);
    const content = blockEl.querySelector(".padocs-block-content");
    if (b && content) {
      b.html = content.innerHTML;
      this.scheduleSync();
    }
  }

  // --- Slash command menu ---
  buildSlashMenu() {
    const menu = document.createElement("div");
    menu.className = "padocs-slash-menu";
    menu.hidden = true;
    document.body.appendChild(menu);
    return menu;
  }

  openSlashMenu(blockId, anchorEl, filter) {
    this.slashBlockId = blockId;
    const items = SLASH_COMMANDS.filter(
      (c) => !filter || c.label.toLowerCase().includes(filter) || c.type.includes(filter)
    );
    if (!items.length) return this.closeSlashMenu();
    this.slashItems = items;
    this.slashIdx = 0;
    this.slashMenu.innerHTML = "";
    items.forEach((item, idx) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "padocs-slash-item";
      btn.dataset.active = String(idx === 0);
      btn.innerHTML = `<span>${item.label}</span><kbd>${item.hint}</kbd>`;
      btn.addEventListener("mousedown", (e) => {
        e.preventDefault();
        this.slashIdx = idx;
        this.applySlashSelection();
      });
      this.slashMenu.appendChild(btn);
    });
    const rect = anchorEl.getBoundingClientRect();
    this.slashMenu.style.left = `${Math.min(rect.left, window.innerWidth - 240)}px`;
    this.slashMenu.style.top = `${Math.min(rect.bottom + 6, window.innerHeight - 290)}px`;
    this.slashMenu.hidden = false;
  }

  moveSlashSelection(delta) {
    if (!this.slashItems?.length) return;
    this.slashIdx = (this.slashIdx + delta + this.slashItems.length) % this.slashItems.length;
    this.slashMenu.querySelectorAll(".padocs-slash-item").forEach((el, i) => {
      el.dataset.active = String(i === this.slashIdx);
    });
  }

  applySlashSelection() {
    const cmd = this.slashItems?.[this.slashIdx];
    const idx = this.blocks.findIndex((b) => b.id === this.slashBlockId);
    this.closeSlashMenu();
    if (!cmd || idx < 0) return;
    this.blocks[idx].type = cmd.type;
    this.blocks[idx].html = "";
    if (cmd.type === "hr") {
      this.blocks.splice(idx + 1, 0, this.makeBlock("paragraph", ""));
    }
    this.renderBlocks();
    this.focusBlock(cmd.type === "hr" ? idx + 1 : idx, false);
    this.scheduleSync();
  }

  closeSlashMenu() {
    this.slashBlockId = null;
    this.slashMenu.hidden = true;
  }

  // --- Image paste & drop upload ---
  async uploadImageFile(file) {
    if (!this.editable || !file.type.startsWith("image/")) return;
    const res = await fetch(`/documents/${encodeURIComponent(this.docId)}/files`, {
      method: "POST",
      body: file,
    });
    if (!res.ok) return;
    const data = await res.json();
    if (data.url) {
      this.blocks.push({
        id: uid(),
        type: "image",
        html: "",
        checked: false,
        url: data.url,
        caption: file.name || "",
      });
      this.blocks.push(this.makeBlock("paragraph", ""));
      this.renderBlocks();
      this.scheduleSync();
    }
  }

  bindEvents() {
    document.addEventListener("selectionchange", () => {
      if (!this.editable || this.previewingVersion) {
        this.toolbar.hidden = true;
        return;
      }
      const sel = window.getSelection();
      if (!sel || sel.isCollapsed || !this.host.contains(sel.anchorNode)) {
        this.toolbar.hidden = true;
        return;
      }
      const rect = sel.getRangeAt(0).getBoundingClientRect();
      this.toolbar.style.left = `${Math.max(8, rect.left + rect.width / 2 - 110)}px`;
      this.toolbar.style.top = `${Math.max(8, rect.top - 42)}px`;
      this.toolbar.hidden = false;
    });

    this.host.addEventListener("paste", (e) => {
      const files = Array.from(e.clipboardData?.files || []).filter((f) =>
        f.type.startsWith("image/")
      );
      if (files.length) {
        e.preventDefault();
        files.forEach((f) => this.uploadImageFile(f));
      }
    });

    this.host.addEventListener("dragover", (e) => {
      if (this.editable && Array.from(e.dataTransfer?.types || []).includes("Files")) {
        e.preventDefault();
      }
    });

    this.host.addEventListener("drop", (e) => {
      const files = Array.from(e.dataTransfer?.files || []).filter((f) =>
        f.type.startsWith("image/")
      );
      if (files.length && this.editable) {
        e.preventDefault();
        files.forEach((f) => this.uploadImageFile(f));
      }
    });

    window.addEventListener("online", () => {
      if (!this.ws || this.ws.readyState !== WebSocket.OPEN) this.connect();
    });
    window.addEventListener("offline", () => this.setSyncState("offline"));

    // History version preview / leave preview events triggered by Topcoat buttons
    window.addEventListener("padocs:preview-version", (e) => {
      const { blocks } = e.detail || {};
      if (!Array.isArray(blocks)) return;
      this.savedLiveBlocks = this.blocks;
      this.previewingVersion = true;
      this.editable = false;
      this.blocks = blocks;
      this.renderBlocks();
    });
    window.addEventListener("padocs:leave-preview", () => {
      if (!this.previewingVersion) return;
      this.previewingVersion = false;
      this.editable = this.root.dataset.editable === "true";
      if (this.savedLiveBlocks) this.blocks = this.savedLiveBlocks;
      this.renderBlocks();
    });
  }
}

function mountEditors() {
  document.querySelectorAll("[data-padocs-editor]").forEach((el) => {
    if (el.dataset.mounted) return;
    el.dataset.mounted = "1";
    new PadocsEditor(el);
  });
}

if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", mountEditors);
} else {
  mountEditors();
}
new MutationObserver(() => mountEditors()).observe(document.body || document.documentElement, {
  childList: true,
  subtree: true,
});
