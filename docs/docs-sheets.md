# Docs & Sheets (⌘⇧F, `hub_docs`)

Root rules: [../CLAUDE.md](../CLAUDE.md). Two shared tools live at `utils.dreamvps.com`: **Docs**
(markdown) and **Sheets** (tables). Each page is a secret URL, the URL is its only credential, and a
lost one cannot be recovered. Before this, agents published Artifacts instead and the links got lost
in chat. Now every agent knows the two services, and each project keeps its own list of pages.

## Decisions (settled with the user, 2026-12)

- Agents use Docs/Sheets **instead of Artifacts**. Artifacts stay for when the user asks, or for a
  visual/interactive page. Files that belong to the repo stay in the repo.
- **On for everyone, no switch.** So other users' agents write to this server too; release notes for
  the version that ships it must say so.
- **Only the user removes a page**, and removing hides it (restorable) and leaves the page online.
  **Delete for good** is offered only in the Removed list: it deletes the page on the service, for
  everyone. Agents get neither (`hub_docs` has no remove or delete).
- A click opens the live page **inside the panel**. On the phone it opens in the phone's browser.
- Every turn carries the newest pages' **names, never links**.

## The service, as measured (HTTP API only)

- `POST https://{docs,sheets}.dreamvps.com/new` `{"name","text"?}` → `{ok,name,secret,url,…}`. Pages
  are `/d/<secret>` and `/s/<secret>`.
- Names: `GET /d/<s>/doc` → `name`; `GET /s/<s>/rows` → `sheet`. `curl <page url>` prints a guide for
  agents, which is why `hub_docs create` only points there.
- No header blocks framing, and live updates work in the frame.
- **Delete:** `DELETE <page url>` with the body `{"forever": true}` → `{ok, deleted:true, name}`; without
  the body it is a 400 and nothing happens. Afterwards every path of the page is a 404, and a page still
  open somewhere says it was deleted. Anyone with the link can do it. The service's nightly backups keep
  a deleted page for up to 14 days. `DocStore::delete` forgets the link only when the service says
  `deleted: true` or 404/410; anything else is an error and the entry stays.
- The service is its own repo on its own machine; the user must OK any change there.

## The pieces

| Where | What |
| --- | --- |
| `mulpex-core/src/doclink.rs` | The one strict URL parser (hook and app), and the hook's side of the files below. Only the two hosts, only `/d/` or `/s/`; suffixes like `/text` are cut |
| `src-tauri/src/docs.rs` | `DocStore`, one per project: `<home>/docs/<project key>.json`, 0600. HTTP via `ureq`, always on its own thread, never under the workspace lock |
| `mcp.rs` `hub_docs` | `list` / `create` / `add`, forwarded to the app like `hub_board`; the app's thread writes `.done` when the request ends |
| `rules.rs` | The "DOCS AND SHEETS" paragraph, the same for every agent kind |
| `webdialogs.rs` | macOS `alert`/`confirm`/`prompt` for pages in the window |
| `lib/docs.ts`, `DocsTab.svelte` | The panel tab |
| `remote/src/Docs.svelte` | The phone's list ([remote-control.md](remote-control.md)) |

## How a page gets on the list

1. `hub_docs create` or `add`.
2. **Caught by the hook**, written to `doclinks/` in the scratch dir and picked up by the poll loop:
   links in a `Bash` command or `WebFetch` url, and in the *output* only when the command called
   `/new`; and links in the user's own prompts. Other output is ignored, so a `grep` cannot fill the
   list.
3. The panel: + Doc, + Sheet, or a pasted link.

A new link is checked with the service first. "Not there" is refused; "can't reach the service" is
listed without a name for the user and the hook (losing a link is worse), and `refresh` names it or
drops it later. `hub_docs add` gets the error instead. **A removed page is never brought back by an
agent or the hook**, only by the user (Restore, or pasting its link).

A store file that can't be read, or that belongs to another directory, is renamed to `.bak`, never
overwritten.

`docs_on` in the scratch dir holds the ten latest names; the hook adds them to the turn before the
peer list ([hub.md](hub.md), the 9,500-character budget).

## The page in the panel

- **An iframe reloads when it is unmounted or moved in the DOM**, and an unsaved edit goes with it.
  So `DocsTab` is always mounted (hidden, not removed), open pages stay in open order, and at most
  four are kept (the least recently used goes).
- Drawn at 80% (`width/height: 125%`, `scale(.8)`): at the panel's default width the doc page's Save
  button was cut off.
- Sandboxed: scripts, same-origin, forms, modals, popups; **no top navigation**. Tauri refuses app
  commands from a remote origin, and the frame sees no Tauri API (checked).
- Links in a page open in the browser: the main window is built in code (`lib.rs::build_window`) for
  its `on_new_window`, which passes on http/https and always denies the window itself.
- **The frame can't leave its page** (`docs::navigation`, from the window's `on_navigation`, which is
  asked for every frame). It has no history buttons and stays open behind Back, so a page that went to
  the utils site stayed there. Only the app itself and a page's bare link load; the page's "← utils"
  link acts as Back (`docs-back`); anything else ("agent guide", "raw JSON") opens in the browser.
- **macOS dialogs.** wry 0.55.1's UI delegate has none of WebKit's three dialog methods, so
  `confirm()` was always false and `prompt()` null: delete row and rename did nothing.
  `webdialogs.rs` adds them to the delegate's class at startup and sets the delegate again, because
  WebKit asks what it implements only then. If the class changes, it logs and carries on. WebKitGTK
  draws its own.

## Testing

Debug builds only: `MULPEX_DOCS_TEST_BASE` points the *store's* requests at a stand-in server, and
`MULPEX_TEST_DIALOGS` answers the dialogs without a sheet. Delete any test page you make on
the live service.

## Known limits

- On Linux, shortcuts don't work while the cursor is inside the open page: there is no native menu,
  and the keydown goes to the frame. Click outside first.
