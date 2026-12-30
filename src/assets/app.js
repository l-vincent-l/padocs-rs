// Padocs-rs minimal zero-framework browser chrome (~140 lines, pure vanilla JS).
(() => {
  const root = document.documentElement;
  const systemTheme = () =>
    window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";

  const readStore = (k) => {
    try { return localStorage.getItem(k); } catch { return null; }
  };
  const writeStore = (k, v) => {
    try { localStorage.setItem(k, v); } catch {}
  };
  const removeStore = (k) => {
    try { localStorage.removeItem(k); } catch {}
  };

  const applyTheme = (theme) => {
    if (theme === "system") {
      removeStore("padocs:theme");
      root.setAttribute("data-theme", systemTheme());
      root.setAttribute("data-theme-source", "system");
    } else {
      writeStore("padocs:theme", theme);
      root.setAttribute("data-theme", theme);
      root.setAttribute("data-theme-source", "user");
    }
  };

  const applyPalette = (palette) => {
    const valid = palette === "prune" ? "prune" : "braun";
    writeStore("padocs:palette", valid);
    root.setAttribute("data-palette", valid);
  };

  const applyLayout = (layout) => {
    const valid = layout === "full" ? "full" : "sheet";
    writeStore("padocs:layout", valid);
    root.setAttribute("data-layout", valid);
  };

  // Initialize before first paint
  applyTheme(readStore("padocs:theme") || "system");
  applyPalette(readStore("padocs:palette") || "braun");
  applyLayout(readStore("padocs:layout") || "sheet");

  window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => {
    if (root.getAttribute("data-theme-source") === "system") {
      root.setAttribute("data-theme", systemTheme());
    }
  });

  // Restore tree panel state on desktop
  const restoreTree = () => {
    const ws = document.getElementById("workspace");
    if (!ws) return;
    if (window.innerWidth >= 1024 && readStore("padocs:tree") === "open") {
      ws.setAttribute("data-tree-open", "");
    }
  };

  const toggleTree = (forceOpen) => {
    const ws = document.getElementById("workspace");
    if (!ws) return;
    const nextOpen =
      typeof forceOpen === "boolean" ? forceOpen : !ws.hasAttribute("data-tree-open");
    if (nextOpen) {
      ws.setAttribute("data-tree-open", "");
      if (window.innerWidth >= 1024) writeStore("padocs:tree", "open");
    } else {
      ws.removeAttribute("data-tree-open");
      if (window.innerWidth >= 1024) writeStore("padocs:tree", "closed");
    }
  };

  // Event delegation for theme/palette/layout, tree, copy link, dropdowns
  document.addEventListener("click", async (e) => {
    const themeBtn = e.target.closest("[data-set-theme]");
    if (themeBtn) {
      applyTheme(themeBtn.dataset.setTheme);
      return;
    }
    const paletteBtn = e.target.closest("[data-set-palette]");
    if (paletteBtn) {
      applyPalette(paletteBtn.dataset.setPalette);
      return;
    }
    const layoutBtn = e.target.closest("[data-set-layout]");
    if (layoutBtn) {
      applyLayout(layoutBtn.dataset.setLayout);
      return;
    }
    if (e.target.closest("[data-tree-toggle]")) {
      toggleTree();
      return;
    }
    if (e.target.closest("[data-tree-open]")) {
      toggleTree(true);
      return;
    }
    const copyBtn = e.target.closest("[data-copy-target]");
    if (copyBtn) {
      const input = document.querySelector(copyBtn.dataset.copyTarget);
      if (input) {
        try {
          await navigator.clipboard.writeText(input.value);
          copyBtn.dataset.copied = "true";
          setTimeout(() => delete copyBtn.dataset.copied, 1500);
        } catch {
          input.select();
        }
      }
      return;
    }
  });

  // Global keyboard shortcuts: Ctrl+K (quick search), Ctrl+\ (tree toggle), Escape (close menus)
  window.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey) {
      if (e.key.toLowerCase() === "k") {
        const btn = document.getElementById("search-button");
        if (btn) {
          e.preventDefault();
          btn.click();
          setTimeout(() => document.getElementById("quick-search-input")?.focus(), 40);
        }
      } else if (e.key === "\\") {
        if (document.getElementById("workspace")) {
          e.preventDefault();
          toggleTree();
        }
      }
    }
  }, true);

  // Auto-growing title textarea + Enter jumps into editor
  const initTitle = () => {
    const titleEl = document.getElementById("document-title");
    if (!titleEl || titleEl.dataset.bound) return;
    titleEl.dataset.bound = "1";
    const resize = () => {
      titleEl.style.height = "auto";
      titleEl.style.height = titleEl.scrollHeight + "px";
    };
    resize();
    let timer = null;
    const save = () => {
      const docId = titleEl.dataset.documentId;
      if (!docId || titleEl.readOnly) return;
      fetch(`/documents/${encodeURIComponent(docId)}/rename`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ title: titleEl.value }),
      }).then(() => {
        const crumb = document.getElementById("breadcrumb-current");
        if (crumb) crumb.textContent = titleEl.value.trim() || titleEl.placeholder;
      }).catch(() => {});
    };
    titleEl.addEventListener("input", () => {
      const flat = titleEl.value.replace(/[ \t]*[\r\n]+[ \t]*/g, " ");
      if (flat !== titleEl.value) titleEl.value = flat;
      resize();
      clearTimeout(timer);
      timer = setTimeout(save, 350);
    });
    titleEl.addEventListener("blur", () => {
      clearTimeout(timer);
      save();
    });
    titleEl.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && !e.isComposing) {
        e.preventDefault();
        clearTimeout(timer);
        save();
        document
          .querySelector("[data-padocs-editor]")
          ?.dispatchEvent(new CustomEvent("padocs:edit-start"));
      }
    });
  };

  // Drag & drop reordering and moving in the document tree
  const initTreeDnd = () => {
    const tree = document.getElementById("documents-tree");
    if (!tree || tree.dataset.bound) return;
    tree.dataset.bound = "1";
    let draggedId = null;

    tree.addEventListener("dragstart", (e) => {
      const row = e.target.closest("[data-document-row][draggable='true']");
      if (!row) return;
      draggedId = row.dataset.documentId;
      e.dataTransfer.effectAllowed = "move";
      e.dataTransfer.setData("text/plain", draggedId);
      row.style.opacity = "0.45";
    });
    tree.addEventListener("dragend", (e) => {
      const row = e.target.closest("[data-document-row]");
      if (row) row.style.opacity = "";
      tree.querySelectorAll("[data-drop-over]").forEach((el) => el.removeAttribute("data-drop-over"));
      draggedId = null;
    });
    tree.addEventListener("dragover", (e) => {
      if (!draggedId) return;
      const row = e.target.closest("[data-document-row]");
      if (!row || row.dataset.documentId === draggedId) return;
      e.preventDefault();
      tree.querySelectorAll("[data-drop-over]").forEach((el) => {
        if (el !== row) el.removeAttribute("data-drop-over");
      });
      const rect = row.getBoundingClientRect();
      const ratio = (e.clientY - rect.top) / rect.height;
      const place = ratio < 0.25 ? "before" : ratio > 0.75 ? "after" : "into";
      row.setAttribute("data-drop-over", place);
    });
    tree.addEventListener("drop", async (e) => {
      const row = e.target.closest("[data-document-row]");
      if (!row || !draggedId || row.dataset.documentId === draggedId) return;
      e.preventDefault();
      const place = row.getAttribute("data-drop-over") || "into";
      const targetId = row.dataset.documentId;
      row.removeAttribute("data-drop-over");

      const body =
        place === "into"
          ? { action: "move", id: draggedId, parent_id: targetId }
          : { action: "place", id: draggedId, sibling_id: targetId, place };

      const res = await fetch("/documents/tree-move", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(body),
      });
      if (res.ok) window.location.reload();
    });
  };

  // File / zip import handler on /documents
  const initImport = () => {
    document.querySelectorAll("input[data-padocs-import]").forEach((input) => {
      if (input.dataset.bound) return;
      input.dataset.bound = "1";
      input.addEventListener("change", async () => {
        if (!input.files || input.files.length === 0) return;
        const formData = new FormData();
        for (const f of input.files) {
          formData.append("files", f, f.webkitRelativePath || f.name);
        }
        const group = document.getElementById("new-document-group");
        if (group) group.setAttribute("aria-busy", "true");
        try {
          const res = await fetch("/documents/import", { method: "POST", body: formData });
          const data = await res.json();
          if (res.ok && data.redirect) {
            window.location.href = data.redirect;
          } else {
            window.location.reload();
          }
        } catch {
          window.location.reload();
        } finally {
          if (group) group.removeAttribute("aria-busy");
          input.value = "";
        }
      });
    });
  };

  const boot = () => {
    restoreTree();
    initTitle();
    initTreeDnd();
    initImport();
  };

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", boot);
  } else {
    boot();
  }
  // Re-run after Topcoat client-side navigation swaps
  new MutationObserver(() => boot()).observe(document.body || document.documentElement, {
    childList: true,
    subtree: true,
  });
})();
