//! The Windows app icon, made from the logo.
//!
//! `assets/brand/app-icon.svg` (the design canvas's app icon: the mark on a
//! dark rounded tile) is the source. [`app_icon_ico`] renders it with resvg
//! at the sizes Windows asks for and packs the PNGs into an `.ico`, which
//! the `brand-icon` binary writes to `assets/brand/oneiric.ico`. That file
//! is committed, because the shipped crates' build scripts compile it into
//! `oneiric.exe` and `oneiric-launcher.exe` and must not depend on this
//! crate. A test here fails when it no longer matches the SVG.

use std::path::{Path, PathBuf};

use resvg::{tiny_skia, usvg};

/// The sizes Windows draws an app icon at (Explorer, the taskbar, Alt+Tab,
/// the Start menu, at 100% to 250% scaling).
pub const SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

/// The icon's source and the file made from it, relative to the
/// repository's top level.
pub const SOURCE: &str = "assets/brand/app-icon.svg";
pub const OUTPUT: &str = "assets/brand/oneiric.ico";

/// The repository's top level.
pub fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `svg` rendered at every size in [`SIZES`], as one `.ico` of PNG images
/// (the form Windows has read since Vista).
pub fn app_icon_ico(svg: &[u8]) -> Result<Vec<u8>, String> {
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default())
        .map_err(|err| format!("reading the SVG: {err}"))?;
    let images = SIZES
        .iter()
        .map(|&size| render_png(&tree, size).map(|png| (size, png)))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ico(&images))
}

fn render_png(tree: &usvg::Tree, size: u32) -> Result<Vec<u8>, String> {
    let mut pixmap = tiny_skia::Pixmap::new(size, size).ok_or("an empty icon size")?;
    let scale = size as f32 / tree.size().width();
    resvg::render(
        tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap
        .encode_png()
        .map_err(|err| format!("encoding the {size}px PNG: {err}"))
}

/// An `.ico` holding `images`, each a square PNG of its size: a 6-byte
/// header, a 16-byte entry per image, then the images.
fn ico(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let count = images.len() as u16;
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // 1: icon
    out.extend_from_slice(&count.to_le_bytes());
    let mut offset = 6 + 16 * u32::from(count);
    for (size, png) in images {
        // 256 is written as 0: the field is one byte.
        let side = u8::try_from(*size).unwrap_or(0);
        out.extend_from_slice(&[side, side, 0, 0]); // width, height, no palette, reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // colour planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(png.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for (_, png) in images {
        out.extend_from_slice(png);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &str) -> Vec<u8> {
        std::fs::read(repository_root().join(path)).unwrap()
    }

    /// The PNGs in an `.ico`, by size.
    fn images(ico: &[u8]) -> Vec<(u32, &[u8])> {
        (0..usize::from(u16::from_le_bytes([ico[4], ico[5]])))
            .map(|index| {
                let entry = &ico[6 + 16 * index..][..16];
                let size = if entry[0] == 0 {
                    256
                } else {
                    u32::from(entry[0])
                };
                let len = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
                let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
                (size, &ico[offset..offset + len])
            })
            .collect()
    }

    /// The committed icon shows what the SVG renders to now; after changing
    /// the SVG, run `cargo run -p oneiric-automation --bin brand-icon`.
    /// Pixels are compared, not bytes: how the PNG encoder compresses
    /// depends on the features a build enables.
    #[test]
    fn the_committed_icon_matches_its_svg() {
        let pixels = |png: &[u8]| image::load_from_memory(png).unwrap().to_rgba8().into_raw();
        let made = app_icon_ico(&read(SOURCE)).unwrap();
        let committed = read(OUTPUT);
        let (made, committed) = (images(&made), images(&committed));
        assert_eq!(made.len(), committed.len(), "{OUTPUT} is stale");
        for ((size, fresh), (committed_size, old)) in made.into_iter().zip(committed) {
            assert_eq!(size, committed_size, "{OUTPUT} is stale");
            assert!(
                pixels(fresh) == pixels(old),
                "{OUTPUT} is stale at {size}px: run `cargo run -p oneiric-automation --bin brand-icon`"
            );
        }
    }

    #[test]
    fn the_icon_holds_every_size_as_a_png() {
        let ico = read(OUTPUT);
        assert_eq!(&ico[..4], [0, 0, 1, 0]);
        assert_eq!(u16::from_le_bytes([ico[4], ico[5]]), SIZES.len() as u16);
        for (index, size) in SIZES.iter().enumerate() {
            let entry = &ico[6 + 16 * index..][..16];
            assert_eq!(u32::from(entry[0]), size % 256, "{size}");
            let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
            assert_eq!(&ico[offset + 1..offset + 4], b"PNG", "{size}");
        }
    }
}
