// The gate's second reader (docs/architecture.md, "The Phase 1 gate"): reads a .pub file with Pubwork's
// patched libmspub WebAssembly reader and prints, as one JSON line, what it found on each page. The
// gate compares that with foliolum-pub's import of the same file.
//
//   node gate/pubwork/oracle.mjs READER_DIR FILE.pub
//
// READER_DIR holds Pubwork's pubreader.mjs, pubreader.wasm and pubmodel.js at the pin in
// gate/fetch-fixtures.sh (MPL-2.0, fetched, never vendored). This script is ours and only calls them.
//
// Output: {"ok":true,"partial":bool,"pages":[PAGE...],"masters":[PAGE...]} or {"ok":false,"error":"..."}
//   PAGE = {"w":pt,"h":pt,"text":n,"image":n,"shape":n,"table":n,"stories":["..."]}
// Counts are leaf items (group members, not groups), with libmspub's ways of drawing some things
// brought in line with foliolum-pub's (see below). "stories" is the text on the
// page, one entry per story (libmspub gives each box of a linked story the whole story, so a story is
// listed once per page) and per table cell, whitespace collapsed, sorted.
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';
import { join, resolve } from 'node:path';
import { summarize } from './summarize.mjs';

const [dir, file] = process.argv.slice(2);
if (!dir || !file) {
  console.error('usage: node oracle.mjs READER_DIR FILE.pub');
  process.exit(1);
}
const out = (o) => process.stdout.write(JSON.stringify(o) + '\n');

const norm = (s) => s.replace(/\s+/g, ' ').trim();
const parasText = (paras) => paras.map((pa) => pa.runs.map((r) => r.text).join('')).join('\n');

try {
  const root = resolve(dir);
  const { buildDocument } = await import(pathToFileURL(join(root, 'pubmodel.js')).href);
  // The reader is an Emscripten module built for browsers and CommonJS Node; under ES modules it still
  // looks for these two globals. It is given the .wasm bytes, so it reads no files itself.
  globalThis.__dirname = root;
  globalThis.require = createRequire(join(root, 'pubreader.mjs'));
  const create = (await import(pathToFileURL(join(root, 'pubreader.mjs')).href)).default;
  const wasmBinary = readFileSync(join(root, 'pubreader.wasm'));
  const M = await create({ wasmBinary, print() {}, printErr() {} });
  const bytes = new Uint8Array(readFileSync(file));
  const p = M._malloc(bytes.length);
  M.HEAPU8.set(bytes, p);
  let rc;
  try { rc = M._pub_convert(p, bytes.length); } finally { M._free(p); }
  if (rc === 1) {
    out({ ok: false, error: 'the reader could not read this file' });
  } else {
    const ops = JSON.parse(M.UTF8ToString(M._pub_result(), M._pub_result_size()));
    const doc = buildDocument(ops, { source: 'pub' });
    out({ ok: true, partial: rc === 2, pages: doc.pages.map(summarize), masters: doc.masters.map(summarize) });
  }
} catch (e) {
  out({ ok: false, error: String(e?.message || e) });
}
