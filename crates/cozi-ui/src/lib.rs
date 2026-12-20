//! Shared image adapters and Slint component sources for Cozi.

pub mod slint_image;

slint::include_modules!();

pub use slint_image::{ImageConversionError, bitmap_to_slint_image, bitmap_to_slint_image_sized};
