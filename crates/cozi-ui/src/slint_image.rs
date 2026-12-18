use cozi_core::{Bitmap, BitmapFormat};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageConversionError {
    DimensionOverflow,
    InvalidBufferLength { expected: usize, actual: usize },
    InvalidTargetSize,
}

impl fmt::Display for ImageConversionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DimensionOverflow => f.write_str("image dimensions overflow RGBA byte count"),
            Self::InvalidBufferLength { expected, actual } => {
                write!(
                    f,
                    "invalid RGBA image buffer length: expected {expected}, got {actual}"
                )
            }
            Self::InvalidTargetSize => f.write_str("target image dimensions must be non-zero"),
        }
    }
}

impl std::error::Error for ImageConversionError {}

pub fn bitmap_to_slint_image(bitmap: &Bitmap) -> Result<Image, ImageConversionError> {
    bitmap_to_slint_image_sized(bitmap, None)
}

pub fn bitmap_to_slint_image_sized(
    bitmap: &Bitmap,
    target_size: Option<(u32, u32)>,
) -> Result<Image, ImageConversionError> {
    let expected = (bitmap.width as usize)
        .checked_mul(bitmap.height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(ImageConversionError::DimensionOverflow)?;
    if bitmap.bytes.len() != expected {
        return Err(ImageConversionError::InvalidBufferLength {
            expected,
            actual: bitmap.bytes.len(),
        });
    }

    if target_size.is_some_and(|(width, height)| width == 0 || height == 0) {
        return Err(ImageConversionError::InvalidTargetSize);
    }

    let needs_resize =
        target_size.is_some_and(|(width, height)| bitmap.width > width || bitmap.height > height);
    if !needs_resize {
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(bitmap.width, bitmap.height);
        let output = buffer.make_mut_bytes();
        match bitmap.format {
            BitmapFormat::Rgba8 => output.copy_from_slice(&bitmap.bytes),
            BitmapFormat::Bgra8 => {
                for (source, target) in bitmap.bytes.chunks_exact(4).zip(output.chunks_exact_mut(4))
                {
                    target.copy_from_slice(&[source[2], source[1], source[0], source[3]]);
                }
            }
        }
        return Ok(if bitmap.premultiplied {
            Image::from_rgba8_premultiplied(buffer)
        } else {
            Image::from_rgba8(buffer)
        });
    }

    let pixels = match bitmap.format {
        BitmapFormat::Rgba8 => bitmap.bytes.to_vec(),
        BitmapFormat::Bgra8 => bitmap
            .bytes
            .chunks_exact(4)
            .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], pixel[3]])
            .collect(),
    };
    let mut image = image::RgbaImage::from_raw(bitmap.width, bitmap.height, pixels).ok_or(
        ImageConversionError::InvalidBufferLength {
            expected,
            actual: bitmap.bytes.len(),
        },
    )?;
    if let Some((target_width, target_height)) = target_size {
        if image.width() > target_width || image.height() > target_height {
            image = image::imageops::thumbnail(&image, target_width, target_height);
        }
    }
    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        image.as_raw(),
        image.width(),
        image.height(),
    );
    let slint_image = if bitmap.premultiplied {
        Image::from_rgba8_premultiplied(buffer)
    } else {
        Image::from_rgba8(buffer)
    };
    drop(image);
    Ok(slint_image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn converts_bgra_pixels_to_rgba_without_mutating_source() {
        let bitmap = Bitmap {
            width: 1,
            height: 1,
            format: BitmapFormat::Bgra8,
            premultiplied: false,
            bytes: Arc::from([3, 2, 1, 4]),
        };

        let image = bitmap_to_slint_image(&bitmap).unwrap();

        assert_eq!((image.size().width, image.size().height), (1, 1));
        assert_eq!(image.to_rgba8().unwrap().as_bytes(), &[1, 2, 3, 4]);
        assert_eq!(&*bitmap.bytes, &[3, 2, 1, 4]);
    }

    #[test]
    fn rejects_bitmap_with_inconsistent_dimensions() {
        let bitmap = Bitmap {
            width: 2,
            height: 1,
            format: BitmapFormat::Rgba8,
            premultiplied: false,
            bytes: Arc::from([0, 0, 0, 0]),
        };

        assert_eq!(
            bitmap_to_slint_image(&bitmap).unwrap_err(),
            ImageConversionError::InvalidBufferLength {
                expected: 8,
                actual: 4
            }
        );
    }

    #[test]
    fn downscales_large_images_to_the_requested_bounds() {
        let bitmap = Bitmap {
            width: 600,
            height: 900,
            format: BitmapFormat::Rgba8,
            premultiplied: false,
            bytes: Arc::from(vec![255; 600 * 900 * 4]),
        };

        let image = bitmap_to_slint_image_sized(&bitmap, Some((400, 600))).unwrap();

        assert_eq!((image.size().width, image.size().height), (400, 600));
    }
}
