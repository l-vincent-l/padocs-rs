// Tests the theme / palette / layout initializer and click delegation in src/assets/app.js.
import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const appJs = fs.readFileSync(
  path.resolve(__dirname, "../../src/assets/app.js"),
  "utf8",
);

function runAppJs({ stored = {}, darkMode = false, storageThrows = false } = {}) {
  const rootAttrs = new Map();
  const root = {
    hasAttribute: (k) => rootAttrs.has(k),
    getAttribute: (k) => rootAttrs.get(k) ?? null,
    setAttribute: (k, v) => rootAttrs.set(k, String(v)),
    removeAttribute: (k) => rootAttrs.delete(k),
  };

  const store = new Map(Object.entries(stored));
  const localStorage = {
    getItem(k) {
      if (storageThrows === true || storageThrows === "get") throw new Error("SecurityError");
      return store.has(k) ? store.get(k) : null;
    },
    setItem(k, v) {
      if (storageThrows === true || storageThrows === "set") throw new Error("QuotaExceededError");
      store.set(k, String(v));
    },
    removeItem(k) {
      if (storageThrows === true || storageThrows === "remove") throw new Error("SecurityError");
      store.delete(k);
    },
  };

  const docListeners = new Map();
  const winListeners = new Map();
  let isDark = darkMode;
  const mediaListeners = [];

  const windowObj = {
    innerWidth: 1280,
    matchMedia: () => ({
      get matches() {
        return isDark;
      },
      addEventListener(event, fn) {
        if (event === "change") mediaListeners.push(fn);
      },
    }),
    addEventListener(event, fn) {
      if (!winListeners.has(event)) winListeners.set(event, []);
      winListeners.get(event).push(fn);
    },
  };

  const documentObj = {
    documentElement: root,
    readyState: "complete",
    getElementById: () => null,
    querySelector: () => null,
    querySelectorAll: () => [],
    addEventListener(event, fn) {
      if (!docListeners.has(event)) docListeners.set(event, []);
      docListeners.get(event).push(fn);
    },
    click(selector, dataset) {
      const target = {
        closest: (s) => (s === selector ? { dataset } : null),
      };
      for (const fn of docListeners.get("click") || []) {
        fn({ target });
      }
    },
  };

  const context = vm.createContext({
    document: documentObj,
    window: windowObj,
    localStorage,
    MutationObserver: class {
      observe() {}
    },
    setTimeout,
    clearTimeout,
  });

  vm.runInContext(appJs, context);

  return {
    root,
    store,
    document: documentObj,
    setDarkMode(value) {
      isDark = value;
      for (const fn of mediaListeners) fn();
    },
  };
}

describe("app.js preference initialization and delegation", () => {
  test("initializes default theme, palette and layout", () => {
    const env = runAppJs({ darkMode: false });
    assert.equal(env.root.getAttribute("data-theme"), "light");
    assert.equal(env.root.getAttribute("data-theme-source"), "system");
    assert.equal(env.root.getAttribute("data-palette"), "braun");
    assert.equal(env.root.getAttribute("data-layout"), "sheet");
  });

  test("restores saved values and sanitizes unknown palette/layout values", () => {
    const saved = runAppJs({
      stored: { "padocs:theme": "dark", "padocs:palette": "prune", "padocs:layout": "full" },
    });
    assert.equal(saved.root.getAttribute("data-theme"), "dark");
    assert.equal(saved.root.getAttribute("data-theme-source"), "user");
    assert.equal(saved.root.getAttribute("data-palette"), "prune");
    assert.equal(saved.root.getAttribute("data-layout"), "full");

    const invalid = runAppJs({
      stored: { "padocs:palette": "neon", "padocs:layout": "wide" },
    });
    assert.equal(invalid.root.getAttribute("data-palette"), "braun");
    assert.equal(invalid.root.getAttribute("data-layout"), "sheet");
  });

  test("responds to preference button clicks and system dark-mode changes", () => {
    const env = runAppJs({ darkMode: false });

    env.document.click("[data-set-palette]", { setPalette: "prune" });
    assert.equal(env.root.getAttribute("data-palette"), "prune");
    assert.equal(env.store.get("padocs:palette"), "prune");

    env.document.click("[data-set-layout]", { setLayout: "full" });
    assert.equal(env.root.getAttribute("data-layout"), "full");
    assert.equal(env.store.get("padocs:layout"), "full");

    env.setDarkMode(true);
    assert.equal(env.root.getAttribute("data-theme"), "dark");

    env.document.click("[data-set-theme]", { setTheme: "light" });
    assert.equal(env.root.getAttribute("data-theme"), "light");
    assert.equal(env.root.getAttribute("data-theme-source"), "user");
  });

  test("still applies attributes and handles clicks when localStorage throws", () => {
    const env = runAppJs({ storageThrows: "set" });
    assert.equal(env.root.getAttribute("data-theme"), "light");
    assert.equal(env.root.getAttribute("data-palette"), "braun");
    assert.equal(env.root.getAttribute("data-layout"), "sheet");

    env.document.click("[data-set-theme]", { setTheme: "dark" });
    env.document.click("[data-set-palette]", { setPalette: "prune" });
    env.document.click("[data-set-layout]", { setLayout: "full" });

    assert.equal(env.root.getAttribute("data-theme"), "dark");
    assert.equal(env.root.getAttribute("data-palette"), "prune");
    assert.equal(env.root.getAttribute("data-layout"), "full");

    const blocked = runAppJs({ storageThrows: true });
    assert.equal(blocked.root.getAttribute("data-palette"), "braun");
    assert.equal(blocked.root.getAttribute("data-layout"), "sheet");
  });
});
