# padocs-rs

Réécriture de [Padocs](https://github.com/l-vincent-l/padocs) en **Rust** avec [**Topcoat**](https://github.com/tokio-rs/topcoat), **Yrs** (CRDT natif), **SQLite + FTS5**, et [**BlockNoteJS**](https://www.blocknotejs.org) uniquement pour l'éditeur collaboratif (zéro framework JS sur le reste de l'application).

## Architecture

- **Un seul binaire Rust + un fichier SQLite** (`./data/padocs.db` en mode WAL + FTS5, configurable via `PADOCS_DATA_DIR`).
- **Topcoat (`0.12.1`)** pour toute l'interface hors éditeur :
  - Routage modulaire (`module_router!()`, `module_param!`, `path_param!`, `#[page]`, `#[route]`, `#[layout]`, `#[layer]`).
  - Réactivité serveur/client sans WASM ni framework JS via `signal`, `$(...)`, `#[shard]` (recherche live, filtres, tags, partage, historique) et `#[procedure]`.
  - Sessions sécurisées (`topcoat::session` + `CookieLayer`), i18n Fluent **FR / EN** (`l10n-fluent`), Tailwind CSS compilé sans Node (`build.rs`), WebSockets natifs (`WebSocketUpgrade`).
- **Éditeur BlockNoteJS + Yjs natif avec Rust `yrs`** :
  - Bundle isolé dans [editor/](file:///home/vincent/dev/padocs-rs/editor/) (`@blocknote/core`, `@blocknote/react`, `@blocknote/mantine`, `yjs`, `y-prosemirror`, `y-indexeddb`, `y-protocols`) chargé uniquement sur `/documents/{id}` et `/p/{token}`.
  - Synchronisation binaire **Yjs (`y-protocols/sync` + `y-protocols/awareness`)** directe entre BlockNote et `yrs::Doc` sur le serveur Topcoat (`/ws/documents/{id}` et `/ws/public/{token}`), commentaires collaboratifs (`YjsThreadStore`), mode hors-ligne IndexedDB, prévisualisation/restauration d'historique native.
  - Lecture serveur de l'`XmlFragment("document-store")` de BlockNote pour l'indexation FTS5, les extraits, la détection des documents vides et les exports.
- **Recherche plein texte (`src/domain/search.rs`)** :
  - SQLite FTS5 avec stemmer Snowball français (`rust-stemmers`) + suppression des accents, expressions exactes `"..."`, exclusions `-mot`, complétion de préfixe et extraits surlignés.
- **Import & Export côté serveur** :
  - Export **PDF** (via `typst` CLI s'il est installé, sinon générateur PDF 1.4 pur Rust intégré), **Word (`.docx`)**, **Markdown (`.md`)** et **Typst (`.typ`)**.
  - Import de fichiers `.md` / `.html` / `.txt` et d'archives `.zip` (Obsidian, Logseq, Notion : frontmatter YAML / propriétés Logseq, tags, images et liens `[[Wiki]]`).

## Lancer le projet

```sh
cargo run
```

Sur un autre port :

```sh
PORT=8080 cargo run
```

Pour reconstruire le bundle BlockNote après modification de `editor/` :

```sh
npm ci --prefix editor && npm run build --prefix editor
```

## Tests

```sh
cargo test
```
