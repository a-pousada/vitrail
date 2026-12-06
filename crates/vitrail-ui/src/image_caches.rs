use gpui_kit::*;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

/// Tier-1 bounded LRU GPU texture cache for static `320x180` thumbnails.
/// Hard-caps resident VRAM (e.g. 96 cards × ~230 KB ≈ 22 MB max) even across
/// multi-thousand-item Workshop libraries by explicitly calling `cx.drop_image` on eviction.
pub struct BoundedLruImageCache {
    capacity: usize,
    entries: HashMap<u64, ImageCacheItem>,
    order: VecDeque<u64>,
}

impl BoundedLruImageCache {
    pub fn new(capacity: usize, cx: &mut App) -> Entity<Self> {
        let entity = cx.new(|_| Self {
            capacity: capacity.max(1),
            entries: HashMap::new(),
            order: VecDeque::new(),
        });
        cx.observe_release(&entity, |cache, cx| {
            cache.order.clear();
            for (_, item) in std::mem::take(&mut cache.entries) {
                if let Some(Ok(image)) = item.get() {
                    cx.drop_image(image, None);
                }
            }
        })
        .detach();
        entity
    }

    fn touch(&mut self, key: u64) {
        if let Some(pos) = self.order.iter().position(|k| *k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key);
    }

    fn evict_if_needed(&mut self, window: &mut Window, cx: &mut App) {
        while self.entries.len() > self.capacity {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(item) = self.entries.remove(&oldest)
                && let Some(Ok(image)) = item.get()
            {
                cx.drop_image(image, Some(window));
            }
        }
    }
}

impl ImageCache for BoundedLruImageCache {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        let key = hash(resource);
        self.entries
            .entry(key)
            .or_insert_with(|| ImageCacheItem::new(resource, cx));
        self.touch(key);
        self.evict_if_needed(window, cx);
        self.entries
            .get(&key)
            .and_then(|item| item.use_image(window))
    }
}

/// Tier-2 single-slot GPU texture cache for the ONE currently hovered animated GIF card.
/// Guarantees at most one animated GIF lives in VRAM at a time and purges it immediately
/// from GPUI's sprite atlas on mouse-out.
pub struct SingleHoverGifCache {
    active: Option<(u64, ImageCacheItem)>,
}

impl SingleHoverGifCache {
    pub fn new(cx: &mut App) -> Entity<Self> {
        let entity = cx.new(|_| Self { active: None });
        cx.observe_release(&entity, |cache, cx| {
            if let Some((_, item)) = cache.active.take()
                && let Some(Ok(image)) = item.get()
            {
                cx.drop_image(image, None);
            }
        })
        .detach();
        entity
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut App) {
        if let Some((_, item)) = self.active.take()
            && let Some(Ok(image)) = item.get()
        {
            cx.drop_image(image, Some(window));
        }
    }
}

impl ImageCache for SingleHoverGifCache {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        let key = hash(resource);
        let matches_active = self
            .active
            .as_ref()
            .map(|(k, _)| *k == key)
            .unwrap_or(false);
        if !matches_active {
            self.clear(window, cx);
            self.active = Some((key, ImageCacheItem::new(resource, cx)));
        }
        self.active
            .as_ref()
            .and_then(|(_, item)| item.use_image(window))
    }
}
