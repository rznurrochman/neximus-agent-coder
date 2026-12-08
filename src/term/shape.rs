//! Ligatures of the terminal font: a run of ASCII text with the characters ligatures are made of (`->`, `=>`, `!=`,
//! `===`…) is shaped with the font's OpenType tables (rustybuzz, HarfBuzz's port); when shaping changed a glyph,
//! the view draws the shaped glyphs (Rdraw_glyphs), each on its own cell. Everything else is drawn as text, so the
//! fallback fonts (symbols, emoji) keep working.
use std::cell::RefCell;
use std::collections::HashMap;

thread_local! {
    /// font file -> its face (the file's bytes are kept for the life of the app), None when it cannot be read
    static FACES: RefCell<HashMap<String, Option<&'static rustybuzz::Face<'static>>>> = RefCell::new(HashMap::new());
}

fn face(path: &str) -> Option<&'static rustybuzz::Face<'static>> {
    FACES.with(|f| {
        *f.borrow_mut().entry(path.to_string()).or_insert_with(|| {
            let data: &'static [u8] = Box::leak(crate::os::fs::read(path).ok()?.into_boxed_slice());
            let face = rustybuzz::Face::from_slice(data, 0)?;
            Some(Box::leak(Box::new(face)))
        })
    })
}

/// The characters a ligature of a programming font starts or ends with.
fn may_ligate(text: &str) -> bool {
    let mut prev = ' ';
    for c in text.chars() {
        if "-=<>!|&*/:.+~#?_%$@^;\\[]{}".contains(c) && "-=<>!|&*/:.+~#?_%$@^;\\[]{}w".contains(prev) {
            return true;
        }
        prev = c;
    }
    text.contains("www") || text.contains("0x")
}

/// The glyphs of `text` shaped with the font file at `path`: (glyph index, cell of the glyph, x offset in units of
/// the em), or None when shaping changes nothing (the text is drawn as text then).
pub fn shape(path: &str, text: &str) -> Option<(Vec<i32>, Vec<(usize, f32)>)> {
    if !text.is_ascii() || text.len() < 2 || !may_ligate(text) {
        return None;
    }
    let face = face(path)?;
    let mut buffer = rustybuzz::UnicodeBuffer::new();
    buffer.push_str(text);
    let shaped = rustybuzz::shape(face, &[], buffer);
    let infos = shaped.glyph_infos();
    let positions = shaped.glyph_positions();
    let upem = face.units_per_em() as f32;
    let mut changed = false;
    let mut glyphs = Vec::with_capacity(infos.len());
    let mut places = Vec::with_capacity(infos.len());
    for (info, pos) in infos.iter().zip(positions) {
        let cluster = info.cluster as usize;
        let plain = text.as_bytes().get(cluster).and_then(|b| face.glyph_index(*b as char)).map(|g| g.0 as u32).unwrap_or(0);
        if plain != info.glyph_id {
            changed = true;
        }
        glyphs.push(info.glyph_id as i32);
        places.push((cluster, pos.x_offset as f32 / upem));
    }
    changed.then_some((glyphs, places))
}

#[cfg(test)]
mod tests {
    #[test]
    fn ligatures_of_the_bundled_font() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/ui/fonts/JetBrainsMono-Regular.ttf");
        let (glyphs, places) = super::shape(path, "a -> b").expect("-> is a ligature of JetBrains Mono");
        assert_eq!(glyphs.len(), 6);
        assert_eq!(places.iter().map(|p| p.0).collect::<Vec<_>>(), vec![0, 1, 2, 3, 4, 5]);
        assert!(super::shape(path, "plain text").is_none());
        assert!(super::shape(path, "héllo -> x").is_none(), "not ASCII: drawn as text");
    }
}
