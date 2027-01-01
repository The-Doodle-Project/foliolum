# Foliolum

Foliolum is a page layout app that runs in the browser, for parishes, schools, nonprofits and small
groups. If you have made a bulletin, a newsletter or a flyer in Microsoft Publisher, it should feel
familiar. It builds on the open-source [DesignCraft](https://github.com/storytold/designcraft) engine.

App: https://app.foliolum.app. Site: https://foliolum.app. Guides: https://docs.foliolum.app.

It is early. In particular, opening Publisher (`.pub`) files has not been tested on a large set of
real files, so check a converted publication before you rely on it.

## What it does

- Lays out text, pictures and shapes on a page, and opens Publisher files.
- Starts from parish templates (bulletin, flyer, sign-up sheet, newsletter) that fill in your details.
- Fills text boxes from a table of data, and tightens overflowing text to fit its box.
- With an account: shares templates with your parish, and proofreads a text box.
- Sends a finished document to TDPdf Sign for signature.

## Where your documents are

Documents are opened, edited and exported in your browser, and you save them to your own computer.
They leave it only when you ask: a template you share with your parish (stored by the backend), a text
you ask to proofread (sent to the backend and an AI relay; not stored), or a document you send for
signature (sent to TDPdf Sign).

## What is in this repository

| Path | What |
|---|---|
| `apps/foliolum-web` | the browser app ([README](apps/foliolum-web/README.md)) |
| `apps/foliolum-cli` | command-line tool for Publisher files |
| `crates/` | our own code around the engine: Publisher import, fonts, app shell |
| `fork/` | the pinned DesignCraft commit and our patches to it ([architecture](docs/architecture.md)) |
| `services/foliolum-api` | the backend: accounts' parishes, shared templates, proofreading ([README](services/foliolum-api/README.md)) |
| `deploy/` | images, the server stack, backup, restore and rollback ([README](deploy/README.md)) |

License: MIT OR Apache-2.0, at your option (see LICENSE-MIT, LICENSE-APACHE and NOTICE).
