# padocs-rs

Réécriture complète de [Padocs](https://github.com/l-vincent-l/padocs) en **Rust** avec [**Topcoat**](https://github.com/tokio-rs/topcoat), **Yrs** (CRDT), **SQLite + FTS5**, et **zéro framework JavaScript** (pas de React, pas de Mantine, pas de npm, pas de bundler JS).

## Architecture

- **Un seul binaire Rust + un fichier SQLite** (`./data/padocs.db` en mode WAL + FTS5, configurable via `PADOCS_DATA_DIR`).
- **Topcoat (`0.12.1`)** pour tout le rendu serveur et la réactivité UI :
  - Routage modulaire (`module_router!()`, `module_param!`, `path_param!`, `#[page]`, `#[route]`, `#[layout]`, `#[layer]`).
  - Réactivité navigateur sans WASM ni framework JS via `signal`, `$(...)`, `#[shard]` (recherche live, filtres, tags, partage, historique) et `#[procedure]`.
  - Sessions sécurisées (`topcoat::session` + `CookieLayer`), i18n Fluent **FR / EN** (`l10n-fluent`), Tailwind CSS compilé sans Node (`build.rs`), WebSockets natifs (`WebSocketUpgrade`).
- **Collaboration temps réel (`src/collab.rs`)** :
  - `CollabHub` / `DocRoom` adossés à **`yrs`** (port Rust officiel de Yjs).
  - Synchronisation WebSocket (`/ws/documents/{id}` et `/ws/public/{token}`), présence / curseurs distants, révocation d'accès immédiate, persistance incrémentale toutes les ~1 s, compaction & historique par paliers (minute / heure / jour / semaine), suppression automatique des documents vides sans titre après 5 s.
- **Zéro framework JS (`src/assets/editor.js` & `src/assets/app.js`)** :
  - Éditeur de blocs texte riche en ES vanilla (~500 lignes, zéro dépendance npm) : titres H1-H3, listes à puces/numérotées/cases à cocher, citations, blocs de code, séparateurs, images collées/glissées (nettoyées des métadonnées EXIF côté serveur), raccourcis Markdown (`# `, `- `, `[] `, `> `, `` ``` ``, `---`), menu slash `/`, barre de formatage flottante, mode hors-ligne IndexedDB et indicateur de synchronisation.
  - Palette visuelle fidèle à Padocs : **Atelier Braun** & **Atelier Prune**, mode clair/sombre/système, mise en page feuille encadrée / pleine largeur, polices auto-hébergées (*IBM Plex Sans*, *DM Mono*, *Silkscreen*).
- **Recherche plein texte (`src/domain/search.rs`)** :
  - SQLite FTS5 avec stemmer Snowball français (`rust-stemmers`) + suppression des accents, expressions exactes `"..."`, exclusions `-mot`, complétion de préfixe et extraits surlignés.
- **Import & Export côté serveur** :
  - Export **PDF** (via `typst` CLI s'il est installé, sinon générateur PDF 1.4 pur Rust intégré), **Word (`.docx`)**, **Markdown (`.md`)** et **Typst (`.typ`)**.
  - Import de fichiers `.md` / `.html` / `.txt` et d'archives `.zip` (Obsidian, Logseq, Notion : frontmatter YAML / propriétés Logseq, tags, arborescence, images et liens `[[Wiki]]`).

## Lancer le projet

Aucune installation Node.js n'est requise.

```sh
cargo run
```

Ou avec le CLI Topcoat (rechargement à chaud) :

```sh
cargo install topcoat-cli
topcoat dev
```

Puis ouvrez [http://127.0.0.1:3000](http://127.0.0.1:3000) et créez un compte.
En développement local, les courriels (liens magiques, confirmations, réinitialisations de mot de passe) sont consultables sur [http://127.0.0.1:3000/dev/mailbox](http://127.0.0.1:3000/dev/mailbox).

### Variables d'environnement

- `HOST` (défaut : `127.0.0.1`)
- `PORT` (défaut : `3000`)
- `PADOCS_DATA_DIR` (défaut : `./data`)

## Tests

```sh
cargo test
```
