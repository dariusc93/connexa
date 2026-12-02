use futures::channel::oneshot;
use futures::future::{Either, select};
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

const MIN_RETRY_BACKOFF: Duration = Duration::from_millis(50);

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
    /// Maximum number of mutations sent per [`RecordPersistence::apply_batch`] call, and the dirty
    /// entry threshold that triggers an immediate flush without waiting for `flush_interval`.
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

    /// Sets the maximum batch size per `apply_batch` call and immediate flush threshold.
    pub fn with_max_batch_size(mut self, max_batch_size: usize) -> Self {
        self.max_batch_size = max_batch_size.max(1);
        self
    }
}

struct DirtyEntry<T> {
    op: T,
    generation: u64,
}

enum DirtyRecordOp {
    Put(PersistedRecord),
    Remove,
}

enum DirtyProviderOp {
    Add(PersistedProviderRecord),
    Remove,
}

type DirtyRecordBatch = Vec<(Vec<u8>, DirtyEntry<DirtyRecordOp>)>;
type DirtyProviderBatch = Vec<((Vec<u8>, PeerId), DirtyEntry<DirtyProviderOp>)>;

struct DirtyState {
    records: HashMap<Vec<u8>, DirtyEntry<DirtyRecordOp>>,
    providers: HashMap<(Vec<u8>, PeerId), DirtyEntry<DirtyProviderOp>>,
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

    fn min_pending_generation(&self) -> Option<u64> {
        let min_rec = self.records.values().map(|entry| entry.generation).min();
        let min_prov = self.providers.values().map(|entry| entry.generation).min();
        match (min_rec, min_prov) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    fn drain_batch(&mut self, max_batch_size: usize) -> (DirtyRecordBatch, DirtyProviderBatch) {
        if self.pending_len() <= max_batch_size {
            let records = self.records.drain().collect();
            let providers = self.providers.drain().collect();
            return (records, providers);
        }

        enum SelectedKey {
            Record(Vec<u8>),
            Provider((Vec<u8>, PeerId)),
        }

        // Prioritize the oldest pending generations so earlier flush waiters never starve
        // behind newer writes when draining in chunks
        let mut candidates = Vec::with_capacity(self.pending_len());
        for (key, entry) in &self.records {
            candidates.push((entry.generation, SelectedKey::Record(key.clone())));
        }
        for (key, entry) in &self.providers {
            candidates.push((entry.generation, SelectedKey::Provider(key.clone())));
        }

        candidates.select_nth_unstable_by_key(max_batch_size - 1, |(generation, _)| *generation);
        candidates.truncate(max_batch_size);

        let mut records = Vec::new();
        let mut providers = Vec::new();
        for (_, selected) in candidates {
            match selected {
                SelectedKey::Record(key) => {
                    if let Some(entry) = self.records.remove(&key) {
                        records.push((key, entry));
                    }
                }
                SelectedKey::Provider(key) => {
                    if let Some(entry) = self.providers.remove(&key) {
                        providers.push((key, entry));
                    }
                }
            }
        }

        (records, providers)
    }
}

struct SharedState {
    dirty: Mutex<DirtyState>,
    notify: Notify,
}

impl SharedState {
    fn new() -> Self {
        Self {
            dirty: Mutex::new(DirtyState::new()),
            notify: Notify::new(),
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

        self.state.notify.notify_one();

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
///
/// Dropping `WriteBehindStore` triggers a final background flush, though callers that require
/// guaranteed durability before process or runtime shutdown should call [`Self::flush`] (or
/// `ConnexaDht::flush_store`) before exiting.
pub struct WriteBehindStore {
    inner: MemoryStore,
    state: Arc<SharedState>,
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

    fn record_mutation(&self, f: impl FnOnce(&mut DirtyState, u64)) {
        {
            let mut dirty = self.state.dirty.lock().unwrap_or_else(|e| e.into_inner());
            dirty.dirty_generation = dirty.dirty_generation.saturating_add(1);
            let generation = dirty.dirty_generation;
            f(&mut dirty, generation);
        }

        self.state.notify.notify_one();
    }
}

impl Drop for WriteBehindStore {
    fn drop(&mut self) {
        {
            let mut dirty = self.state.dirty.lock().unwrap_or_else(|e| e.into_inner());
            dirty.closed = true;
        }
        self.state.notify.notify_one();
    }
}

impl RecordStore for WriteBehindStore {
    type RecordsIter<'a> = <MemoryStore as RecordStore>::RecordsIter<'a>;
    type ProvidedIter<'a> = <MemoryStore as RecordStore>::ProvidedIter<'a>;

    fn get<'a>(&'a self, k: &RecordKey) -> Option<Cow<'a, Record>> {
        self.inner.get(k)
    }

    fn put(&mut self, r: Record) -> StoreResult<()> {
        let key = r.key.clone();
        self.inner.put(r)?;
        if let Some(stored) = self.inner.get(&key) {
            let persisted = PersistedRecord::from_record(stored.as_ref());
            self.record_mutation(|dirty, generation| {
                dirty.records.insert(
                    persisted.key.clone(),
                    DirtyEntry {
                        op: DirtyRecordOp::Put(persisted),
                        generation,
                    },
                );
            });
        }
        Ok(())
    }

    fn remove(&mut self, k: &RecordKey) {
        self.inner.remove(k);
        let key = k.to_vec();
        self.record_mutation(|dirty, generation| {
            dirty.records.insert(
                key,
                DirtyEntry {
                    op: DirtyRecordOp::Remove,
                    generation,
                },
            );
        });
    }

    fn records<'a>(&'a self) -> Self::RecordsIter<'a> {
        self.inner.records()
    }

    fn add_provider(&mut self, record: ProviderRecord) -> StoreResult<()> {
        let key = record.key.clone();
        let provider = record.provider;
        self.inner.add_provider(record)?;
        // MemoryStore silently ignores new providers at max_providers_per_key while returning Ok
        if let Some(stored) = self
            .inner
            .providers(&key)
            .into_iter()
            .find(|p| p.provider == provider)
        {
            let persisted = PersistedProviderRecord::from_provider_record(&stored);
            self.record_mutation(|dirty, generation| {
                let map_key = (persisted.key.clone(), persisted.provider);
                dirty.providers.insert(
                    map_key,
                    DirtyEntry {
                        op: DirtyProviderOp::Add(persisted),
                        generation,
                    },
                );
            });
        }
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
        self.record_mutation(|dirty, generation| {
            dirty.providers.insert(
                key,
                DirtyEntry {
                    op: DirtyProviderOp::Remove,
                    generation,
                },
            );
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
        let mut last_failed = false;
        let mut draining_remainder = false;

        loop {
            enum Action {
                Exit,
                WaitForDirty,
                Debounce(Duration),
                FlushNow,
            }

            let mut debounce_duration = None;
            {
                let mut wait_notified = std::pin::pin!(self.state.notify.notified());
                wait_notified.as_mut().enable();

                let action = {
                    let dirty = self.state.dirty.lock().unwrap_or_else(|e| e.into_inner());
                    if dirty.is_empty() && dirty.flush_waiters.is_empty() {
                        if dirty.closed {
                            Action::Exit
                        } else {
                            Action::WaitForDirty
                        }
                    } else if dirty.closed || !dirty.flush_waiters.is_empty() {
                        Action::FlushNow
                    } else if last_failed {
                        Action::Debounce(self.config.flush_interval.max(MIN_RETRY_BACKOFF))
                    } else if draining_remainder
                        || dirty.pending_len() >= self.config.max_batch_size
                        || self.config.flush_interval.is_zero()
                    {
                        Action::FlushNow
                    } else {
                        Action::Debounce(self.config.flush_interval)
                    }
                };

                match action {
                    Action::Exit => break,
                    Action::WaitForDirty => {
                        draining_remainder = false;
                        wait_notified.await;
                        continue;
                    }
                    Action::Debounce(wait_duration) => {
                        debounce_duration = Some(wait_duration);
                    }
                    Action::FlushNow => {}
                }
            }

            if let Some(wait_duration) = debounce_duration {
                let mut delay = std::pin::pin!(Delay::new(wait_duration));
                loop {
                    let mut notified = std::pin::pin!(self.state.notify.notified());
                    notified.as_mut().enable();
                    let should_flush_now = {
                        let dirty = self.state.dirty.lock().unwrap_or_else(|e| e.into_inner());
                        dirty.closed
                            || !dirty.flush_waiters.is_empty()
                            || (!last_failed && dirty.pending_len() >= self.config.max_batch_size)
                    };
                    if should_flush_now {
                        break;
                    }
                    match select(delay.as_mut(), notified).await {
                        Either::Left(_) => break,
                        Either::Right(_) => {}
                    }
                }
            }

            let (batch_records, batch_providers, had_remainder) = {
                let mut dirty = self.state.dirty.lock().unwrap_or_else(|e| e.into_inner());
                let (records, providers) = dirty.drain_batch(self.config.max_batch_size);
                (records, providers, !dirty.is_empty())
            };

            let mut mutations = Vec::with_capacity(batch_records.len() + batch_providers.len());
            for (key, entry) in &batch_records {
                match &entry.op {
                    DirtyRecordOp::Put(record) => {
                        mutations.push(RecordStoreMutation::PutRecord(record.clone()))
                    }
                    DirtyRecordOp::Remove => {
                        mutations.push(RecordStoreMutation::RemoveRecord { key: key.clone() })
                    }
                }
            }
            for ((key, provider), entry) in &batch_providers {
                match &entry.op {
                    DirtyProviderOp::Add(record) => {
                        mutations.push(RecordStoreMutation::AddProvider(record.clone()))
                    }
                    DirtyProviderOp::Remove => mutations.push(RecordStoreMutation::RemoveProvider {
                        key: key.clone(),
                        provider: *provider,
                    }),
                }
            }

            let result = if mutations.is_empty() {
                Ok(())
            } else {
                self.backend.apply_batch(mutations).await
            };

            match result {
                Ok(()) => {
                    last_failed = false;
                    let completed_waiters = {
                        let mut dirty = self.state.dirty.lock().unwrap_or_else(|e| e.into_inner());
                        let completed_gen = match dirty.min_pending_generation() {
                            Some(min_gen) => min_gen.saturating_sub(1),
                            None => dirty.dirty_generation,
                        };
                        dirty.flushed_generation = dirty.flushed_generation.max(completed_gen);
                        let flushed_gen = dirty.flushed_generation;
                        draining_remainder = had_remainder && !dirty.is_empty();

                        let mut ready = Vec::new();
                        let mut remaining = Vec::new();
                        for (waiter_gen, tx) in dirty.flush_waiters.drain(..) {
                            if waiter_gen <= flushed_gen {
                                ready.push(tx);
                            } else {
                                remaining.push((waiter_gen, tx));
                            }
                        }
                        dirty.flush_waiters = remaining;
                        ready
                    };

                    for tx in completed_waiters {
                        let _ = tx.send(Ok(()));
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "failed to persist kademlia record batch");
                    last_failed = true;
                    draining_remainder = false;

                    let (failed_waiters, should_exit) = {
                        let mut dirty = self.state.dirty.lock().unwrap_or_else(|e| e.into_inner());
                        // Re-queue failed mutations without overwriting newer changes for the same key
                        for (key, entry) in batch_records {
                            dirty.records.entry(key).or_insert(entry);
                        }
                        for (key, entry) in batch_providers {
                            dirty.providers.entry(key).or_insert(entry);
                        }
                        let waiters = std::mem::take(&mut dirty.flush_waiters);
                        (waiters, dirty.closed)
                    };

                    for (_, tx) in failed_waiters {
                        let _ = tx.send(Err(std::io::Error::new(err.kind(), err.to_string())));
                    }

                    // Do not spin retrying forever if the store is already closed
                    if should_exit {
                        break;
                    }
                }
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

    type BatchGate = Arc<Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>>;

    #[derive(Clone, Default)]
    struct InMemoryPersistence {
        inner: Arc<Mutex<PersistedStoreSnapshot>>,
        batch_calls: Arc<AtomicUsize>,
        batch_sizes: Arc<Mutex<Vec<usize>>>,
        fail_next: Arc<Mutex<Option<std::io::ErrorKind>>>,
        fail_always: Arc<Mutex<Option<std::io::ErrorKind>>>,
        gate: BatchGate,
    }

    impl InMemoryPersistence {
        fn with_snapshot(snapshot: PersistedStoreSnapshot) -> Self {
            Self {
                inner: Arc::new(Mutex::new(snapshot)),
                ..Default::default()
            }
        }

        fn snapshot(&self) -> PersistedStoreSnapshot {
            self.inner.lock().unwrap().clone()
        }

        fn batch_calls(&self) -> usize {
            self.batch_calls.load(Ordering::SeqCst)
        }

        fn batch_sizes(&self) -> Vec<usize> {
            self.batch_sizes.lock().unwrap().clone()
        }

        fn fail_next_with(&self, kind: std::io::ErrorKind) {
            *self.fail_next.lock().unwrap() = Some(kind);
        }

        fn fail_always_with(&self, kind: std::io::ErrorKind) {
            *self.fail_always.lock().unwrap() = Some(kind);
        }

        fn pause_next_batch(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
            let (entered_tx, entered_rx) = oneshot::channel();
            let (release_tx, release_rx) = oneshot::channel();
            *self.gate.lock().unwrap() = Some((entered_tx, release_rx));
            (entered_rx, release_tx)
        }
    }

    impl RecordPersistence for InMemoryPersistence {
        async fn load_all(&self) -> std::io::Result<PersistedStoreSnapshot> {
            Ok(self.inner.lock().unwrap().clone())
        }

        async fn apply_batch(&self, mutations: Vec<RecordStoreMutation>) -> std::io::Result<()> {
            self.batch_calls.fetch_add(1, Ordering::SeqCst);
            self.batch_sizes.lock().unwrap().push(mutations.len());

            let gate = self.gate.lock().unwrap().take();
            if let Some((entered_tx, release_rx)) = gate {
                let _ = entered_tx.send(());
                let _ = release_rx.await;
            }

            if let Some(kind) = *self.fail_always.lock().unwrap() {
                return Err(std::io::Error::new(kind, "persistent failure"));
            }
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
    async fn flush_surfaces_backend_error_and_retry_persists_record() {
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
        assert!(backend.snapshot().records.is_empty());

        // Retrying flush without another put should wake immediately and persist the record
        tokio::time::timeout(Duration::from_secs(2), store.flush())
            .await
            .expect("retry flush should wake immediately instead of waiting for flush_interval")
            .unwrap();
        let snap = backend.snapshot();
        assert_eq!(snap.records.len(), 1);
        assert_eq!(snap.records[0].key, b"fail-key");
        assert_eq!(snap.records[0].value, b"val");
        assert_eq!(backend.batch_calls(), 2);

        drop(store);
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn newer_put_and_delete_win_over_requeued_failed_batch() {
        let local_id = PeerId::random();
        let backend = InMemoryPersistence::default();
        backend.fail_next_with(std::io::ErrorKind::Interrupted);
        let (entered_rx, release_tx) = backend.pause_next_batch();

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
            .put(Record::new(b"overwrite-key".to_vec(), b"v1".to_vec()))
            .unwrap();
        store
            .put(Record::new(b"delete-key".to_vec(), b"v1".to_vec()))
            .unwrap();
        store
            .put(Record::new(b"untouched-key".to_vec(), b"v1".to_vec()))
            .unwrap();

        let flush_handle = store.flush_handle();
        let first_flush = tokio::spawn(async move { flush_handle.flush().await });

        // Wait until the first batch is in flight inside apply_batch
        entered_rx.await.unwrap();

        // Issue a newer put and a newer delete while the first batch is failing
        store
            .put(Record::new(b"overwrite-key".to_vec(), b"v2".to_vec()))
            .unwrap();
        store.remove(&RecordKey::from(b"delete-key".to_vec()));

        // Let the first batch fail
        let _ = release_tx.send(());
        let err = first_flush.await.unwrap().unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);

        // Retry should persist v2 for overwrite-key, delete delete-key, and keep untouched-key
        store.flush().await.unwrap();
        let snap = backend.snapshot();
        assert_eq!(snap.records.len(), 2);
        let by_key: HashMap<_, _> = snap
            .records
            .into_iter()
            .map(|r| (r.key, r.value))
            .collect();
        assert_eq!(by_key.get(b"overwrite-key".as_slice()), Some(&b"v2".to_vec()));
        assert_eq!(by_key.get(b"untouched-key".as_slice()), Some(&b"v1".to_vec()));
        assert!(!by_key.contains_key(b"delete-key".as_slice()));

        drop(store);
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn drop_with_permanently_failing_backend_exits_cleanly() {
        let local_id = PeerId::random();
        let backend = InMemoryPersistence::default();
        backend.fail_always_with(std::io::ErrorKind::ReadOnlyFilesystem);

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
            .put(Record::new(b"k".to_vec(), b"v".to_vec()))
            .unwrap();

        drop(store);
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("flusher should exit instead of livelocking")
            .unwrap();
        assert_eq!(backend.batch_calls(), 1);
    }

    #[tokio::test]
    async fn chunks_batches_to_max_batch_size() {
        let local_id = PeerId::random();
        let backend = InMemoryPersistence::default();
        let (entered_rx, release_tx) = backend.pause_next_batch();

        let (mut store, flusher) = WriteBehindStore::hydrate(
            local_id,
            MemoryStoreConfig::default(),
            backend.clone(),
            WriteBehindConfig::default()
                .with_flush_interval(Duration::from_secs(10))
                .with_max_batch_size(2),
        )
        .await
        .unwrap();

        let handle = tokio::spawn(flusher.run());

        // Trigger the first batch and hold it in flight so 5 more entries queue up
        store
            .put(Record::new(b"k0".to_vec(), b"v0".to_vec()))
            .unwrap();
        let fh = store.flush_handle();
        let first_flush = tokio::spawn(async move { fh.flush().await });
        entered_rx.await.unwrap();

        for i in 1..=5u8 {
            store
                .put(Record::new(vec![b'k', i], vec![b'v', i]))
                .unwrap();
        }

        let _ = release_tx.send(());
        first_flush.await.unwrap().unwrap();
        store.flush().await.unwrap();

        assert!(backend.batch_sizes().iter().all(|&len| len <= 2));
        assert_eq!(backend.snapshot().records.len(), 6);

        drop(store);
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn add_provider_respects_memory_store_max_providers_per_key() {
        let local_id = PeerId::random();
        let backend = InMemoryPersistence::default();
        let store_config = MemoryStoreConfig {
            max_providers_per_key: 1,
            ..Default::default()
        };

        let (mut store, flusher) = WriteBehindStore::hydrate(
            local_id,
            store_config,
            backend.clone(),
            WriteBehindConfig::default().with_flush_interval(Duration::from_secs(10)),
        )
        .await
        .unwrap();

        let handle = tokio::spawn(flusher.run());
        let first_peer = PeerId::random();
        let second_peer = PeerId::random();
        let key = RecordKey::from(b"capped-key".to_vec());

        store
            .add_provider(ProviderRecord::new(key.clone(), first_peer, vec![]))
            .unwrap();
        // MemoryStore silently ignores the second provider at max_providers_per_key = 1
        store
            .add_provider(ProviderRecord::new(key.clone(), second_peer, vec![]))
            .unwrap();

        store.flush().await.unwrap();

        let snap = backend.snapshot();
        assert_eq!(snap.providers.len(), 1);
        assert_eq!(snap.providers[0].provider, first_peer);

        drop(store);
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn explicit_flush_does_not_bypass_subsequent_debounce() {
        let local_id = PeerId::random();
        let backend = InMemoryPersistence::default();

        let (mut store, flusher) = WriteBehindStore::hydrate(
            local_id,
            MemoryStoreConfig::default(),
            backend.clone(),
            WriteBehindConfig::default().with_flush_interval(Duration::from_millis(120)),
        )
        .await
        .unwrap();

        let handle = tokio::spawn(flusher.run());

        // First write flushed explicitly while the flusher starts from idle
        store
            .put(Record::new(b"first".to_vec(), b"1".to_vec()))
            .unwrap();
        store.flush().await.unwrap();
        assert_eq!(backend.batch_calls(), 1);

        // Next write should still wait for the debounce window rather than flushing immediately
        store
            .put(Record::new(b"second".to_vec(), b"2".to_vec()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert_eq!(backend.batch_calls(), 1);

        // After the debounce interval elapses it should flush automatically
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(backend.batch_calls(), 2);
        assert_eq!(backend.snapshot().records.len(), 2);

        drop(store);
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn write_during_inflight_batch_still_debounces() {
        let local_id = PeerId::random();
        let backend = InMemoryPersistence::default();
        let (entered_rx, release_tx) = backend.pause_next_batch();

        let (mut store, flusher) = WriteBehindStore::hydrate(
            local_id,
            MemoryStoreConfig::default(),
            backend.clone(),
            WriteBehindConfig::default().with_flush_interval(Duration::from_millis(120)),
        )
        .await
        .unwrap();

        let handle = tokio::spawn(flusher.run());

        store
            .put(Record::new(b"first".to_vec(), b"1".to_vec()))
            .unwrap();
        let fh = store.flush_handle();
        let first_flush = tokio::spawn(async move { fh.flush().await });
        entered_rx.await.unwrap();

        // A fresh write arriving while a non-chunked batch is in flight should still debounce
        store
            .put(Record::new(b"second".to_vec(), b"2".to_vec()))
            .unwrap();

        let _ = release_tx.send(());
        first_flush.await.unwrap().unwrap();
        assert_eq!(backend.batch_calls(), 1);

        tokio::time::sleep(Duration::from_millis(25)).await;
        assert_eq!(backend.batch_calls(), 1);

        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(backend.batch_calls(), 2);
        assert_eq!(backend.snapshot().records.len(), 2);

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
