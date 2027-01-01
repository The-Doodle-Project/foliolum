// How the oracle counts what Pubwork's reader found on a page (see oracle.mjs).
//
const norm = (s) => s.replace(/\s+/g, ' ').trim();
const parasText = (paras) => paras.map((pa) => pa.runs.map((r) => r.text).join('')).join('\n');

// Where libmspub draws one thing as two, or calls it something else, count it the way foliolum-pub
// imports it:
// - a text box's fill, or the shape that holds the text, arrives as a separate shape grouped with the
//   box, about or around its bounds; foliolum-pub keeps the fill on the frame, so it is not counted;
// - a filled shape's or a picture's outline arrives as a second, unfilled shape about its bounds (out
//   by up to the line width); it is part of that shape or picture;
// - a picture cropped to a shape arrives as a shape filled with the picture; it is a picture;
// - WordArt arrives as a shape carrying its words; foliolum-pub imports it as text.
const TOL = 1;
const near = (a, b, tol) => Math.abs(a - b) <= tol;
const sameBox = (a, b, tol = TOL) => near(a.x, b.x, tol) && near(a.y, b.y, tol) && near(a.w, b.w, tol) && near(a.h, b.h, tol);
const contains = (a, b) => a.x <= b.x + TOL && a.y <= b.y + TOL && a.x + a.w >= b.x + b.w - TOL && a.y + a.h >= b.y + b.h - TOL;
const filled = (it) => it.fill && it.fill.type !== 'none';
const plainShape = (it) => it.type === 'shape' && !it.wordart;
const isOutline = (it, siblings) => plainShape(it) && !filled(it) && it.stroke
  && siblings.some((o) => o !== it && ((plainShape(o) && filled(o)) || o.type === 'image') && sameBox(o, it, 1.5 + it.stroke.width));
const isBoxFill = (it, siblings) => {
  if (!plainShape(it)) return false;
  const texts = siblings.filter((t) => t.type === 'text');
  if (texts.some((t) => sameBox(t, it))) return true;
  // text in a shape: the group is the shape (and its outline) and one text box inside it
  return texts.length === 1 && siblings.every((o) => o.type === 'text' || plainShape(o)) && contains(it, texts[0]);
};
// - BorderArt's tiles arrive grouped with four white strips the reader paints behind them; the
//   border is one picture in foliolum-pub and the strips are not objects in the publication.
const isStrip = (it) => plainShape(it) && !it.stroke && it.fill?.color === '#ffffff';
const bounds = (all) => {
  const x = Math.min(...all.map((s) => s.x));
  const y = Math.min(...all.map((s) => s.y));
  return { x, y, w: Math.max(...all.map((s) => s.x + s.w)) - x, h: Math.max(...all.map((s) => s.y + s.h)) - y };
};
// Two strips the full width (top and bottom) and two the full height (left and right).
const isFrame = (four) => {
  const b = bounds(four);
  const spans = [['w', 'y'], ['h', 'x']].map(([size, at]) => four.filter((s) => near(s[size], b[size], TOL)).map((s) => s[at]));
  return spans.every((s) => s.length === 2 && !near(s[0], s[1], TOL));
};
const isArtBacking = (it, siblings) => {
  if (!isStrip(it)) return false;
  const strips = siblings.filter(isStrip);
  const tiles = siblings.filter((o) => o.type === 'image').length;
  return strips.length === 4 && tiles >= 8 && isFrame(strips);
};
const kind = (it) => (it.wordart ? 'text' : it.type === 'shape' && it.fill?.type === 'image' ? 'image' : it.type);

export function summarize(page) {
  const s = { w: page.w, h: page.h, text: 0, image: 0, shape: 0, table: 0, stories: [] };
  const seen = new Set();
  const story = (key, t) => {
    if (seen.has(key)) return;
    seen.add(key);
    t = norm(t);
    if (t) s.stories.push(t);
  };
  const walk = (items) => {
    for (const it of items) {
      if (it.items) { walk(it.items); continue; }
      if (isOutline(it, items) || isBoxFill(it, items) || isArtBacking(it, items)) continue;
      if (it.wordart) { s.text += 1; story(it.id, it.wordart.text || ''); continue; }
      const k = kind(it);
      s[k] = (s[k] || 0) + 1;
      if (it.type === 'text') story(it.story != null ? `s${it.story}` : it.id, parasText(it.paras));
      else if (it.type === 'table') for (const row of it.rows) for (const c of row.cells) story(`${it.id}:${s.stories.length}:${row.cells.indexOf(c)}`, parasText(c.paras));
    }
  };
  walk(page.items);
  s.stories.sort();
  return s;
}
