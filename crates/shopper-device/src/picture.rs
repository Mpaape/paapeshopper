//! The small picture of an offer, cut from the picture of the screen.

use base64::Engine as _;
use image::codecs::jpeg::JpegEncoder;
use image::{imageops::FilterType, DynamicImage, GenericImageView};
use shopper_domain::devices::MAX_PICTURE_BYTES;

use crate::screen::Rect;

const SIDE: u32 = 280;
const QUALITY: u8 = 72;

/// Before a picture comes, its place has one plain colour.
fn is_blank(cut: &DynamicImage) -> bool {
    let small = cut.resize_exact(48, 48, FilterType::Triangle).to_luma8();
    // The corners have badges and buttons of the application.
    let mut middle: Vec<u8> = (10..38)
        .flat_map(|y| (8..40).map(move |x| (x, y)))
        .map(|(x, y)| small.get_pixel(x, y).0[0])
        .collect();
    middle.sort_unstable();
    let usual = middle[middle.len() / 2];
    let different = middle.iter().filter(|v| v.abs_diff(usual) > 10).count();
    different * 100 < middle.len()
}

/// Whether the middle of the screen shows more than a page being loaded.
pub fn has_content(screen: &DynamicImage) -> bool {
    let (width, height) = screen.dimensions();
    let middle = screen.crop_imm(0, height * 3 / 10, width, height / 2);
    let small = middle
        .resize_exact(60, 60, FilterType::Triangle)
        .to_luma8()
        .into_raw();
    let mut sorted = small.clone();
    sorted.sort_unstable();
    let usual = sorted[sorted.len() / 2];
    let different = small.iter().filter(|v| v.abs_diff(usual) > 16).count();
    different * 20 > small.len()
}

/// Cuts and shrinks a picture. `None` while it has not come yet.
pub fn cut(screen: &DynamicImage, rect: Rect) -> Option<Vec<u8>> {
    let side = |n: i32| u32::try_from(n).ok();
    let (x, y) = (side(rect.left)?, side(rect.top)?);
    let (width, height) = (side(rect.width())?, side(rect.height())?);
    let (whole_width, whole_height) = screen.dimensions();
    if width < 40 || height < 40 || x + width > whole_width || y + height > whole_height {
        return None;
    }
    let cut = screen.crop_imm(x, y, width, height);
    if is_blank(&cut) {
        return None;
    }
    let mut jpeg = Vec::new();
    let small = cut.resize(SIDE, SIDE, FilterType::Triangle).to_rgb8();
    JpegEncoder::new_with_quality(&mut jpeg, QUALITY)
        .encode_image(&small)
        .ok()?;
    (jpeg.len() <= MAX_PICTURE_BYTES).then_some(jpeg)
}

pub fn in_text(jpeg: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(jpeg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    #[test]
    fn a_place_still_empty_is_not_a_picture() {
        let mut screen = RgbImage::from_pixel(400, 400, Rgb([245, 245, 245]));
        assert!(!has_content(&screen.clone().into()));
        let rect = Rect {
            left: 50,
            top: 50,
            right: 350,
            bottom: 350,
        };
        assert!(cut(&screen.clone().into(), rect).is_none());
        for x in 150..250 {
            for y in 150..260 {
                screen.put_pixel(x, y, Rgb([40, 20, 90]));
            }
        }
        let jpeg = cut(&screen.clone().into(), rect).unwrap();
        assert!(jpeg.starts_with(&[0xff, 0xd8, 0xff]));
        assert!(has_content(&screen.clone().into()));
        let outside = Rect { right: 450, ..rect };
        assert!(cut(&screen.into(), outside).is_none());
    }
}
