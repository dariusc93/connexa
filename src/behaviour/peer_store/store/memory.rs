use crate::behaviour::peer_store::store::Store;
use crate::prelude::swarm::derive_prelude::ConnectionEstablished;
use crate::prelude::swarm::{AddressChange, ConnectionClosed, FromSwarm, NewExternalAddrOfPeer};
use futures::future::{Ready, ready};
use futures::{FutureExt, StreamExt};
use futures_timer::Delay;
use indexmap::{IndexMap, IndexSet};
use libp2p::swarm::ConnectionId;
use libp2p::{Multiaddr, PeerId};
use pollable_map::futures::FutureMap;
use std::task::{Context, Poll};
use std::time::Duration;

const CAPACITY_CAP: usize = 256;
const DEFAULT_EXPIRY: Duration = Duration::from_secs(60);

pub struct MemoryStore {
    peers: IndexMap<PeerId, IndexSet<Multiaddr>>,
    // Note: we do this to act as a "reference counter" to the same address connected to the peer
    //       before we proceed to mark the address for removal.
    connections: IndexMap<(PeerId, ConnectionId), Multiaddr>,
    persistent: IndexSet<(PeerId, Multiaddr)>,
    timer: FutureMap<(PeerId, Multiaddr), Delay>,
    expiry: Duration,
}

impl Default for MemoryStore {
    fn default() -> Self {
        Self::with_expiry(DEFAULT_EXPIRY)
    }
}

impl MemoryStore {
    pub fn with_expiry(expiry: Duration) -> Self {
        Self {
            peers: IndexMap::new(),
            connections: IndexMap::new(),
            persistent: IndexSet::new(),
            timer: FutureMap::new(),
            expiry,
        }
    }

    fn is_address_connected(&self, peer_id: &PeerId, addr: &Multiaddr) -> bool {
        self.connections
            .iter()
            .any(|((id, _), connected_addr)| id == peer_id && connected_addr == addr)
    }

    fn schedule_expiry_if_ephemeral(&mut self, peer_id: PeerId, addr: Multiaddr) {
        let key = (peer_id, addr);
        let stored = self
            .peers
            .get(&key.0)
            .is_some_and(|addrs| addrs.contains(&key.1));
        if stored && !self.is_address_connected(&key.0, &key.1) && !self.persistent.contains(&key) {
            self.timer.insert(key, Delay::new(self.expiry));
        }
    }
}

impl FromIterator<(PeerId, Multiaddr)> for MemoryStore {
    fn from_iter<T: IntoIterator<Item = (PeerId, Multiaddr)>>(iter: T) -> Self {
        let mut store = Self::default();
        for (peer_id, addr) in iter {
            store.persistent.insert((peer_id, addr.clone()));
            store.peers.entry(peer_id).or_default().insert(addr);
        }
        store
    }
}

// Note that we use this because the trait returns a future, which would allow the implementation to either use `async` to desugar to `fn -> impl Future`
// or allow custom futures (ie here we use `Ready` since this is in-memory and is expected to be ready). This, however, may change in the future.
// See https://github.com/rust-lang/rust/issues/121718 for more information
#[allow(refining_impl_trait)]
impl Store for MemoryStore {
    type Event = ();

    fn insert(&mut self, peer_id: PeerId, address: Multiaddr) -> Ready<std::io::Result<()>> {
        self.persistent.insert((peer_id, address.clone()));
        // remove cleanup timer since the address is manually stored.
        self.timer.remove(&(peer_id, address.clone()));

        let result = match self.peers.entry(peer_id).or_default().insert(address) {
            true => Ok(()),
            false => Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "address already exists",
            )),
        };
        ready(result)
    }

    fn remove(&mut self, peer_id: &PeerId) -> Ready<std::io::Result<Vec<Multiaddr>>> {
        let result = match self.peers.shift_remove(peer_id) {
            Some(list) => {
                for addr in &list {
                    self.persistent.shift_remove(&(*peer_id, addr.clone()));
                    self.timer.remove(&(*peer_id, addr.clone()));
                }
                Ok(Vec::from_iter(list))
            }
            None => Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "peer not found",
            )),
        };
        ready(result)
    }

    fn remove_address(
        &mut self,
        peer_id: &PeerId,
        address: &Multiaddr,
    ) -> Ready<std::io::Result<()>> {
        let Some(list) = self.peers.get_mut(peer_id) else {
            return ready(Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "peer not found",
            )));
        };

        if !list.shift_remove(address) {
            return ready(Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "address not found",
            )));
        }

        self.persistent.shift_remove(&(*peer_id, address.clone()));
        self.timer.remove(&(*peer_id, address.clone()));

        if list.is_empty() {
            self.peers.shift_remove(peer_id);
        }

        ready(Ok(()))
    }

    fn address(&self, peer_id: &PeerId) -> Ready<std::io::Result<Vec<Multiaddr>>> {
        let Some(addrs) = self.peers.get(peer_id).cloned() else {
            return ready(Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "peer not found",
            )));
        };
        ready(Ok(Vec::from_iter(addrs)))
    }

    fn list_all(&self) -> Ready<std::io::Result<Vec<(PeerId, Vec<Multiaddr>)>>> {
        let list = self
            .peers
            .iter()
            .map(|(peer_id, list)| {
                let list = Vec::from_iter(list.clone());
                (*peer_id, list)
            })
            .collect::<Vec<_>>();
        ready(Ok(list))
    }

    fn in_memory_address(&self, peer_id: &PeerId) -> Vec<Multiaddr> {
        self.peers
            .get(peer_id)
            .cloned()
            .map(Vec::from_iter)
            .unwrap_or_default()
    }

    fn on_swarm_event(&mut self, event: &FromSwarm) {
        match event {
            FromSwarm::NewExternalAddrOfPeer(NewExternalAddrOfPeer { peer_id, addr }) => {
                let addr = Multiaddr::clone(addr);
                self.peers.entry(*peer_id).or_default().insert(addr.clone());
                self.persistent.insert((*peer_id, addr.clone()));
                self.timer.remove(&(*peer_id, addr));
            }
            FromSwarm::ConnectionEstablished(ConnectionEstablished {
                peer_id,
                connection_id,
                endpoint,
                ..
            }) => {
                // Note: because we are adding the addresses from an established connection, we will not be persisting the address unless
                //       the address is added manually.
                let remote_addr = endpoint.get_remote_address().clone();
                self.connections
                    .insert((*peer_id, *connection_id), remote_addr.clone());

                self.peers
                    .entry(*peer_id)
                    .or_default()
                    .insert(remote_addr.clone());

                self.timer.remove(&(*peer_id, remote_addr));
                // TODO: determine if we should remove any failed addresses from the store to keep the entry up to date?
            }
            FromSwarm::AddressChange(AddressChange {
                peer_id,
                connection_id,
                old,
                new,
            }) => {
                let old_addr = old.get_remote_address().clone();
                let new_addr = new.get_remote_address().clone();

                self.connections
                    .insert((*peer_id, *connection_id), new_addr.clone());

                if old_addr != new_addr {
                    self.peers
                        .entry(*peer_id)
                        .or_default()
                        .insert(new_addr.clone());
                    self.timer.remove(&(*peer_id, new_addr));
                    self.schedule_expiry_if_ephemeral(*peer_id, old_addr);
                }
            }
            FromSwarm::ConnectionClosed(ConnectionClosed {
                connection_id,
                peer_id,
                endpoint,
                ..
            }) => {
                let remote_addr = self
                    .connections
                    .shift_remove(&(*peer_id, *connection_id))
                    .unwrap_or_else(|| endpoint.get_remote_address().clone());

                self.schedule_expiry_if_ephemeral(*peer_id, remote_addr);

                if self.connections.is_empty()
                    || (self.connections.capacity() > CAPACITY_CAP
                        && self.connections.len() < CAPACITY_CAP)
                {
                    self.connections.shrink_to_fit();
                }
            }
            _ => {}
        }
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Self::Event> {
        while let Poll::Ready(Some(((peer_id, addr), _))) = self.timer.poll_next_unpin(cx) {
            if self.persistent.contains(&(peer_id, addr.clone()))
                || self.is_address_connected(&peer_id, &addr)
            {
                continue;
            }
            if let Err(e) = self
                .remove_address(&peer_id, &addr)
                .now_or_never()
                .expect("future ready")
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::error!(%peer_id, %addr, error = %e, "failed to remove address from store");
            }
        }
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libp2p::core::ConnectedPoint;
    use libp2p::core::Endpoint;
    use libp2p::core::transport::PortUse;
    use std::num::NonZeroUsize;

    fn dialer_endpoint(addr: &Multiaddr) -> ConnectedPoint {
        ConnectedPoint::Dialer {
            address: addr.clone(),
            role_override: Endpoint::Dialer,
            port_use: PortUse::Reuse,
        }
    }

    fn connect(store: &mut MemoryStore, peer_id: PeerId, connection_id: ConnectionId, addr: &Multiaddr) {
        let endpoint = dialer_endpoint(addr);
        store.on_swarm_event(&FromSwarm::ConnectionEstablished(ConnectionEstablished {
            peer_id,
            connection_id,
            endpoint: &endpoint,
            failed_addresses: &[],
            other_established: 0,
        }));
    }

    fn disconnect(store: &mut MemoryStore, peer_id: PeerId, connection_id: ConnectionId, addr: &Multiaddr) {
        let endpoint = dialer_endpoint(addr);
        store.on_swarm_event(&FromSwarm::ConnectionClosed(ConnectionClosed {
            peer_id,
            connection_id,
            endpoint: &endpoint,
            cause: None,
            remaining_established: 0,
        }));
    }

    async fn poll_for(store: &mut MemoryStore, duration: Duration) {
        let mut delay = Delay::new(duration);
        futures::future::poll_fn(|cx| {
            let _ = store.poll(cx);
            delay.poll_unpin(cx)
        })
        .await;
        // One final poll after the delay finishes to drain any timers that fired at the boundary.
        let waker = futures::task::noop_waker();
        let mut cx = Context::from_waker(&waker);
        let _ = store.poll(&mut cx);
    }

    #[tokio::test]
    async fn persistence_is_tracked_per_peer_and_address() {
        let mut store = MemoryStore::with_expiry(Duration::from_millis(30));
        let peer_id = PeerId::random();
        let persistent_addr: Multiaddr = "/memory/1".parse().unwrap();
        let ephemeral_addr: Multiaddr = "/memory/2".parse().unwrap();

        store
            .insert(peer_id, persistent_addr.clone())
            .await
            .unwrap();

        let conn_id = ConnectionId::new_unchecked(1);
        connect(&mut store, peer_id, conn_id, &ephemeral_addr);
        disconnect(&mut store, peer_id, conn_id, &ephemeral_addr);

        poll_for(&mut store, Duration::from_millis(80)).await;

        assert_eq!(store.in_memory_address(&peer_id), vec![persistent_addr]);
    }

    #[tokio::test]
    async fn new_external_addr_cancels_pending_expiry() {
        let mut store = MemoryStore::with_expiry(Duration::from_millis(30));
        let peer_id = PeerId::random();
        let addr: Multiaddr = "/memory/1".parse().unwrap();
        let conn_id = ConnectionId::new_unchecked(1);

        connect(&mut store, peer_id, conn_id, &addr);
        disconnect(&mut store, peer_id, conn_id, &addr);

        // Promote the address to persistent before expiry fires.
        store.on_swarm_event(&FromSwarm::NewExternalAddrOfPeer(NewExternalAddrOfPeer {
            peer_id,
            addr: &addr,
        }));

        poll_for(&mut store, Duration::from_millis(80)).await;

        assert_eq!(store.in_memory_address(&peer_id), vec![addr]);
    }

    #[tokio::test]
    async fn remove_and_remove_address_cancel_pending_expiry() {
        let mut store = MemoryStore::with_expiry(Duration::from_millis(30));
        let peer_a = PeerId::random();
        let peer_b = PeerId::random();
        let addr_a: Multiaddr = "/memory/1".parse().unwrap();
        let addr_b: Multiaddr = "/memory/2".parse().unwrap();

        let conn_a = ConnectionId::new_unchecked(1);
        connect(&mut store, peer_a, conn_a, &addr_a);
        disconnect(&mut store, peer_a, conn_a, &addr_a);
        store.remove_address(&peer_a, &addr_a).await.unwrap();
        // Reconnect immediately; the cancelled timer must not evict the new connection.
        let conn_a2 = ConnectionId::new_unchecked(2);
        connect(&mut store, peer_a, conn_a2, &addr_a);

        let conn_b = ConnectionId::new_unchecked(3);
        connect(&mut store, peer_b, conn_b, &addr_b);
        disconnect(&mut store, peer_b, conn_b, &addr_b);
        store.remove(&peer_b).await.unwrap();
        let conn_b2 = ConnectionId::new_unchecked(4);
        connect(&mut store, peer_b, conn_b2, &addr_b);

        poll_for(&mut store, Duration::from_millis(80)).await;

        assert_eq!(store.in_memory_address(&peer_a), vec![addr_a]);
        assert_eq!(store.in_memory_address(&peer_b), vec![addr_b]);
    }

    #[tokio::test]
    async fn address_change_updates_connection_and_expires_old_address() {
        let mut store = MemoryStore::with_expiry(Duration::from_millis(30));
        let peer_id = PeerId::random();
        let old_addr: Multiaddr = "/memory/1".parse().unwrap();
        let new_addr: Multiaddr = "/memory/2".parse().unwrap();
        let conn_id = ConnectionId::new_unchecked(1);

        connect(&mut store, peer_id, conn_id, &old_addr);

        let old_ep = dialer_endpoint(&old_addr);
        let new_ep = dialer_endpoint(&new_addr);
        store.on_swarm_event(&FromSwarm::AddressChange(AddressChange {
            peer_id,
            connection_id: conn_id,
            old: &old_ep,
            new: &new_ep,
        }));

        // Both addresses exist immediately after AddressChange; old_addr is scheduled to expire.
        let addrs = store.in_memory_address(&peer_id);
        assert!(addrs.contains(&old_addr));
        assert!(addrs.contains(&new_addr));

        poll_for(&mut store, Duration::from_millis(80)).await;

        // old_addr expired, while active new_addr remains.
        assert_eq!(store.in_memory_address(&peer_id), vec![new_addr.clone()]);

        // Closing the connection now schedules expiry for new_addr.
        disconnect(&mut store, peer_id, conn_id, &new_addr);
        poll_for(&mut store, Duration::from_millis(80)).await;
        assert!(store.in_memory_address(&peer_id).is_empty());
    }

    #[tokio::test]
    async fn multiple_connections_to_same_address_refcount_expiry() {
        let mut store = MemoryStore::with_expiry(Duration::from_millis(30));
        let peer_id = PeerId::random();
        let addr: Multiaddr = "/memory/1".parse().unwrap();
        let conn1 = ConnectionId::new_unchecked(1);
        let conn2 = ConnectionId::new_unchecked(2);

        connect(&mut store, peer_id, conn1, &addr);
        let endpoint = dialer_endpoint(&addr);
        store.on_swarm_event(&FromSwarm::ConnectionEstablished(ConnectionEstablished {
            peer_id,
            connection_id: conn2,
            endpoint: &endpoint,
            failed_addresses: &[],
            other_established: NonZeroUsize::new(1).unwrap().get(),
        }));

        disconnect(&mut store, peer_id, conn1, &addr);
        poll_for(&mut store, Duration::from_millis(80)).await;
        assert_eq!(store.in_memory_address(&peer_id), vec![addr.clone()]);

        disconnect(&mut store, peer_id, conn2, &addr);
        poll_for(&mut store, Duration::from_millis(80)).await;
        assert!(store.in_memory_address(&peer_id).is_empty());
    }
}
