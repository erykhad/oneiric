//! A pasted image on its way to the daemon: as a kind Claude takes, and no
//! larger than the daemon keeps.

use std::io::Cursor;

use image::ImageFormat;

/// The most bytes the daemon keeps of an image (its `save_image`).
const MAX_IMAGE: usize = 10 * 1024 * 1024;

/// `bytes`, an image of `media_type`, as they are sent: Windows gives a
/// screenshot some programs copy as a bitmap, which becomes a PNG. Or why
/// they cannot be.
pub(crate) fn ready(media_type: String, bytes: Vec<u8>) -> Result<(String, Vec<u8>), String> {
    let (media_type, bytes) = if media_type == "image/bmp" {
        let image = image::load_from_memory_with_format(&bytes, ImageFormat::Bmp)
            .map_err(|err| format!("the bitmap could not be read: {err}"))?;
        let mut png = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .map_err(|err| format!("the bitmap could not be made a PNG: {err}"))?;
        ("image/png".to_owned(), png)
    } else {
        (media_type, bytes)
    };
    if bytes.len() > MAX_IMAGE {
        return Err("it is larger than 10 MB".to_owned());
    }
    Ok((media_type, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bitmap_becomes_a_png_and_one_too_large_is_refused_here() {
        let mut bitmap = Vec::new();
        image::RgbImage::new(4, 3)
            .write_to(&mut Cursor::new(&mut bitmap), ImageFormat::Bmp)
            .unwrap();
        let (media_type, png) = ready("image/bmp".into(), bitmap).unwrap();
        assert_eq!(media_type, "image/png");
        assert_eq!(image::guess_format(&png).unwrap(), ImageFormat::Png);

        let kept = ready("image/jpeg".into(), vec![1; 8]).unwrap();
        assert_eq!(kept, ("image/jpeg".to_owned(), vec![1; 8]));
        let large = ready("image/png".into(), vec![0; MAX_IMAGE + 1]);
        assert!(large.unwrap_err().contains("10 MB"));
        assert!(ready("image/bmp".into(), vec![0; 8]).is_err());
    }
}
