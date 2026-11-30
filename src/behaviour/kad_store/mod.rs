pub mod write_behind;

pub use write_behind::{
    PersistedProviderRecord, PersistedRecord, PersistedStoreSnapshot, RecordPersistence,
    RecordStoreMutation, WriteBehindConfig, WriteBehindFlushHandle, WriteBehindFlusher,
    WriteBehindStore,
};

use libp2p::PeerId;
use libp2p::kad::store::{MemoryStore, MemoryStoreConfig, RecordStore, Result as StoreResult};
use libp2p::kad::{ProviderRecord, Record, RecordKey};
use std::any::Any;
use std::borrow::Cow;

/// Object-safe adapter over [`RecordStore`] used by [`KadStore::Custom`].
///
/// Any type implementing `RecordStore + Send + 'static` implements this trait automatically.
pub trait DynRecordStore: Send + 'static {
    fn dyn_get<'a>(&'a self, k: &RecordKey) -> Option<Cow<'a, Record>>;
    fn dyn_put(&mut self, r: Record) -> StoreResult<()>;
    fn dyn_remove(&mut self, k: &RecordKey);
    fn dyn_records<'a>(&'a self) -> Box<dyn Iterator<Item = Cow<'a, Record>> + 'a>;
    fn dyn_add_provider(&mut self, record: ProviderRecord) -> StoreResult<()>;
    fn dyn_providers(&self, key: &RecordKey) -> Vec<ProviderRecord>;
    fn dyn_provided<'a>(&'a self) -> Box<dyn Iterator<Item = Cow<'a, ProviderRecord>> + 'a>;
    fn dyn_remove_provider(&mut self, k: &RecordKey, p: &PeerId);
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

impl<T> DynRecordStore for T
where
    T: RecordStore + Send + 'static,
{
    fn dyn_get<'a>(&'a self, k: &RecordKey) -> Option<Cow<'a, Record>> {
        RecordStore::get(self, k)
    }

    fn dyn_put(&mut self, r: Record) -> StoreResult<()> {
        RecordStore::put(self, r)
    }

    fn dyn_remove(&mut self, k: &RecordKey) {
        RecordStore::remove(self, k)
    }

    fn dyn_records<'a>(&'a self) -> Box<dyn Iterator<Item = Cow<'a, Record>> + 'a> {
        Box::new(RecordStore::records(self))
    }

    fn dyn_add_provider(&mut self, record: ProviderRecord) -> StoreResult<()> {
        RecordStore::add_provider(self, record)
    }

    fn dyn_providers(&self, key: &RecordKey) -> Vec<ProviderRecord> {
        RecordStore::providers(self, key)
    }

    fn dyn_provided<'a>(&'a self) -> Box<dyn Iterator<Item = Cow<'a, ProviderRecord>> + 'a> {
        Box::new(RecordStore::provided(self))
    }

    fn dyn_remove_provider(&mut self, k: &RecordKey, p: &PeerId) {
        RecordStore::remove_provider(self, k, p)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Kademlia record store used by Connexa's `Behaviour`.
///
/// Uses [`MemoryStore`] directly by default with zero dynamic dispatch overhead, supports
/// Connexa's non-blocking [`WriteBehindStore`] for async persistence backends, and can wrap any
/// custom [`RecordStore`] via [`KadStore::custom`].
pub enum KadStore {
    Memory(MemoryStore),
    WriteBehind(WriteBehindStore),
    Custom(Box<dyn DynRecordStore>),
}

impl KadStore {
    /// Creates an in-memory Kademlia store with the given configuration.
    pub fn memory(local_id: PeerId, config: MemoryStoreConfig) -> Self {
        Self::Memory(MemoryStore::with_config(local_id, config))
    }

    /// Wraps a hydrated [`WriteBehindStore`].
    pub fn write_behind(store: WriteBehindStore) -> Self {
        Self::WriteBehind(store)
    }

    /// Wraps any custom [`RecordStore`].
    pub fn custom<T>(store: T) -> Self
    where
        T: RecordStore + Send + 'static,
    {
        Self::Custom(Box::new(store))
    }

    /// Returns a handle for flushing pending writes when backed by [`WriteBehindStore`].
    pub fn flush_handle(&self) -> Option<WriteBehindFlushHandle> {
        match self {
            Self::WriteBehind(store) => Some(store.flush_handle()),
            Self::Memory(_) | Self::Custom(_) => None,
        }
    }

    /// Downcasts the underlying store to a concrete type if it matches `T`.
    pub fn downcast_ref<T: 'static>(&self) -> Option<&T> {
        match self {
            Self::Memory(store) => (store as &dyn Any).downcast_ref(),
            Self::WriteBehind(store) => (store as &dyn Any).downcast_ref(),
            Self::Custom(store) => store.as_any().downcast_ref(),
        }
    }

    /// Mutably downcasts the underlying store to a concrete type if it matches `T`.
    pub fn downcast_mut<T: 'static>(&mut self) -> Option<&mut T> {
        match self {
            Self::Memory(store) => (store as &mut dyn Any).downcast_mut(),
            Self::WriteBehind(store) => (store as &mut dyn Any).downcast_mut(),
            Self::Custom(store) => store.as_any_mut().downcast_mut(),
        }
    }
}

impl From<MemoryStore> for KadStore {
    fn from(store: MemoryStore) -> Self {
        Self::Memory(store)
    }
}

impl From<WriteBehindStore> for KadStore {
    fn from(store: WriteBehindStore) -> Self {
        Self::WriteBehind(store)
    }
}

/// Iterator over records yielded by [`KadStore::records`].
pub enum KadRecordsIter<'a> {
    Memory(<MemoryStore as RecordStore>::RecordsIter<'a>),
    Custom(Box<dyn Iterator<Item = Cow<'a, Record>> + 'a>),
}

impl<'a> Iterator for KadRecordsIter<'a> {
    type Item = Cow<'a, Record>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Memory(iter) => iter.next(),
            Self::Custom(iter) => iter.next(),
        }
    }
}

/// Iterator over provider records yielded by [`KadStore::provided`].
pub enum KadProvidedIter<'a> {
    Memory(<MemoryStore as RecordStore>::ProvidedIter<'a>),
    Custom(Box<dyn Iterator<Item = Cow<'a, ProviderRecord>> + 'a>),
}

impl<'a> Iterator for KadProvidedIter<'a> {
    type Item = Cow<'a, ProviderRecord>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Memory(iter) => iter.next(),
            Self::Custom(iter) => iter.next(),
        }
    }
}

impl RecordStore for KadStore {
    type RecordsIter<'a> = KadRecordsIter<'a>;
    type ProvidedIter<'a> = KadProvidedIter<'a>;

    fn get<'a>(&'a self, k: &RecordKey) -> Option<Cow<'a, Record>> {
        match self {
            Self::Memory(store) => store.get(k),
            Self::WriteBehind(store) => store.get(k),
            Self::Custom(store) => store.dyn_get(k),
        }
    }

    fn put(&mut self, r: Record) -> StoreResult<()> {
        match self {
            Self::Memory(store) => store.put(r),
            Self::WriteBehind(store) => store.put(r),
            Self::Custom(store) => store.dyn_put(r),
        }
    }

    fn remove(&mut self, k: &RecordKey) {
        match self {
            Self::Memory(store) => store.remove(k),
            Self::WriteBehind(store) => store.remove(k),
            Self::Custom(store) => store.dyn_remove(k),
        }
    }

    fn records<'a>(&'a self) -> Self::RecordsIter<'a> {
        match self {
            Self::Memory(store) => KadRecordsIter::Memory(store.records()),
            Self::WriteBehind(store) => KadRecordsIter::Memory(store.records()),
            Self::Custom(store) => KadRecordsIter::Custom(store.dyn_records()),
        }
    }

    fn add_provider(&mut self, record: ProviderRecord) -> StoreResult<()> {
        match self {
            Self::Memory(store) => store.add_provider(record),
            Self::WriteBehind(store) => store.add_provider(record),
            Self::Custom(store) => store.dyn_add_provider(record),
        }
    }

    fn providers(&self, key: &RecordKey) -> Vec<ProviderRecord> {
        match self {
            Self::Memory(store) => store.providers(key),
            Self::WriteBehind(store) => store.providers(key),
            Self::Custom(store) => store.dyn_providers(key),
        }
    }

    fn provided<'a>(&'a self) -> Self::ProvidedIter<'a> {
        match self {
            Self::Memory(store) => KadProvidedIter::Memory(store.provided()),
            Self::WriteBehind(store) => KadProvidedIter::Memory(store.provided()),
            Self::Custom(store) => KadProvidedIter::Custom(store.dyn_provided()),
        }
    }

    fn remove_provider(&mut self, k: &RecordKey, p: &PeerId) {
        match self {
            Self::Memory(store) => store.remove_provider(k, p),
            Self::WriteBehind(store) => store.remove_provider(k, p),
            Self::Custom(store) => store.dyn_remove_provider(k, p),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CountingStore {
        inner: MemoryStore,
        puts: usize,
        removes: usize,
    }

    impl CountingStore {
        fn new(peer_id: PeerId) -> Self {
            Self {
                inner: MemoryStore::new(peer_id),
                puts: 0,
                removes: 0,
            }
        }
    }

    impl RecordStore for CountingStore {
        type RecordsIter<'a> = <MemoryStore as RecordStore>::RecordsIter<'a>;
        type ProvidedIter<'a> = <MemoryStore as RecordStore>::ProvidedIter<'a>;

        fn get<'a>(&'a self, k: &RecordKey) -> Option<Cow<'a, Record>> {
            self.inner.get(k)
        }

        fn put(&mut self, r: Record) -> StoreResult<()> {
            self.inner.put(r)?;
            self.puts += 1;
            Ok(())
        }

        fn remove(&mut self, k: &RecordKey) {
            self.inner.remove(k);
            self.removes += 1;
        }

        fn records<'a>(&'a self) -> Self::RecordsIter<'a> {
            self.inner.records()
        }

        fn add_provider(&mut self, record: ProviderRecord) -> StoreResult<()> {
            self.inner.add_provider(record)
        }

        fn providers(&self, key: &RecordKey) -> Vec<ProviderRecord> {
            self.inner.providers(key)
        }

        fn provided<'a>(&'a self) -> Self::ProvidedIter<'a> {
            self.inner.provided()
        }

        fn remove_provider(&mut self, k: &RecordKey, p: &PeerId) {
            self.inner.remove_provider(k, p)
        }
    }

    #[test]
    fn custom_store_dispatch_and_downcast() {
        let peer_id = PeerId::random();
        let mut store = KadStore::custom(CountingStore::new(peer_id));

        assert!(store.flush_handle().is_none());
        assert!(store.downcast_ref::<MemoryStore>().is_none());
        assert!(store.downcast_ref::<CountingStore>().is_some());

        let key = RecordKey::from(b"custom-key".to_vec());
        store
            .put(Record::new(key.clone(), b"custom-value".to_vec()))
            .unwrap();
        assert_eq!(store.get(&key).unwrap().value, b"custom-value");
        assert_eq!(store.records().count(), 1);

        store
            .add_provider(ProviderRecord::new(key.clone(), peer_id, vec![]))
            .unwrap();
        assert_eq!(store.providers(&key).len(), 1);
        assert_eq!(store.provided().count(), 1);

        store.remove_provider(&key, &peer_id);
        assert!(store.providers(&key).is_empty());

        store.remove(&key);
        assert!(store.get(&key).is_none());

        let inner = store.downcast_mut::<CountingStore>().unwrap();
        assert_eq!(inner.puts, 1);
        assert_eq!(inner.removes, 1);
    }

    #[test]
    fn memory_store_downcast() {
        let peer_id = PeerId::random();
        let store = KadStore::memory(peer_id, MemoryStoreConfig::default());
        assert!(store.flush_handle().is_none());
        assert!(store.downcast_ref::<MemoryStore>().is_some());
    }
}
