//! Results of [`crate::ResolverImpl::resolve`] and [`crate::ResolverImpl::resolve_file`],
//! kept when [`crate::ResolveOptions::unsafe_cache`] is enabled.

use std::{
    hash::{BuildHasherDefault, Hash, Hasher},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use dashmap::DashMap;
use rustc_hash::FxHasher;

use super::hasher::IdentityHasher;
use crate::Resolution;

/// What the path of a request names: the directory the specifier is resolved in (`resolve`),
/// or the importing file (`resolve_file`, which also finds the tsconfig of that file).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Importer {
    Directory,
    File,
}

struct Key {
    hash: u64,
    importer: Importer,
    path: Box<Path>,
    specifier: Box<str>,
}

impl Key {
    fn matches(&self, importer: Importer, path: &Path, specifier: &str) -> bool {
        self.importer == importer
            && *self.specifier == *specifier
            && self.path.as_os_str() == path.as_os_str()
    }
}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash && self.matches(other.importer, &other.path, &other.specifier)
    }
}

impl Eq for Key {}

/// Successful resolutions keyed by the request that produced them.
///
/// A hit returns a copy of the stored [`Resolution`] without running the algorithm. Failed
/// requests are not kept: an error can come from an I/O failure that a later attempt gets past.
pub struct ResolutionCache {
    /// Each result is stored with the [`super::Cache::generation`] read before its resolve
    /// started, and [`Self::get`] returns it only at that generation. A resolve that overlaps a
    /// `clear_cache` stores a result that no later request gets.
    map: DashMap<Key, (u64, Resolution), BuildHasherDefault<IdentityHasher>>,
    /// The generation [`Self::get`] last saw, used to drop all results once it changes. A
    /// resolver that shares its filesystem cache with a clone sees the clone's `clear_cache`
    /// through it.
    generation: AtomicU64,
}

impl ResolutionCache {
    #[must_use]
    pub fn new(generation: u64) -> Self {
        Self {
            map: DashMap::with_hasher(BuildHasherDefault::default()),
            generation: AtomicU64::new(generation),
        }
    }

    pub fn clear(&self) {
        self.map.clear();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    fn hash(importer: Importer, path: &Path, specifier: &str) -> u64 {
        let mut hasher = FxHasher::default();
        hasher.write_u8(importer as u8);
        path.as_os_str().hash(&mut hasher);
        specifier.hash(&mut hasher);
        hasher.finish()
    }

    /// The stored result of the request, when its resolve started at `generation`.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "shard selection needs only the low bits of the hash"
    )]
    pub fn get(
        &self,
        generation: u64,
        importer: Importer,
        path: &Path,
        specifier: &str,
    ) -> Option<Resolution> {
        if self.generation.load(Ordering::Relaxed) != generation {
            self.map.clear();
            self.generation.store(generation, Ordering::Relaxed);
            return None;
        }
        let hash = Self::hash(importer, path, specifier);
        // Probe the shard with the precomputed hash so a lookup allocates no key.
        let shard = self.map.shards()[self.map.determine_shard(hash as usize)].read();
        shard
            .get(hash, |(key, _)| key.hash == hash && key.matches(importer, path, specifier))
            .map(|(_, entry)| entry.get())
            .filter(|(stored_generation, _)| *stored_generation == generation)
            .map(|(_, resolution)| resolution.clone())
    }

    /// Stores the result of a resolve that started at `generation`.
    pub fn insert(
        &self,
        generation: u64,
        importer: Importer,
        path: &Path,
        specifier: &str,
        resolution: &Resolution,
    ) {
        let hash = Self::hash(importer, path, specifier);
        let key = Key { hash, importer, path: path.into(), specifier: specifier.into() };
        self.map.insert(key, (generation, resolution.clone()));
    }
}
