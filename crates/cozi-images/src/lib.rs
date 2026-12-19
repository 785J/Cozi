//! Content-addressed disk cache, off-thread decode pool, and byte-budgeted RAM LRU for images.

use std::path::PathBuf;
use std::sync::Arc;

use bytes::Bytes;
use cozi_core::{Bitmap, BitmapFormat, EngineError, ImageKey, Result};
use cozi_network::NetClient;
use cozi_storage::Store;
use cozi_tmdb::TmdbClient;
use moka::future::Cache;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use url::Url;

const MAX_CONCURRENT_IMAGE_LOADS: usize = 3;

/// Picks the smallest official TMDB poster size >= physical pixel width.
pub fn select_poster_size(logical_width: f32, dpi_scale: f32) -> &'static str {
    let needed = (logical_width * dpi_scale).ceil() as u32;
    if needed <= 185 { "w185" } else { "w342" }
}

/// Picks the smallest official TMDB backdrop size >= physical pixel width.
pub fn select_backdrop_size(logical_width: f32, dpi_scale: f32) -> &'static str {
    let needed = (logical_width * dpi_scale).ceil() as u32;
    if needed <= 780 { "w780" } else { "w1280" }
}

pub struct ImagePipeline {
    net: Arc<NetClient>,
    store: Store,
    images_dir: PathBuf,
    ram_cache: Cache<ImageKey, Arc<Bitmap>>,
    load_slots: Semaphore,
}

impl ImagePipeline {
    pub fn new(net: Arc<NetClient>, store: Store, max_ram_bytes: u64) -> Result<Self> {
        let images_dir = store.paths().cache_dir.join("images");
        std::fs::create_dir_all(&images_dir)
            .map_err(|e| EngineError::Image(format!("create images dir: {e}")))?;

        let ram_cache = Cache::builder()
            .max_capacity(max_ram_bytes)
            .weigher(|_k: &ImageKey, v: &Arc<Bitmap>| -> u32 {
                v.bytes.len().min(u32::MAX as usize) as u32
            })
            .build();

        Ok(Self {
            net,
            store,
            images_dir,
            ram_cache,
            load_slots: Semaphore::new(MAX_CONCURRENT_IMAGE_LOADS),
        })
    }

    pub async fn clear_cache(&self) -> Result<()> {
        let _load_slots = self
            .load_slots
            .acquire_many(MAX_CONCURRENT_IMAGE_LOADS as u32)
            .await
            .map_err(|error| {
                EngineError::Image(format!("pause image loads for cache clear: {error}"))
            })?;
        self.ram_cache.invalidate_all();
        self.store.clear_cache()?;
        self.ram_cache.invalidate_all();
        Ok(())
    }

    pub async fn get_or_fetch(&self, key: &ImageKey) -> Result<Arc<Bitmap>> {
        if let Some(hit) = self.ram_cache.get(key).await {
            return Ok(hit);
        }

        let _load_slot = self
            .load_slots
            .acquire()
            .await
            .map_err(|error| EngineError::Image(format!("acquire image load slot: {error}")))?;
        if let Some(hit) = self.ram_cache.get(key).await {
            return Ok(hit);
        }

        let (cache_key, rel_path, disk_path) = self.disk_paths(key);
        let bytes = if disk_path.exists() {
            Bytes::from(
                tokio::fs::read(&disk_path)
                    .await
                    .map_err(|e| EngineError::Image(format!("read cached image: {e}")))?,
            )
        } else {
            let url = image_url_for_key(key)?;
            let downloaded = self.net.get_image_bytes(&url).await?;
            if let Some(parent) = disk_path.parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            let tmp = disk_path.with_extension("tmp");
            if tokio::fs::write(&tmp, &downloaded).await.is_ok() {
                let _ = tokio::fs::rename(&tmp, &disk_path).await;
                let _ =
                    self.store
                        .record_image_file(&cache_key, &rel_path, downloaded.len() as u64);
            }
            downloaded
        };

        let size_bucket = key.size_bucket.clone();
        let bitmap = tokio::task::spawn_blocking(move || decode_bitmap(&bytes, &size_bucket))
            .await
            .map_err(|e| EngineError::Image(format!("decode task join: {e}")))??;

        let arc_bmp = Arc::new(bitmap);
        self.ram_cache.insert(key.clone(), arc_bmp.clone()).await;
        Ok(arc_bmp)
    }

    fn disk_paths(&self, key: &ImageKey) -> (String, String, PathBuf) {
        let raw_key = format!(
            "{:?}|{}|{}|{}",
            key.kind,
            key.provider.as_str(),
            key.path,
            key.size_bucket
        );
        let mut hasher = Sha256::new();
        hasher.update(raw_key.as_bytes());
        let digest = hasher.finalize();
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let shard = &hex[0..2];
        let rel = format!("{shard}/{hex}.img");
        let full = self.images_dir.join(shard).join(format!("{hex}.img"));
        (raw_key, rel, full)
    }
}

fn image_url_for_key(key: &ImageKey) -> Result<Url> {
    match key.provider {
        cozi_core::ProviderId::Tmdb => TmdbClient::image_url(&key.size_bucket, &key.path),
        cozi_core::ProviderId::AniList => {
            let url = Url::parse(&key.path)
                .map_err(|e| EngineError::Image(format!("invalid AniList image URL: {e}")))?;
            let allowed_host = matches!(
                url.host_str(),
                Some("s1.anilist.co" | "s2.anilist.co" | "s3.anilist.co" | "s4.anilist.co")
            );
            if url.scheme() != "https"
                || !allowed_host
                || !url.username().is_empty()
                || url.password().is_some()
                || url.port().is_some()
                || !url.path().starts_with("/file/anilistcdn/media/anime/")
            {
                return Err(EngineError::Image("unexpected AniList image URL".into()));
            }
            Ok(url)
        }
        cozi_core::ProviderId::Fanart => {
            let url = Url::parse(&key.path)
                .map_err(|e| EngineError::Image(format!("invalid Fanart image URL: {e}")))?;
            if url.scheme() != "https"
                || url.host_str() != Some("assets.fanart.tv")
                || !url.username().is_empty()
                || url.password().is_some()
                || url.port().is_some()
            {
                return Err(EngineError::Image("unexpected Fanart image host".into()));
            }
            Ok(url)
        }
        _ => Err(EngineError::Image(format!(
            "unsupported image provider: {}",
            key.provider.as_str()
        ))),
    }
}

fn decode_bitmap(raw: &[u8], size_bucket: &str) -> Result<Bitmap> {
    let img = image::load_from_memory(raw)
        .map_err(|e| EngineError::Image(format!("decode image: {e}")))?;
    let max_dimension = if size_bucket == "original" {
        1920
    } else {
        size_bucket
            .strip_prefix('w')
            .and_then(|width| width.parse::<u32>().ok())
            .filter(|width| *width > 0)
            .unwrap_or(1280)
            .min(1280)
    };
    let img = if img.width() > max_dimension || img.height() > max_dimension {
        img.thumbnail(max_dimension, max_dimension)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    let bytes: Arc<[u8]> = Arc::from(rgba.into_raw());
    Ok(Bitmap {
        width,
        height,
        format: BitmapFormat::Rgba8,
        premultiplied: false,
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cozi_core::{EngineConfig, ImageKind, ProviderId};
    use cozi_storage::StoragePaths;
    use std::io::Cursor;

    #[test]
    fn decode_bitmap_resizes_to_requested_bucket() {
        let source = image::RgbaImage::from_pixel(64, 32, image::Rgba([1, 2, 3, 255]));
        let mut encoded = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(source)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();

        let bitmap = decode_bitmap(encoded.get_ref(), "w32").unwrap();

        assert_eq!((bitmap.width, bitmap.height), (32, 16));
        assert_eq!(bitmap.bytes.len(), 32 * 16 * 4);
    }

    #[test]
    fn decode_bitmap_keeps_original_resolution_below_limit() {
        let source = image::RgbaImage::from_pixel(1600, 900, image::Rgba([1, 2, 3, 255]));
        let mut encoded = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(source)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();

        let bitmap = decode_bitmap(encoded.get_ref(), "original").unwrap();

        assert_eq!((bitmap.width, bitmap.height), (1600, 900));
    }

    #[test]
    fn decode_bitmap_limits_original_resolution() {
        let source = image::RgbaImage::from_pixel(3840, 2160, image::Rgba([1, 2, 3, 255]));
        let mut encoded = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(source)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();

        let bitmap = decode_bitmap(encoded.get_ref(), "original").unwrap();

        assert_eq!((bitmap.width, bitmap.height), (1920, 1080));
        assert_eq!(bitmap.bytes.len(), 1920 * 1080 * 4);
    }

    #[test]
    fn poster_requests_stay_within_shelf_size_buckets() {
        assert_eq!(select_poster_size(160.0, 1.0), "w185");
        assert_eq!(select_poster_size(600.0, 2.0), "w342");
    }

    #[test]
    fn fanart_urls_are_restricted_to_the_asset_host() {
        let valid = ImageKey {
            provider: ProviderId::Fanart,
            path: "https://assets.fanart.tv/fanart/movies/42/logo.png".into(),
            kind: ImageKind::Logo,
            size_bucket: "w500".into(),
        };
        assert_eq!(
            image_url_for_key(&valid).unwrap().host_str(),
            Some("assets.fanart.tv")
        );

        let invalid = ImageKey {
            path: "https://evil.example/logo.png".into(),
            ..valid
        };
        assert!(image_url_for_key(&invalid).is_err());
    }

    #[test]
    fn anilist_images_are_restricted_to_the_anime_cdn() {
        let valid = ImageKey {
            provider: ProviderId::AniList,
            path: "https://s4.anilist.co/file/anilistcdn/media/anime/cover/large/123.jpg".into(),
            kind: ImageKind::Poster,
            size_bucket: "w342".into(),
        };
        assert_eq!(
            image_url_for_key(&valid).unwrap().host_str(),
            Some("s4.anilist.co")
        );

        let invalid = ImageKey {
            path: "https://evil.example/file/anilistcdn/media/anime/123.jpg".into(),
            ..valid
        };
        assert!(image_url_for_key(&invalid).is_err());
    }

    #[test]
    fn disk_paths_include_image_kind() {
        let tmp = std::env::temp_dir().join(format!("cozi_img_test_{}", std::process::id()));
        let paths = StoragePaths::resolve(Some(&tmp), Some(&tmp)).unwrap();
        let store = Store::open(paths).unwrap();
        let net = Arc::new(NetClient::new(&EngineConfig::default()).unwrap());
        let pipeline = ImagePipeline::new(net, store, 1024 * 1024).unwrap();

        let poster = ImageKey {
            provider: ProviderId::Tmdb,
            path: "/same.jpg".into(),
            kind: ImageKind::Poster,
            size_bucket: "w342".into(),
        };
        let backdrop = ImageKey {
            kind: ImageKind::Backdrop,
            ..poster.clone()
        };

        let (k1, rel1, _) = pipeline.disk_paths(&poster);
        let (k2, rel2, _) = pipeline.disk_paths(&backdrop);
        assert_ne!(k1, k2);
        assert_ne!(rel1, rel2);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
