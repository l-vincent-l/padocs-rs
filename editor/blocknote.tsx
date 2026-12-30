// BlockNoteJS collaborative editor mounted inside Topcoat's document page.
// Uses native Yjs binary sync over Topcoat WebSockets + IndexedDB offline cache.
import * as React from "react";
import { createRoot, Root } from "react-dom/client";
import * as Y from "yjs";
import { IndexeddbPersistence } from "y-indexeddb";
import { BlockNoteEditor, User } from "@blocknote/core";
import { useCreateBlockNote } from "@blocknote/react";
import { BlockNoteView } from "@blocknote/mantine";
import { withCollaboration, YjsThreadStore } from "@blocknote/core/yjs";
import {
  CommentsExtension,
  DefaultThreadStoreAuth,
  ThreadStore,
} from "@blocknote/core/comments";
import { en, fr } from "@blocknote/core/locales";

import { TopcoatYjsProvider } from "./provider";

const FRAGMENT = "document-store";

const USER_COLORS = [
  "#c24115",
  "#2563eb",
  "#2c7a56",
  "#7c3aed",
  "#b45309",
  "#be123c",
  "#0891b2",
  "#4f46e5",
];

const french = {
  ...fr,
  file_panel: {
    ...fr.file_panel,
    upload: {
      ...fr.file_panel.upload,
      title: "Importer",
      file_placeholder: {
        image: "Importer une image",
        video: "Importer une vidéo",
        audio: "Importer un fichier audio",
        file: "Importer un fichier",
      },
      upload_error: "Erreur : le fichier n'a pas pu être envoyé",
    },
  },
};

function getDictionary() {
  return document.documentElement.lang?.startsWith("en") ? en : french;
}

function colorForUser(seed: string): string {
  let sum = 0;
  for (let i = 0; i < seed.length; i++) sum = (sum + seed.charCodeAt(i)) | 0;
  return USER_COLORS[Math.abs(sum) % USER_COLORS.length];
}

function base64ToBytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return bytes;
}

async function uploadImage(documentId: string, file: File): Promise<string> {
  const response = await fetch(`/documents/${encodeURIComponent(documentId)}/files`, {
    method: "POST",
    body: file,
    headers: { "content-type": "application/octet-stream" },
  });
  if (!response.ok) {
    throw new Error(`Upload failed (${response.status})`);
  }
  const reply = await response.json();
  if (typeof reply?.url !== "string") throw new Error("Invalid upload response");
  return reply.url;
}

type ResolveUsers = (ids: string[]) => Promise<User[]>;

function EditorComponent({
  provider,
  fragment,
  userName,
  userColor,
  editable,
  threadStore,
  resolveUsers,
  uploadFile,
  onReady,
}: {
  provider: TopcoatYjsProvider;
  fragment: Y.XmlFragment;
  userName: string;
  userColor: string;
  editable: boolean;
  threadStore: ThreadStore;
  resolveUsers: ResolveUsers;
  uploadFile?: (file: File) => Promise<string>;
  onReady: (editor: BlockNoteEditor<any, any, any>) => void;
}) {
  const editor = useCreateBlockNote(
    withCollaboration({
      collaboration: {
        provider: provider as any,
        fragment,
        user: { name: userName, color: userColor },
      },
      extensions: [CommentsExtension({ threadStore, resolveUsers })],
      uploadFile,
      dictionary: getDictionary(),
    }),
  );

  React.useEffect(() => {
    onReady(editor);
  }, [editor]);

  return <BlockNoteView editor={editor} editable={editable} theme="light" />;
}

function VersionComponent({
  fragment,
  threadStore,
  resolveUsers,
}: {
  fragment: Y.XmlFragment;
  threadStore: ThreadStore;
  resolveUsers: ResolveUsers;
}) {
  const editor = useCreateBlockNote(
    withCollaboration({
      collaboration: { fragment, user: { name: "", color: "#9ca3af" } },
      extensions: [CommentsExtension({ threadStore, resolveUsers })],
      dictionary: getDictionary(),
    }),
  );
  return <BlockNoteView editor={editor} editable={false} theme="light" />;
}

interface MountedHandle {
  unmount: () => void;
  showVersion: (state: Uint8Array) => void;
  hideVersion: () => void;
  restoreVersion: () => void;
}

const mounted = new WeakMap<HTMLElement, MountedHandle>();

function mountBlockNote(el: HTMLElement): MountedHandle {
  const documentId = el.dataset.documentId || "";
  const userId = el.dataset.userId || "public";
  const userName = el.dataset.userName || "Reader";
  const publicToken = el.dataset.publicToken || "";
  let editable = el.dataset.editable === "true" && !publicToken;

  const editorNode = el.querySelector<HTMLElement>("[data-editor]");
  if (!editorNode) throw new Error("[data-editor] container missing");

  const toastEl = el.querySelector<HTMLElement>("[data-sync-status]");
  const setSyncState = (state: "synced" | "syncing" | "offline" | "server-down") => {
    document.querySelectorAll<HTMLElement>("[data-sync-indicator]").forEach((ind) => {
      ind.dataset.state = state;
    });
    if (toastEl) {
      toastEl.dataset.state = state === "offline" || state === "server-down" ? state : "hidden";
    }
  };

  const ydoc = new Y.Doc();
  const wsPath = publicToken
    ? `/ws/public/${encodeURIComponent(publicToken)}`
    : `/ws/documents/${encodeURIComponent(documentId)}`;

  const showEditor = () => {
    el.querySelector("[data-skeleton]")?.remove();
    editorNode.hidden = false;
  };

  const renderViewers = (peers: Array<{ user_id: string; label: string; color: string }>) => {
    const list = document.getElementById("viewers");
    if (!list) return;
    list.innerHTML = "";
    const seen = new Set<string>();
    for (const p of peers) {
      if (p.user_id === userId || seen.has(p.user_id)) continue;
      seen.add(p.user_id);
      const li = document.createElement("li");
      li.title = p.label;
      li.className =
        "flex size-6 items-center justify-center rounded-[3px] border border-(--color-border-strong) bg-base-100 font-mono text-[10.5px] font-medium uppercase text-base-content";
      li.style.borderColor = p.color;
      li.textContent = (p.label[0] || "?").toUpperCase();
      list.appendChild(li);
    }
  };

  const provider = new TopcoatYjsProvider(wsPath, ydoc, !editable, {
    onTitleChanged: (title, updatedAt) => {
      const titleInput = document.getElementById("document-title") as HTMLTextAreaElement | null;
      if (titleInput && document.activeElement !== titleInput && title !== null) {
        titleInput.value = title;
        titleInput.style.height = "auto";
        titleInput.style.height = `${titleInput.scrollHeight}px`;
      }
      const pubTitle = document.getElementById("public-title");
      if (pubTitle) {
        pubTitle.textContent = title || pubTitle.dataset.untitled || "Untitled";
      }
      const crumb = document.getElementById("breadcrumb-current");
      if (crumb && title) crumb.textContent = title;
      const tsEl = document.getElementById("last-update-time");
      if (tsEl && updatedAt) tsEl.textContent = `${updatedAt.replace("T", " ").slice(0, 19)} UTC`;
    },
    onPresence: renderViewers,
    onAccessChanged: (nextEditable) => {
      editable = nextEditable && !publicToken;
      renderApp();
    },
    onRevoked: () => {
      window.location.href = publicToken ? location.href : "/documents";
    },
  });

  let connectedOnce = false;
  setSyncState(navigator.onLine ? "syncing" : "offline");
  provider.on("status", ({ status }: { status: string }) => {
    if (status === "connected") {
      connectedOnce = true;
      setSyncState(provider.synced ? "synced" : "syncing");
    } else {
      setSyncState(navigator.onLine ? (connectedOnce ? "server-down" : "syncing") : "offline");
    }
  });
  provider.on("sync", (isSynced: boolean) => {
    if (isSynced) {
      connectedOnce = true;
      showEditor();
      setSyncState("synced");
    }
  });

  const persistence = publicToken
    ? null
    : new IndexeddbPersistence(`padocs:${userId}:${documentId}`, ydoc);
  const fragment = ydoc.getXmlFragment(FRAGMENT);
  persistence?.whenSynced.then(() => {
    if (fragment.length > 0) showEditor();
  });

  const resolveUsers: ResolveUsers = async (ids: string[]) => {
    if (publicToken || !ids.length) {
      return ids.map((id) => ({ id, username: "Member", avatarUrl: "" }));
    }
    try {
      const res = await fetch(`/documents/${encodeURIComponent(documentId)}/resolve-users`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ ids }),
      });
      if (!res.ok) throw new Error("resolve failed");
      const data = await res.json();
      return data.users ?? [];
    } catch {
      return ids.map((id) => ({ id, username: "Member", avatarUrl: "" }));
    }
  };

  const threadStore = new YjsThreadStore(
    userId,
    ydoc.getMap("threads"),
    new DefaultThreadStoreAuth(userId, editable && !publicToken ? "editor" : "comment"),
  );

  let editor: BlockNoteEditor<any, any, any> | null = null;
  const root: Root = createRoot(editorNode);
  const userColor = colorForUser(userId);

  const renderApp = () => {
    root.render(
      <EditorComponent
        provider={provider}
        fragment={fragment}
        userName={userName}
        userColor={userColor}
        editable={editable}
        threadStore={threadStore}
        resolveUsers={resolveUsers}
        uploadFile={editable && !publicToken ? (f) => uploadImage(documentId, f) : undefined}
        onReady={(ed) => {
          editor = ed;
        }}
      />,
    );
  };
  renderApp();

  // Click empty space below editor -> focus end
  const onClickSpace = (event: MouseEvent) => {
    if (!editor || !editable || editorNode.hidden) return;
    if (event.target !== el && event.target !== editorNode) return;
    event.preventDefault();
    const last = editor.document[editor.document.length - 1];
    if (last && Array.isArray(last.content)) {
      editor.setTextCursorPosition(last, "end");
    } else if (last) {
      const [p] = editor.insertBlocks([{ type: "paragraph" }], last, "after");
      editor.setTextCursorPosition(p, "end");
    }
    editor.focus();
  };
  el.addEventListener("mousedown", onClickSpace);

  // Enter in title -> focus start of editor
  const onEditStart = () => {
    if (!editor || !editable || editorNode.hidden) return;
    const first = editor.document[0];
    if (first && Array.isArray(first.content)) {
      editor.setTextCursorPosition(first, "start");
    } else if (first) {
      const [p] = editor.insertBlocks([{ type: "paragraph" }], first, "before");
      editor.setTextCursorPosition(p, "start");
    }
    editor.focus();
  };
  el.addEventListener("padocs:edit-start", onEditStart);

  // History version preview & non-destructive restore
  let version: { state: Uint8Array; doc: Y.Doc; root: Root; node: HTMLElement } | null = null;

  const hideVersion = () => {
    if (!version) return;
    const { doc, root: vRoot, node } = version;
    version = null;
    vRoot.unmount();
    node.remove();
    doc.destroy();
    editorNode.hidden = false;
  };

  const showVersion = (state: Uint8Array) => {
    hideVersion();
    const vDoc = new Y.Doc();
    Y.applyUpdate(vDoc, state);
    const node = document.createElement("div");
    node.dataset.version = "";
    editorNode.after(node);
    editorNode.hidden = true;
    el.querySelector("[data-skeleton]")?.remove();

    const vRoot = createRoot(node);
    vRoot.render(
      <VersionComponent
        fragment={vDoc.getXmlFragment(FRAGMENT)}
        threadStore={
          new YjsThreadStore(
            userId,
            vDoc.getMap("threads"),
            new DefaultThreadStoreAuth(userId, "comment"),
          )
        }
        resolveUsers={resolveUsers}
      />,
    );
    version = { state, doc: vDoc, root: vRoot, node };
  };

  const restoreVersion = () => {
    if (!version || !editable) return;
    const past = new Y.Doc();
    Y.applyUpdate(past, version.state);
    const nodes = past
      .getXmlFragment(FRAGMENT)
      .toArray()
      .map((n) => n.clone());
    ydoc.transact(() => {
      fragment.delete(0, fragment.length);
      fragment.insert(0, nodes);
    });
    past.destroy();
    hideVersion();
  };

  const onPreviewEvent = (e: Event) => {
    const detail = (e as CustomEvent).detail;
    if (detail?.state_b64) {
      showVersion(base64ToBytes(detail.state_b64));
    }
  };
  const onLeavePreview = () => hideVersion();
  const onRestorePreview = () => restoreVersion();

  window.addEventListener("padocs:preview-version", onPreviewEvent);
  window.addEventListener("padocs:leave-preview", onLeavePreview);
  window.addEventListener("padocs:restore-preview", onRestorePreview);

  const unmount = () => {
    el.removeEventListener("mousedown", onClickSpace);
    el.removeEventListener("padocs:edit-start", onEditStart);
    window.removeEventListener("padocs:preview-version", onPreviewEvent);
    window.removeEventListener("padocs:leave-preview", onLeavePreview);
    window.removeEventListener("padocs:restore-preview", onRestorePreview);
    try {
      hideVersion();
      root.unmount();
    } finally {
      provider.destroy();
      persistence?.destroy();
      ydoc.destroy();
    }
  };

  return { unmount, showVersion, hideVersion, restoreVersion };
}

function scanAndMount() {
  document.querySelectorAll<HTMLElement>("[data-padocs-editor]").forEach((el) => {
    if (mounted.has(el)) return;
    mounted.set(el, mountBlockNote(el));
  });
}

if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", scanAndMount);
} else {
  scanAndMount();
}

new MutationObserver(() => scanAndMount()).observe(document.body || document.documentElement, {
  childList: true,
  subtree: true,
});
