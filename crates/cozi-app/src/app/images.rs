use std::collections::{HashMap, VecDeque};

use cozi_core::ImageKey;
use slint::Image;

const RENDER_IMAGE_CACHE_CAP_BYTES: usize = 48 * 1024 * 1024;

#[derive(Default)]
pub(super) struct ImageCache {
    images: HashMap<ImageKey, Image>,
    sizes: HashMap<ImageKey, usize>,
    order: VecDeque<ImageKey>,
    bytes: usize,
}

impl ImageCache {
    pub(super) fn clear(&mut self) {
        self.images.clear();
        self.sizes.clear();
        self.order.clear();
        self.bytes = 0;
    }

    pub(super) fn contains(&self, key: &ImageKey) -> bool {
        self.images.contains_key(key)
    }

    pub(super) fn get(&mut self, key: &ImageKey) -> Option<Image> {
        let image = self.images.get(key)?.clone();
        self.order.retain(|cached| cached != key);
        self.order.push_back(key.clone());
        Some(image)
    }

    pub(super) fn insert(&mut self, key: ImageKey, image: Image, byte_size: usize) {
        if byte_size > RENDER_IMAGE_CACHE_CAP_BYTES {
            tracing::warn!(byte_size, "image exceeds the UI image cache byte limit");
            return;
        }
        if let Some(previous_size) = self.sizes.remove(&key) {
            self.bytes -= previous_size;
            self.images.remove(&key);
            self.order.retain(|cached| cached != &key);
        }
        self.images.insert(key.clone(), image);
        self.sizes.insert(key.clone(), byte_size);
        self.order.push_back(key);
        self.bytes += byte_size;

        while self.bytes > RENDER_IMAGE_CACHE_CAP_BYTES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(size) = self.sizes.remove(&oldest) {
                self.images.remove(&oldest);
                self.bytes -= size;
            }
        }
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&ImageKey) -> bool) {
        self.images.retain(|key, _| keep(key));
        self.sizes.retain(|key, _| keep(key));
        self.order.retain(|key| keep(key));
        self.bytes = self.sizes.values().sum();
    }
}
