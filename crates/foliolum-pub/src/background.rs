//! Page backgrounds: the drawing object a page record names (key 0x0a) instead of listing it with
//! its other objects. A solid or gradient fill becomes a rectangle over the page, a picture fill one
//! picture, and a texture one picture of its tiles.
use crate::{Builder, PubError, Result, escher};
use designcraft_doc::{Asset, AssetId, Content, Fill, Graphic, Item, ItemId, Shape, SpreadRef};
use designcraft_geom::{Affine, Rect, shapes};
use std::collections::HashMap;
use std::fmt::Write;

/// Fill types (MS-ODRAW fillType) that paint a blip.
const TEXTURE: u32 = 2;
const PICTURE: u32 = 3;
/// Tiles in one texture background; a smaller tile is drawn larger instead.
const MAX_TILES: f64 = 2_000.0;

impl Builder<'_> {
    /// Masters' backgrounds, then pages', each under the objects listed on it.
    pub(crate) fn backgrounds(&mut self) -> Result<()> {
        let mut wanted: Vec<(SpreadRef, u32)> = Vec::new();
        for m in &self.c.masters {
            if let (Some(i), Some(b)) = (self.parents.get(&m.seq), m.background) {
                wanted.push((SpreadRef::Parent(*i), b));
            }
        }
        for (abs, page) in self.c.pages.iter().enumerate() {
            let (Some(b), Some((si, _))) = (page.background, self.doc.page_loc(abs)) else { continue };
            // A page's own items draw over its master's, so this would hide what the master shows.
            if page.applied_master.is_some_and(|a| self.c.masters.iter().any(|m| m.seq == a && !m.shapes.is_empty())) {
                self.warnings.push("A page background was not imported: it would cover the master page's objects.".into());
                continue;
            }
            wanted.push((SpreadRef::Doc(si), b));
        }
        let dr = self.dr;
        // One picture per blip and fill type, however many pages use it: a texture's holds a copy
        // of the picture, and a file can list thousands of pages.
        let mut made = HashMap::new();
        for (r, seq) in wanted {
            if let Some(sh) = dr.shapes.iter().find(|s| s.seq == Some(seq)) {
                self.background(sh, r, &mut made)?;
            }
        }
        Ok(())
    }

    fn background(&mut self, sh: &escher::EShape, r: SpreadRef, made: &mut Made) -> Result<()> {
        // fFilled with its "use" bit, as in `fill`.
        if sh.prop(0x01bf).is_some_and(|v| v & 0x0010_0000 != 0 && v & 0x10 == 0) {
            return Ok(());
        }
        let (w, h) = (f64::from(self.c.width_emu) / 2.0, f64::from(self.c.height_emu) / 2.0);
        let rect = self.rect(escher::Emu { l: -w, t: -h, r: w, b: h }, r, 0.0);
        let mut item = Item::new(ItemId(self.doc.alloc()), self.layer, Shape::Rectangle, shapes::rectangle(rect));
        item.stroke = designcraft_doc::Stroke::none();
        let kind = sh.prop(0x0180).unwrap_or(0);
        let blip = sh.prop(0x0186).filter(|p| *p > 0 && matches!(kind, TEXTURE | PICTURE));
        match blip {
            Some(pib) => {
                let tiled = kind == TEXTURE;
                let picture = *made.entry((pib, tiled)).or_insert_with(|| self.background_asset(pib, rect, tiled));
                let Some(content) = picture.map(|(asset, px)| picture_over(asset, px, rect)) else { return Ok(()) };
                item.content = content;
                item.fill = Fill::none();
            }
            None => {
                item.fill = self.fill(sh, false);
                if item.fill == Fill::none() {
                    return Ok(());
                }
            }
        }
        self.doc.insert_item(r, item, None).map(|_| ()).map_err(|e| PubError::Malformed(e.to_string()))
    }

    /// The picture to lay over `rect` and its size in pixels: the blip itself, or for a texture,
    /// an SVG of it repeated at its own size.
    fn background_asset(&mut self, pib: u32, rect: Rect, tiled: bool) -> Option<(AssetId, (u32, u32))> {
        let asset = self.picture_asset(pib)?;
        let tile = self.doc.assets.get(&asset)?;
        let px = tile.pixels?;
        if !tiled {
            return Some((asset, px));
        }
        let svg = tiles(&tile.mime, tile.data.embedded_bytes()?, px, (rect.width(), rect.height()));
        let px = ((rect.width() * 4.0).round().clamp(1.0, 100_000.0) as u32, (rect.height() * 4.0).round().clamp(1.0, 100_000.0) as u32);
        let id = AssetId(self.doc.alloc());
        let asset = self.doc.add_asset(Asset {
            id,
            name: "background-texture.svg".into(),
            mime: "image/svg+xml".into(),
            data: designcraft_doc::AssetData::embedded(svg.into_bytes()),
            pixels: Some(px),
            ..Default::default()
        });
        Some((asset, px))
    }
}

/// The background pictures made so far, by blip and whether it is tiled.
type Made = HashMap<(u32, bool), Option<(AssetId, (u32, u32))>>;

/// `asset` (`px` pixels) stretched over `rect`.
fn picture_over(asset: AssetId, px: (u32, u32), rect: Rect) -> Content {
    let size = (f64::from(px.0.max(1)), f64::from(px.1.max(1)));
    Content::Graphic(Graphic {
        layer_options: None,
        asset,
        size,
        xf: Affine::translate((rect.x0, rect.y0)) * Affine::scale_non_uniform(rect.width() / size.0, rect.height() / size.1),
        clip: None,
        auto_fit: Default::default(),
        fit_align: 4,
        crop: [0.0; 4],
        wrap: Default::default(),
        fill: Fill::none(),
    })
}

/// An SVG of `area` points covered with the picture, its pixels at 96 to the inch.
fn tiles(mime: &str, data: &[u8], px: (u32, u32), area: (f64, f64)) -> String {
    let (mut tw, mut th) = (f64::from(px.0.max(1)) * 0.75, f64::from(px.1.max(1)) * 0.75);
    let over = (area.0 / tw).ceil() * (area.1 / th).ceil() / MAX_TILES;
    if over > 1.0 {
        (tw, th) = (tw * over.sqrt(), th * over.sqrt());
    }
    let mut s = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" viewBox=\"0 0 {} {}\"><defs>\
         <image id=\"t\" width=\"{tw}\" height=\"{th}\" preserveAspectRatio=\"none\" xlink:href=\"data:{mime};base64,{}\"/></defs>",
        area.0,
        area.1,
        base64(data)
    );
    let mut y = 0.0;
    while y < area.1 {
        let mut x = 0.0;
        while x < area.0 {
            let _ = write!(s, "<use xlink:href=\"#t\" x=\"{x}\" y=\"{y}\"/>");
            x += tw;
        }
        y += th;
    }
    s.push_str("</svg>\n");
    s
}

fn base64(data: &[u8]) -> String {
    const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            let c = if i <= chunk.len() { SET.get((n >> (18 - 6 * i)) as usize & 63).copied() } else { None };
            out.push(char::from(c.unwrap_or(b'=')));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{contents, escher, quill};
    use designcraft_doc::Content;

    /// A GIF header, which is all the importer reads of a picture.
    fn gif(w: u16, h: u16) -> Vec<u8> {
        [b"GIF89a".as_slice(), &w.to_le_bytes(), &h.to_le_bytes(), &[0, 0, 0]].concat()
    }

    fn contents(background: u32) -> contents::Contents {
        let page = contents::PageInfo { background: Some(background), ..Default::default() };
        contents::Contents { width_emu: 612 * 12_700, height_emu: 792 * 12_700, pages: vec![page], ..Default::default() }
    }

    fn drawing(props: &[(u16, u32)]) -> escher::Drawing {
        let shape = escher::EShape { kind: 1, seq: Some(9), props: props.iter().copied().collect(), ..Default::default() };
        let mut dr = escher::Drawing { shapes: vec![shape], ..Default::default() };
        dr.pictures.insert(1, escher::Picture { kind: 0xF01E, data: gif(128, 128) });
        dr
    }

    /// The items on page 1 after importing a page whose background has these properties.
    fn placed(seq: u32, props: &[(u16, u32)]) -> (Vec<designcraft_doc::Item>, designcraft_doc::Document) {
        let (c, q, dr) = (contents(seq), quill::Quill::default(), drawing(props));
        let mut b = Builder::new(&c, &q, &dr).unwrap();
        b.build().unwrap();
        (b.doc.spreads[0].items.iter().map(|i| (**i).clone()).collect(), b.doc.clone())
    }

    fn covers_the_page(item: &designcraft_doc::Item, doc: &designcraft_doc::Document) -> bool {
        let page = doc.spreads[0].pages[0].x;
        let r = item.bounds();
        (r.x0 - page).abs() < 0.1 && r.y0.abs() < 0.1 && (r.width() - 612.0).abs() < 0.1 && (r.height() - 792.0).abs() < 0.1
    }

    #[test]
    fn base64_pads_to_four() {
        assert_eq!([base64(b""), base64(b"f"), base64(b"fo"), base64(b"foo")], ["", "Zg==", "Zm8=", "Zm9v"]);
    }

    #[test]
    fn a_solid_background_fills_the_page() {
        let (items, doc) = placed(9, &[(0x0181, 0x0000_00ff), (0x01bf, 0x0010_0010)]);
        assert_eq!(items.len(), 1);
        assert!(covers_the_page(&items[0], &doc));
        assert_eq!(items[0].fill.swatch, "R=255 G=0 B=0");
    }

    #[test]
    fn pages_sharing_a_texture_share_one_picture() {
        let (mut c, q) = (contents(9), quill::Quill::default());
        c.pages = vec![c.pages[0].clone(); 3];
        let dr = drawing(&[(0x0180, 2), (0x0186, 1), (0x01bf, 0x0010_0010)]);
        let mut b = Builder::new(&c, &q, &dr).unwrap();
        b.build().unwrap();
        let mut used = std::collections::BTreeSet::new();
        for item in b.doc.spreads.iter().flat_map(|s| &s.items) {
            let Content::Graphic(g) = &item.content else { panic!("a picture") };
            used.insert(g.asset);
        }
        assert_eq!(b.doc.spreads.iter().map(|s| s.items.len()).sum::<usize>(), 3);
        assert_eq!(used.len(), 1);
    }

    #[test]
    fn a_fill_in_a_system_colour_is_white_not_black() {
        let (items, _) = placed(9, &[(0x0181, 0x1000_0011), (0x01bf, 0x0010_0010)]);
        assert_eq!(items[0].fill.swatch, "R=255 G=255 B=255");
    }

    #[test]
    fn a_texture_background_is_one_picture_of_its_tiles() {
        let (items, doc) = placed(9, &[(0x0180, 2), (0x0186, 1), (0x01bf, 0x0010_0010)]);
        assert_eq!(items.len(), 1);
        assert!(covers_the_page(&items[0], &doc));
        let Content::Graphic(g) = &items[0].content else { panic!("a picture") };
        let asset = &doc.assets[&g.asset];
        assert_eq!(asset.mime, "image/svg+xml");
        let svg = std::str::from_utf8(asset.data.embedded_bytes().unwrap()).unwrap();
        // 128 px at 96 to the inch is 96 pt: 7 across, 9 down.
        assert_eq!(svg.matches("<use").count(), 7 * 9);
        assert!(designcraft_images::svg_tree(svg.as_bytes()).is_some());
    }

    #[test]
    fn a_picture_background_is_stretched_over_the_page() {
        let (items, doc) = placed(9, &[(0x0180, 3), (0x0186, 1), (0x01bf, 0x0010_0010)]);
        let Content::Graphic(g) = &items[0].content else { panic!("a picture") };
        assert_eq!(doc.assets[&g.asset].mime, "image/gif");
        assert!(covers_the_page(&items[0], &doc));
    }

    #[test]
    fn no_fill_or_no_drawing_leaves_the_page_bare() {
        assert!(placed(9, &[(0x0181, 0x0000_00ff), (0x01bf, 0x0010_0000)]).0.is_empty());
        assert!(placed(8, &[(0x0181, 0x0000_00ff), (0x01bf, 0x0010_0010)]).0.is_empty());
    }
}
