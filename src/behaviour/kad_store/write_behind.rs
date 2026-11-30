use futures::channel::oneshot;
use futures::future::select;
use futures_timer::Delay;
use libp2p::kad::store::{MemoryStore, MemoryStoreConfig, RecordStore, Result as StoreResult};
use libp2p::kad::{ProviderRecord, Record, RecordKey};
use libp2p::{Multiaddr, PeerId};
use std::borrow::Cow;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use web_time::{Instant, SystemTime, UNIX_EPOCH};

/// Portable representation of a Kademlia [`Record`] with wall-clock expiration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PersistedRecord {
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub key: Vec<u8>,
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub value: Vec<u8>,
    pub publisher: Option<PeerId>,
    /// Expiration timestamp in milliseconds since `UNIX_EPOCH`, if set.
    pub expires_at_ms: Option<u64>,
}

impl PersistedRecord {
    /// Converts a live Kademlia [`Record`] into a persisted representation.
    pub fn from_record(record: &Record) -> Self {
        Self {
            key: record.key.to_vec(),
            value: record.value.clone(),
            publisher: record.publisher,
            expires_at_ms: record.expires.map(instant_to_unix_ms),
        }
    }

    /// Converts back into a live [`Record`], returning `None` if it has already expired.
    pub fn into_record(self) -> Option<Record> {
        let expires = match self.expires_at_ms {
            Some(ms) => Some(unix_ms_to_instant(ms)?),
            None => None,
        };
        Some(Record {
            key: RecordKey::from(self.key),
            value: self.value,
            publisher: self.publisher,
            expires,
        })
    }
}

/// Portable representation of a Kademlia [`ProviderRecord`] with wall-clock expiration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PersistedProviderRecord {
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub key: Vec<u8>,
    pub provider: PeerId,
    /// Expiration timestamp in milliseconds since `UNIX_EPOCH`, if set.
    pub expires_at_ms: Option<u64>,
    pub addresses: Vec<Multiaddr>,
}

impl PersistedProviderRecord {
    /// Converts a live [`ProviderRecord`] into a persisted representation.
    pub fn from_provider_record(record: &ProviderRecord) -> Self {
        Self {
            key: record.key.to_vec(),
            provider: record.provider,
            expires_at_ms: record.expires.map(instant_to_unix_ms),
            addresses: record.addresses.clone(),
        }
    }

    /// Converts back into a live [`ProviderRecord`], returning `None` if it has already expired.
    pub fn into_provider_record(self) -> Option<ProviderRecord> {
        let expires = match self.expires_at_ms {
            Some(ms) => Some(unix_ms_to_instant(ms)?),
            None => None,
        };
        Some(ProviderRecord {
            key: RecordKey::from(self.key),
            provider: self.provider,
            expires,
            addresses: self.addresses,
        })
    }
}

/// Full set of records and provider records loaded when hydrating a [`WriteBehindStore`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PersistedStoreSnapshot {
    pub records: Vec<PersistedRecord>,
    pub providers: Vec<PersistedProviderRecord>,
}

/// A coalesced mutation flushed asynchronously by [`WriteBehindFlusher`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum RecordStoreMutation {
    PutRecord(PersistedRecord),
    RemoveRecord {
        #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
        key: Vec<u8>,
    },
    AddProvider(PersistedProviderRecord),
    RemoveProvider {
        #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
        key: Vec<u8>,
        provider: PeerId,
    },
}

/// Async persistence backend for [`WriteBehindStore`].
///
/// Backends are invoked asynchronously during startup hydration and from the background flusher
/// task so disk or IndexedDB I/O never blocks `Swarm::poll`.
pub trait RecordPersistence: Send + Sync + 'static {
    /// Loads persisted records and provider records when initializing the store.
    fn load_all(&self) -> impl Future<Output = std::io::Result<PersistedStoreSnapshot>> + Send;

    /// Persists a coalesced batch of mutations.
    fn apply_batch(
        &self,
        mutations: Vec<RecordStoreMutation>,
    ) -> impl Future<Output = std::io::Result<()>> + Send;
}

/// Configuration for [`WriteBehindStore`] batching and debouncing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteBehindConfig {
    /// How long to wait after the first dirty write to coalesce additional mutations before flushing.
    pub flush_interval: Duration,
    /// Flush immediately without waiting for `flush_interval` once this many dirty entries are queued.
    pub max_batch_size: usize,
}

impl Default for WriteBehindConfig {
    fn default() -> Self {
        Self {
            flush_interval: Duration::from_millis(100),
            max_batch_size: 64,
        }
    }
}

impl WriteBehindConfig {
    /// Sets the debounce window used to coalesce mutations before flushing.
    pub fn with_flush_interval(mut self, interval: Duration) -> Self {
        self.flush_interval = interval;
        self
    }

    /// Sets the dirty entry count threshold that triggers an immediate flush.
    pub fn with_max_batch_size(mut self, max_batch_size: usize) -> Self {
        self.max_batch_size = max_batch_size.max(1);
        self
    }
}

enum DirtyRecordOp {
    Put(PersistedRecord),
    Remove,
}

enum DirtyProviderOp {
    Add(PersistedProviderRecord),
    Remove,
}

struct DirtyState {
    records: HashMap<Vec<u8>, DirtyRecordOp>,
    providers: HashMap<(Vec<u8>, PeerId), DirtyProviderOp>,
    dirty_generation: u64,
    flushed_generation: u64,
    flush_waiters: Vec<(u64, oneshot::Sender<std::io::Result<()>>)>,
    closed: bool,
    flusher_exited: bool,
}

impl DirtyState {
    fn new() -> Self {
        Self {
            records: HashMap::new(),
            providers: HashMap::new(),
            dirty_generation: 0,
            flushed_generation: 0,
            flush_waiters: Vec::new(),
            closed: false,
            flusher_exited: false,
        }
    }

    fn pending_len(&self) -> usize {
        self.records.len() + self.providers.len()
    }

    fn is_empty(&self) -> bool {
        self.records.is_empty() && self.providers.is_empty()
    }
}

struct SharedState {
    dirty: Mutex<DirtyState>,
    dirty_notify: Notify,
    urgent_notify: Notify,
}

impl SharedState {
    fn new() -> Self {
        Self {
            dirty: Mutex::new(DirtyState::new()),
            dirty_notify: Notify::new(),
            urgent_notify: Notify::new(),
        }
    }
}

/// Handle used to await completion of all currently queued writes in a [`WriteBehindStore`].
#[derive(Clone)]
pub struct WriteBehindFlushHandle {
    state: Arc<SharedState>,
}

impl std::fmt::Debug for WriteBehindFlushHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WriteBehindFlushHandle").finish()
    }
}

impl WriteBehindFlushHandle {
    /// Triggers an immediate flush of all mutations queued so far and waits until they are persisted.
    pub async fn flush(&self) -> std::io::Result<()> {
        let rx = {
            let mut dirty = self.state.dirty.lock().unwrap_or_else(|e| e.into_inner());
            let target = dirty.dirty_generation;
            if dirty.flushed_generation >= target {
                return Ok(());
            }
            if dirty.flusher_exited {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "kademlia persistence flusher stopped",
                ));
            }
            let (tx, rx) = oneshot::channel();
            dirty.flush_waiters.push((target, tx));
            rx
        };

        self.state.dirty_notify.notify_one();
        self.state.urgent_notify.notify_one();

        rx.await.map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "kademlia persistence flusher stopped",
            )
        })?
    }
}

/// Non-blocking Kademlia [`RecordStore`] that serves reads and writes from an in-memory
/// [`MemoryStore`] while coalescing mutations for asynchronous persistence.
pub struct WriteBehindStore {
    inner: MemoryStore,
    state: Arc<SharedState>,
    max_batch_size: usize,
}

impl WriteBehindStore {
    /// Loads persisted state from `backend`, populates an in-memory [`MemoryStore`], and returns
    /// the store along with its background [`WriteBehindFlusher`].
    pub async fn hydrate<P: RecordPersistence>(
        local_id: PeerId,
        store_config: MemoryStoreConfig,
        backend: P,
        config: WriteBehindConfig,
    ) -> std::io::Result<(Self, WriteBehindFlusher<P>)> {
        let snapshot = backend.load_all().await?;
        let mut inner = MemoryStore::with_config(local_id, store_config);

        for persisted in snapshot.records {
            let Some(record) = persisted.into_record() else {
                continue;
            };
            if let Err(err) = inner.put(record) {
                tracing::warn!(?err, "skipping persisted kademlia record during hydration");
            }
        }

        for persisted in snapshot.providers {
            let Some(provider) = persisted.into_provider_record() else {
                continue;
            };
            if let Err(err) = inner.add_provider(provider) {
                tracing::warn!(
                    ?err,
                    "skipping persisted kademlia provider record during hydration"
                );
            }
        }

        let state = Arc::new(SharedState::new());
        let max_batch_size = config.max_batch_size.max(1);
        let store = Self {
            inner,
            state: Arc::clone(&state),
            max_batch_size,
        };
        let flusher = WriteBehindFlusher {
            backend,
            state,
            config: WriteBehindConfig {
                flush_interval: config.flush_interval,
                max_batch_size,
            },
        };

        Ok((store, flusher))
    }

    /// Returns a cloneable handle that can trigger and await persistence flushes.
    pub fn flush_handle(&self) -> WriteBehindFlushHandle {
        WriteBehindFlushHandle {
            state: Arc::clone(&self.state),
        }
    }

    /// Triggers an immediate flush of all mutations queued so far and waits until they are persisted.
    pub async fn flush(&self) -> std::io::Result<()> {
        self.flush_handle().flush().await
    }

    /// Returns a shared reference to the underlying [`MemoryStore`].
    pub fn inner(&self) -> &MemoryStore {
        &self.inner
    }

    fn record_mutation(&self, f: impl FnOnce(&mut DirtyState)) {
        let urgent = {
            let mut dirty = self.state.dirty.lock().unwrap_or_else(|e| e.into_inner());
            f(&mut dirty);
            dirty.dirty_generation = dirty.dirty_generation.saturating_add(1);
            dirty.pending_len() >= self.max_batch_size
        };

        self.state.dirty_notify.notify_one();
        if urgent {
            self.state.urgent_notify.notify_one();
        }
    }
}

impl Drop for WriteBehindStore {
    fn drop(&mut self) {
        {
            let mut dirty = self.state.dirty.lock().unwrap_or_else(|e| e.into_inner());
            dirty.closed = true;
        }
        self.state.dirty_notify.notify_one();
        self.state.urgent_notify.notify_one();
    }
}

impl RecordStore for WriteBehindStore {
    type RecordsIter<'a> = <MemoryStore as RecordStore>::RecordsIter<'a>;
    type ProvidedIter<'a> = <MemoryStore as RecordStore>::ProvidedIter<'a>;

    fn get<'a>(&'a self, k: &RecordKey) -> Option<Cow<'a, Record>> {
        self.inner.get(k)
    }

    fn put(&mut self, r: Record) -> StoreResult<()> {
        let persisted = PersistedRecord::from_record(&r);
        self.inner.put(r)?;
        self.record_mutation(|dirty| {
            dirty
                .records
                .insert(persisted.key.clone(), DirtyRecordOp::Put(persisted));
        });
        Ok(())
    }

    fn remove(&mut self, k: &RecordKey) {
        self.inner.remove(k);
        let key = k.to_vec();
        self.record_mutation(|dirty| {
            dirty.records.insert(key, DirtyRecordOp::Remove);
        });
    }

    fn records<'a>(&'a self) -> Self::RecordsIter<'a> {
        self.inner.records()
    }

    fn add_provider(&mut self, record: ProviderRecord) -> StoreResult<()> {
        let persisted = PersistedProviderRecord::from_provider_record(&record);
        self.inner.add_provider(record)?;
        self.record_mutation(|dirty| {
            let key = (persisted.key.clone(), persisted.provider);
            dirty.providers.insert(key, DirtyProviderOp::Add(persisted));
        });
        Ok(())
    }

    fn providers(&self, key: &RecordKey) -> Vec<ProviderRecord> {
        self.inner.providers(key)
    }

    fn provided<'a>(&'a self) -> Self::ProvidedIter<'a> {
        self.inner.provided()
    }

    fn remove_provider(&mut self, k: &RecordKey, p: &PeerId) {
        self.inner.remove_provider(k, p);
        let key = (k.to_vec(), *p);
        self.record_mutation(|dirty| {
            dirty.providers.insert(key, DirtyProviderOp::Remove);
        });
    }
}

/// Background task driver that flushes coalesced mutations from [`WriteBehindStore`] to a
/// [`RecordPersistence`] backend.
pub struct WriteBehindFlusher<P: RecordPersistence> {
    backend: P,
    state: Arc<SharedState>,
    config: WriteBehindConfig,
}

impl<P: RecordPersistence> WriteBehindFlusher<P> {
    /// Drives background flushes until the paired [`WriteBehindStore`] is dropped and all pending
    /// mutations have been flushed.
    pub async fn run(self) {
        loop {
            enum Action {
                Exit,
                WaitForDirty,
                Debounce,
                FlushNow,
            }

            let action = {
                let dirty = self.state.dirty.lock().unwrap_or_else(|e| e.into_inner());
                if dirty.is_empty() && dirty.flush_waiters.is_empty() {
                    if dirty.closed {
                        Action::Exit
                    } else {
                        Action::WaitForDirty
                    }
                } else if dirty.closed
                    || !dirty.flush_waiters.is_empty()
                    || dirty.pending_len() >= self.config.max_batch_size
                    || self.config.flush_interval.is_zero()
                {
                    Action::FlushNow
                } else {
                    Action::Debounce
                }
            };

            match action {
                Action::Exit => break,
                Action::WaitForDirty => {
                    self.state.dirty_notify.notified().await;
                    continue;
                }
                Action::Debounce => {
                    let delay = std::pin::pin!(Delay::new(self.config.flush_interval));
                    let urgent = std::pin::pin!(self.state.urgent_notify.notified());
                    let _ = select(delay, urgent).await;
                }
                Action::FlushNow => {}
            }

            let (target_gen, records, providers) = {
                let mut dirty = self.state.dirty.lock().unwrap_or_else(|e| e.into_inner());
                (
                    dirty.dirty_generation,
                    std::mem::take(&mut dirty.records),
                    std::mem::take(&mut dirty.providers),
                )
            };

            let mut mutations = Vec::with_capacity(records.len() + providers.len());
            for (key, op) in records {
                match op {
                    DirtyRecordOp::Put(record) => {
                        mutations.push(RecordStoreMutation::PutRecord(record))
                    }
                    DirtyRecordOp::Remove => {
                        mutations.push(RecordStoreMutation::RemoveRecord { key })
                    }
                }
            }
            for ((key, provider), op) in providers {
                match op {
                    DirtyProviderOp::Add(record) => {
                        mutations.push(RecordStoreMutation::AddProvider(record))
                    }
                    DirtyProviderOp::Remove => {
                        mutations.push(RecordStoreMutation::RemoveProvider { key, provider })
                    }
                }
            }

            let result = if mutations.is_empty() {
                Ok(())
            } else {
                self.backend.apply_batch(mutations).await
            };

            if let Err(ref err) = result {
                tracing::warn!(error = %err, "failed to persist kademlia record batch");
            }

            let completed_waiters = {
                let mut dirty = self.state.dirty.lock().unwrap_or_else(|e| e.into_inner());
                dirty.flushed_generation = dirty.flushed_generation.max(target_gen);
                let mut ready = Vec::new();
                let mut remaining = Vec::new();
                for (waiter_gen, tx) in dirty.flush_waiters.drain(..) {
                    if waiter_gen <= target_gen {
                        ready.push(tx);
                    } else {
                        remaining.push((waiter_gen, tx));
                    }
                }
                dirty.flush_waiters = remaining;
                ready
            };

            for tx in completed_waiters {
                let outcome = match &result {
                    Ok(()) => Ok(()),
                    Err(err) => Err(std::io::Error::new(err.kind(), err.to_string())),
                };
                let _ = tx.send(outcome);
            }
        }
    }
}

impl<P: RecordPersistence> Drop for WriteBehindFlusher<P> {
    fn drop(&mut self) {
        let waiters = {
            let mut dirty = self.state.dirty.lock().unwrap_or_else(|e| e.into_inner());
            dirty.flusher_exited = true;
            std::mem::take(&mut dirty.flush_waiters)
        };
        for (_, tx) in waiters {
            let _ = tx.send(Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "kademlia persistence flusher stopped",
            )));
        }
    }
}

fn instant_to_unix_ms(instant: Instant) -> u64 {
    let now_instant = Instant::now();
    let now_system = SystemTime::now();
    let target = if instant >= now_instant {
        now_system + (instant - now_instant)
    } else {
        now_system
            .checked_sub(now_instant - instant)
            .unwrap_or(UNIX_EPOCH)
    };
    target
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

fn unix_ms_to_instant(expires_at_ms: u64) -> Option<Instant> {
    let now_system = SystemTime::now();
    let target = UNIX_EPOCH.checked_add(Duration::from_millis(expires_at_ms))?;
    let remaining = target.duration_since(now_system).ok()?;
    if remaining.is_zero() {
        return None;
    }
    Instant::now().checked_add(remaining)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone, Default)]
    struct InMemoryPersistence {
        inner: Arc<Mutex<PersistedStoreSnapshot>>,
        batch_calls: Arc<AtomicUsize>,
        fail_next: Arc<Mutex<Option<std::io::ErrorKind>>>,
    }

    impl InMemoryPersistence {
        fn with_snapshot(snapshot: PersistedStoreSnapshot) -> Self {
            Self {
                inner: Arc::new(Mutex::new(snapshot)),
                batch_calls: Arc::new(AtomicUsize::new(0)),
                fail_next: Arc::new(Mutex::new(None)),
            }
        }

        fn snapshot(&self) -> PersistedStoreSnapshot {
            self.inner.lock().unwrap().clone()
        }

        fn batch_calls(&self) -> usize {
            self.batch_calls.load(Ordering::SeqCst)
        }

        fn fail_next_with(&self, kind: std::io::ErrorKind) {
            *self.fail_next.lock().unwrap() = Some(kind);
        }
    }

    impl RecordPersistence for InMemoryPersistence {
        async fn load_all(&self) -> std::io::Result<PersistedStoreSnapshot> {
            Ok(self.inner.lock().unwrap().clone())
        }

        async fn apply_batch(&self, mutations: Vec<RecordStoreMutation>) -> std::io::Result<()> {
            self.batch_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(kind) = self.fail_next.lock().unwrap().take() {
                return Err(std::io::Error::new(kind, "injected persistence failure"));
            }
            let mut state = self.inner.lock().unwrap();
            for mutation in mutations {
                match mutation {
                    RecordStoreMutation::PutRecord(record) => {
                        state.records.retain(|r| r.key != record.key);
                        state.records.push(record);
                    }
                    RecordStoreMutation::RemoveRecord { key } => {
                        state.records.retain(|r| r.key != key);
                    }
                    RecordStoreMutation::AddProvider(provider) => {
                        state
                            .providers
                            .retain(|p| !(p.key == provider.key && p.provider == provider.provider));
                        state.providers.push(provider);
                    }
                    RecordStoreMutation::RemoveProvider { key, provider } => {
                        state
                            .providers
                            .retain(|p| !(p.key == key && p.provider == provider));
                    }
                }
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn hydrate_loads_live_records_and_skips_expired() {
        let local_id = PeerId::random();
        let live_key = b"live-key".to_vec();
        let expired_key = b"expired-key".to_vec();
        let provider_key = b"provider-key".to_vec();
        let expired_provider_key = b"expired-provider-key".to_vec();
        let now_ms: u64 = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis()
            .try_into()
            .unwrap();

        let backend = InMemoryPersistence::with_snapshot(PersistedStoreSnapshot {
            records: vec![
                PersistedRecord {
                    key: live_key.clone(),
                    value: b"live-val".to_vec(),
                    publisher: Some(local_id),
                    expires_at_ms: Some(now_ms + 60_000),
                },
                PersistedRecord {
                    key: expired_key.clone(),
                    value: b"expired-val".to_vec(),
                    publisher: Some(local_id),
                    expires_at_ms: Some(now_ms.saturating_sub(1_000)),
                },
            ],
            providers: vec![
                PersistedProviderRecord {
                    key: provider_key.clone(),
                    provider: local_id,
                    expires_at_ms: Some(now_ms + 60_000),
                    addresses: vec!["/memory/1".parse().unwrap()],
                },
                PersistedProviderRecord {
                    key: expired_provider_key.clone(),
                    provider: local_id,
                    expires_at_ms: Some(now_ms.saturating_sub(1_000)),
                    addresses: vec![],
                },
            ],
        });

        let (store, _flusher) = WriteBehindStore::hydrate(
            local_id,
            MemoryStoreConfig::default(),
            backend.clone(),
            WriteBehindConfig::default(),
        )
        .await
        .unwrap();

        let live = store.get(&RecordKey::from(live_key)).unwrap();
        assert_eq!(live.value, b"live-val");
        assert!(store.get(&RecordKey::from(expired_key)).is_none());

        let providers = store.providers(&RecordKey::from(provider_key));
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].provider, local_id);
        assert!(store.providers(&RecordKey::from(expired_provider_key)).is_empty());

        // Hydration itself should not trigger any writes back to persistence
        assert_eq!(backend.batch_calls(), 0);
    }

    #[tokio::test]
    async fn coalesces_mutations_and_flushes_on_demand() {
        let local_id = PeerId::random();
        let backend = InMemoryPersistence::default();

        let (mut store, flusher) = WriteBehindStore::hydrate(
            local_id,
            MemoryStoreConfig::default(),
            backend.clone(),
            WriteBehindConfig::default().with_flush_interval(Duration::from_secs(10)),
        )
        .await
        .unwrap();

        let handle = tokio::spawn(flusher.run());

        // Multiple overwrites on the same key should coalesce into a single PutRecord
        store
            .put(Record::new(b"k1".to_vec(), b"v1".to_vec()))
            .unwrap();
        store
            .put(Record::new(b"k1".to_vec(), b"v2".to_vec()))
            .unwrap();

        // Put followed by remove should coalesce into a single RemoveRecord
        store
            .put(Record::new(b"k2".to_vec(), b"v2".to_vec()))
            .unwrap();
        store.remove(&RecordKey::from(b"k2".to_vec()));

        // Provider record add
        store
            .add_provider(ProviderRecord::new(
                b"p1".to_vec(),
                local_id,
                vec!["/memory/10".parse().unwrap()],
            ))
            .unwrap();

        store.flush().await.unwrap();

        assert_eq!(backend.batch_calls(), 1);
        let snap = backend.snapshot();
        assert_eq!(snap.records.len(), 1);
        assert_eq!(snap.records[0].key, b"k1");
        assert_eq!(snap.records[0].value, b"v2");
        assert_eq!(snap.providers.len(), 1);
        assert_eq!(snap.providers[0].key, b"p1");

        drop(store);
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn drop_triggers_final_flush_and_exits_flusher() {
        let local_id = PeerId::random();
        let backend = InMemoryPersistence::default();

        let (mut store, flusher) = WriteBehindStore::hydrate(
            local_id,
            MemoryStoreConfig::default(),
            backend.clone(),
            WriteBehindConfig::default().with_flush_interval(Duration::from_secs(60)),
        )
        .await
        .unwrap();

        let handle = tokio::spawn(flusher.run());

        store
            .put(Record::new(b"shutdown-key".to_vec(), b"persisted".to_vec()))
            .unwrap();

        drop(store);
        handle.await.unwrap();

        let snap = backend.snapshot();
        assert_eq!(snap.records.len(), 1);
        assert_eq!(snap.records[0].key, b"shutdown-key");
        assert_eq!(snap.records[0].value, b"persisted");
    }

    #[tokio::test]
    async fn flush_surfaces_backend_error() {
        let local_id = PeerId::random();
        let backend = InMemoryPersistence::default();
        backend.fail_next_with(std::io::ErrorKind::PermissionDenied);

        let (mut store, flusher) = WriteBehindStore::hydrate(
            local_id,
            MemoryStoreConfig::default(),
            backend.clone(),
            WriteBehindConfig::default().with_flush_interval(Duration::from_secs(10)),
        )
        .await
        .unwrap();

        let handle = tokio::spawn(flusher.run());
        store
            .put(Record::new(b"fail-key".to_vec(), b"val".to_vec()))
            .unwrap();

        let err = store.flush().await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

        drop(store);
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn flush_errors_if_flusher_stopped() {
        let local_id = PeerId::random();
        let backend = InMemoryPersistence::default();

        let (mut store, flusher) = WriteBehindStore::hydrate(
            local_id,
            MemoryStoreConfig::default(),
            backend,
            WriteBehindConfig::default(),
        )
        .await
        .unwrap();

        drop(flusher);
        store
            .put(Record::new(b"k".to_vec(), b"v".to_vec()))
            .unwrap();

        let err = store.flush().await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
    }
}
