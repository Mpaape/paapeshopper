//! A photo as it is kept: turned upright, no larger than a store shows, and
//! written again, so that nothing the camera had put in the file is left. A
//! telephone puts there where the photo was taken.

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageDecoder, ImageReader};
use shopper_domain::ErrorCode;

use crate::error::EngineError;

/// The largest file taken.
pub const MAX_PHOTO_BYTES: usize = 15 * 1024 * 1024;
const MAX_SIDE: u32 = 1600;
const QUALITY: u8 = 86;
/// 50 megapixels of three bytes: as much as the camera of a telephone takes.
const MAX_DECODED_BYTES: u64 = 153_000_000;

#[derive(Debug)]
pub struct Photo {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

fn unreadable<E>(_: E) -> EngineError {
    EngineError::coded(
        ErrorCode::InvalidRequest,
        "the photo could not be read: send a JPEG or a PNG",
    )
}

pub fn clean(file: &[u8]) -> Result<Photo, EngineError> {
    if file.len() > MAX_PHOTO_BYTES {
        return Err(EngineError::coded(
            ErrorCode::PayloadTooLarge,
            "a photo has at most 15 MB",
        ));
    }
    let mut decoder = ImageReader::new(Cursor::new(file))
        .with_guessed_format()
        .map_err(unreadable)?
        .into_decoder()
        .map_err(unreadable)?;
    if decoder.total_bytes() > MAX_DECODED_BYTES {
        return Err(EngineError::coded(
            ErrorCode::PayloadTooLarge,
            "a photo has at most 50 megapixels",
        ));
    }
    let turned = decoder.orientation().map_err(unreadable)?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(unreadable)?;
    if picture.width().max(picture.height()) > MAX_SIDE {
        picture = picture.thumbnail(MAX_SIDE, MAX_SIDE);
    }
    picture.apply_orientation(turned);
    let picture = picture.into_rgb8();
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, QUALITY)
        .encode_image(&picture)
        .map_err(|error| EngineError::coded(ErrorCode::InternalError, error.to_string()))?;
    Ok(Photo {
        width: picture.width(),
        height: picture.height(),
        jpeg,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A JPEG of 40 by 20 whose camera wrote where it was and that it was held
    /// sideways (orientation 6).
    fn from_a_telephone() -> Vec<u8> {
        let mut plain = Vec::new();
        JpegEncoder::new(&mut plain)
            .encode_image(&image::RgbImage::new(40, 20))
            .unwrap();
        let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08".to_vec();
        exif.extend(2u16.to_be_bytes());
        // Orientation, one short: 6.
        exif.extend(b"\x01\x12\0\x03\0\0\0\x01\0\x06\0\0");
        // The model of the camera, where a place is as easily written.
        exif.extend(b"\x01\x10\0\x02\0\0\0\x0a\0\0\0\x26");
        exif.extend(0u32.to_be_bytes());
        exif.extend(b"PLACE-123\0");
        let mut file = plain[..2].to_vec();
        file.extend(b"\xff\xe1");
        file.extend((exif.len() as u16 + 2).to_be_bytes());
        file.extend(exif);
        file.extend(&plain[2..]);
        file
    }

    #[test]
    fn what_the_camera_wrote_is_left_out_and_the_photo_stands_upright() {
        let file = from_a_telephone();
        let place = |bytes: &[u8]| bytes.windows(9).any(|part| part == b"PLACE-123");
        assert!(place(&file));
        let photo = clean(&file).unwrap();
        assert!(!place(&photo.jpeg));
        assert!(!photo.jpeg.windows(4).any(|part| part == b"Exif"));
        assert_eq!((photo.width, photo.height), (20, 40));
    }

    #[test]
    fn a_large_photo_is_made_smaller_and_another_file_is_refused() {
        let mut png = Cursor::new(Vec::new());
        image::GrayImage::new(3200, 800)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let photo = clean(png.get_ref()).unwrap();
        assert_eq!((photo.width, photo.height), (1600, 400));
        assert!(clean(b"%PDF-1.7").is_err());
        assert_eq!(
            clean(&vec![0; MAX_PHOTO_BYTES + 1]).unwrap_err().code(),
            ErrorCode::PayloadTooLarge
        );
    }
}
