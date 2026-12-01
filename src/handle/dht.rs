use crate::error::ConnexaResult;
use crate::handle::Connexa;
use crate::types::{DHTCommand, DHTEvent};
use bytes::Bytes;
use futures::StreamExt;
use futures::stream::BoxStream;
use libp2p::kad::{Mode, PeerInfo, PeerRecord, Quorum, RecordKey};
use libp2p::{Multiaddr, PeerId};
use std::collections::HashSet;

pub struct ConnexaDht<'a, T, K> {
    connexa: &'a Connexa<T, K>,
}

impl<'a, T, K> Copy for ConnexaDht<'a, T, K> {}

impl<'a, T, K> Clone for ConnexaDht<'a, T, K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T, K> ConnexaDht<'a, T, K>
where
    T: Send + Sync + 'static,
{
    pub(crate) fn new(connexa: &'a Connexa<T, K>) -> Self {
        Self { connexa }
    }

    /// Queries the DHT for information about a specific peer by its PeerID
    pub async fn find_peer(&self, peer_id: PeerId) -> ConnexaResult<Vec<PeerInfo>> {
        self.connexa
            .send_result_request(|resp| DHTCommand::FindPeer { peer_id, resp })
            .await
    }

    /// Announces to the DHT that this peer can provide data for a given key
    pub async fn provide(&self, key: impl ToRecordKey) -> ConnexaResult<()> {
        let key = key.to_record_key();
        self.connexa
            .send_result_request(|resp| DHTCommand::Provide { key, resp })
            .await
    }

    /// Stop announcing that this peer can provide data for a given key
    pub async fn stop_provide(&self, key: impl ToRecordKey) -> ConnexaResult<()> {
        let key = key.to_record_key();
        self.connexa
            .send_result_request(|resp| DHTCommand::StopProviding { key, resp })
            .await
    }

    /// Queries the DHT for peers that can provide data for a given key
    pub async fn get_providers(
        &self,
        key: impl ToRecordKey,
    ) -> ConnexaResult<BoxStream<'static, ConnexaResult<HashSet<PeerId>>>> {
        let key = key.to_record_key();
        self.connexa
            .send_result_request(|resp| DHTCommand::GetProviders { key, resp })
            .await
            .map(StreamExt::boxed)
    }

    /// Bootstraps the DHT node.
    /// Note that this will continue to wait until bootstrapping completes
    pub async fn bootstrap(&self) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| DHTCommand::Bootstrap { lazy: false, resp })
            .await
    }

    /// Lazily bootstraps the DHT node.
    /// Note that this will handle bootstrapping in the background
    pub async fn bootstrap_lazy(&self) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| DHTCommand::Bootstrap { lazy: true, resp })
            .await
    }

    /// Creates a listener for DHT events related to a specific key
    pub async fn listener(
        &self,
        key: impl ToOptionalRecordKey,
    ) -> ConnexaResult<BoxStream<'static, DHTEvent>> {
        let key = key.to_record_key();
        self.connexa
            .send_result_request(|resp| DHTCommand::Listener { key, resp })
            .await
            .map(StreamExt::boxed)
    }

    /// Retrieves data from the DHT for a given key
    pub async fn get(
        &self,
        key: impl ToRecordKey,
    ) -> ConnexaResult<BoxStream<'static, ConnexaResult<PeerRecord>>> {
        let key = key.to_record_key();
        self.connexa
            .send_result_request(|resp| DHTCommand::Get { key, resp })
            .await
            .map(StreamExt::boxed)
    }

    /// Stores data in the DHT under a given key with a specified quorum
    pub async fn put(
        &self,
        key: impl ToRecordKey,
        data: impl Into<Bytes>,
        quorum: Quorum,
    ) -> ConnexaResult<()> {
        let key = key.to_record_key();
        let data = data.into();
        self.connexa
            .send_result_request(|resp| DHTCommand::Put {
                key,
                data,
                quorum,
                resp,
            })
            .await
    }

    /// Stores a record in the DHT targeting specific peers with a specified quorum.
    /// Note that this operation does not store a record in the record store and will
    /// require that the record exist before using this method.
    ///
    /// See [Behaviour::put_record_to](libp2p::kad::Behaviour::put_record_to) for more information
    pub async fn put_to(
        &self,
        target: impl ExactSizeIterator<Item = PeerId>,
        key: impl ToRecordKey,
        data: impl Into<Bytes>,
        quorum: Quorum,
    ) -> ConnexaResult<()> {
        let key = key.to_record_key();
        let data = data.into();
        let target = target.collect::<Vec<_>>();
        self.connexa
            .send_result_request(|resp| DHTCommand::PutTo {
                target,
                key,
                data,
                quorum,
                resp,
            })
            .await
    }

    /// Removes a record from the local record store
    pub async fn remove_record(&self, key: impl ToRecordKey) -> ConnexaResult<()> {
        let key = key.to_record_key();
        self.connexa
            .send_result_request(|resp| DHTCommand::Remove { key, resp })
            .await
    }

    /// Sets the DHT mode (Client/Server)
    /// Mode can be None to automatically switch between client and server based on reachability.
    pub async fn set_mode(&self, mode: impl Into<Option<Mode>>) -> ConnexaResult<()> {
        let mode = mode.into();
        self.connexa
            .send_result_request(|resp| DHTCommand::SetDHTMode { mode, resp })
            .await
    }

    /// Gets the current DHT mode
    pub async fn mode(&self) -> ConnexaResult<Mode> {
        self.connexa
            .send_result_request(|resp| DHTCommand::DHTMode { resp })
            .await
    }

    /// Adds an address to the routing table for a specific peer
    pub async fn add_address(&self, peer_id: PeerId, addr: Multiaddr) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| DHTCommand::AddAddress {
                peer_id,
                addr,
                resp,
            })
            .await
    }

    /// Removes an address from the routing table for a specific peer
    pub async fn remove_address(&self, peer_id: PeerId, addr: Multiaddr) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| DHTCommand::RemoveAddress {
                peer_id,
                addr,
                resp,
            })
            .await
    }

    /// Removes a peer from the routing table
    pub async fn remove_peer(&self, peer_id: PeerId) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| DHTCommand::RemovePeer { peer_id, resp })
            .await
    }

    /// Flushes any pending write-behind Kademlia record mutations to persistent storage.
    ///
    /// Call this before process or runtime shutdown if you need guaranteed durability, since the
    /// background flusher runs detached. Note that this is a no-op when Kademlia is backed by an
    /// in-memory or custom store without write-behind persistence.
    pub async fn flush_store(&self) -> ConnexaResult<()> {
        let handle = self
            .connexa
            .send_result_request(|resp| DHTCommand::FlushStore { resp })
            .await?;

        if let Some(handle) = handle {
            handle.flush().await?;
        }

        Ok(())
    }
}

pub trait ToRecordKey {
    fn to_record_key(self) -> RecordKey;
}

pub trait ToOptionalRecordKey {
    fn to_record_key(self) -> Option<RecordKey>;
}

#[cfg(feature = "cid")]
impl ToRecordKey for cid::Cid {
    fn to_record_key(self) -> RecordKey {
        self.hash().to_bytes().into()
    }
}

impl ToRecordKey for RecordKey {
    fn to_record_key(self) -> RecordKey {
        self
    }
}

impl ToRecordKey for &RecordKey {
    fn to_record_key(self) -> RecordKey {
        self.clone()
    }
}

impl ToRecordKey for String {
    fn to_record_key(self) -> RecordKey {
        self.into_bytes().into()
    }
}

impl ToRecordKey for &String {
    fn to_record_key(self) -> RecordKey {
        self.as_bytes().to_vec().into()
    }
}

impl ToRecordKey for &str {
    fn to_record_key(self) -> RecordKey {
        self.as_bytes().to_vec().into()
    }
}

impl ToRecordKey for Vec<u8> {
    fn to_record_key(self) -> RecordKey {
        self.into()
    }
}

impl ToRecordKey for &[u8] {
    fn to_record_key(self) -> RecordKey {
        self.to_vec().into()
    }
}

impl<const N: usize> ToRecordKey for [u8; N] {
    fn to_record_key(self) -> RecordKey {
        self.to_vec().into()
    }
}

impl ToRecordKey for Bytes {
    fn to_record_key(self) -> RecordKey {
        self.to_vec().into()
    }
}

impl<R: ToRecordKey> ToOptionalRecordKey for R {
    fn to_record_key(self) -> Option<RecordKey> {
        Some(self.to_record_key())
    }
}

impl<R: ToRecordKey> ToOptionalRecordKey for Option<R> {
    fn to_record_key(self) -> Option<RecordKey> {
        self.map(|r| r.to_record_key())
    }
}

impl ToOptionalRecordKey for () {
    fn to_record_key(self) -> Option<RecordKey> {
        None
    }
}
