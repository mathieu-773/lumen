//! Byte-budgeted RAM LRU cache for decoded full-resolution frames with directional prefetch
//! windowing (`-2 / +5` forward, `-5 / +2` backward) and explicit eviction notifications.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::model::{DecodedImage, MediaKey};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavDirection {
    #[default]
    Forward,
    Backward,
}

impl NavDirection {
    /// Compute the desired prefetch index window around `current` given `total` items.
    /// Forward: `[current - 2, current + 5]`. Backward: `[current - 5, current + 2]`.
    pub fn prefetch_window(self, current: usize, total: usize) -> Vec<usize> {
        if total == 0 || current >= total {
            return Vec::new();
        }
        let (behind, ahead) = match self {
            Self::Forward => (2usize, 5usize),
            Self::Backward => (5usize, 2usize),
        };
        let lo = current.saturating_sub(behind);
        let hi = (current + ahead).min(total - 1);

        // Order by priority: current first, then ahead in travel direction, then behind.
        let mut order = Vec::with_capacity(hi - lo + 1);
        order.push(current);
        match self {
            Self::Forward => {
                for i in (current + 1)..=hi {
                    order.push(i);
                }
                for i in (lo..current).rev() {
                    order.push(i);
                }
            }
            Self::Backward => {
                for i in (lo..current).rev() {
                    order.push(i);
                }
                for i in (current + 1)..=hi {
                    order.push(i);
                }
            }
        }
        order
    }
}

pub struct RamFrameCache {
    budget_bytes: usize,
    used_bytes: usize,
    entries: HashMap<MediaKey, Arc<DecodedImage>>,
    order: VecDeque<MediaKey>, // front = least recently used, back = most recently used
    direction: NavDirection,
    generation: u64,
}

impl RamFrameCache {
    pub fn new(budget_mb: u64) -> Self {
        Self {
            budget_bytes: (budget_mb as usize).saturating_mul(1024 * 1024),
            used_bytes: 0,
            entries: HashMap::new(),
            order: VecDeque::new(),
            direction: NavDirection::Forward,
            generation: 0,
        }
    }

    pub fn set_budget_mb(&mut self, budget_mb: u64) -> Vec<MediaKey> {
        self.budget_bytes = (budget_mb as usize).saturating_mul(1024 * 1024);
        self.evict_over_budget()
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn direction(&self) -> NavDirection {
        self.direction
    }

    pub fn set_direction(&mut self, dir: NavDirection) {
        self.direction = dir;
    }

    pub fn bump_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn get(&mut self, key: &MediaKey) -> Option<Arc<DecodedImage>> {
        let img = self.entries.get(key).cloned()?;
        self.touch(key);
        Some(img)
    }

    pub fn contains(&self, key: &MediaKey) -> bool {
        self.entries.contains_key(key)
    }

    /// Insert a decoded frame and return any keys evicted to stay inside `budget_bytes`.
    pub fn insert(&mut self, key: MediaKey, image: Arc<DecodedImage>) -> Vec<MediaKey> {
        let incoming = image.byte_len();
        if let Some(old) = self.entries.remove(&key) {
            self.used_bytes = self.used_bytes.saturating_sub(old.byte_len());
            self.remove_from_order(&key);
        }
        self.entries.insert(key.clone(), image);
        self.order.push_back(key);
        self.used_bytes = self.used_bytes.saturating_add(incoming);
        self.evict_over_budget()
    }

    pub fn clear(&mut self) -> Vec<MediaKey> {
        let evicted: Vec<MediaKey> = self.entries.keys().cloned().collect();
        self.entries.clear();
        self.order.clear();
        self.used_bytes = 0;
        evicted
    }

    fn touch(&mut self, key: &MediaKey) {
        self.remove_from_order(key);
        self.order.push_back(key.clone());
    }

    fn remove_from_order(&mut self, key: &MediaKey) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
    }

    fn evict_over_budget(&mut self) -> Vec<MediaKey> {
        let mut evicted = Vec::new();
        while self.used_bytes > self.budget_bytes && self.order.len() > 1 {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(img) = self.entries.remove(&oldest) {
                self.used_bytes = self.used_bytes.saturating_sub(img.byte_len());
                evicted.push(oldest);
            }
        }
        evicted
    }
}
