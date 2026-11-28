use std::borrow::Borrow;
use std::fmt::Debug;
use std::future::Future;
use std::hash::Hash;
use std::pin::Pin;
use std::task::{Context, Poll};

use indexmap::IndexMap;
use libp2p::core::Endpoint;
use libp2p::core::transport::PortUse;
use libp2p::core::upgrade::{InboundUpgrade, UpgradeInfo};
use libp2p::swarm::handler::{
    AddressChange, ConnectionEvent, DialUpgradeError, FullyNegotiatedInbound,
    FullyNegotiatedOutbound, InboundUpgradeSend, ListenUpgradeError, UpgradeInfoSend,
};
use libp2p::swarm::{
    ConnectionDenied, ConnectionHandler, ConnectionHandlerEvent, ConnectionId, FromSwarm,
    NetworkBehaviour, SubstreamProtocol, THandler, THandlerInEvent, THandlerOutEvent, ToSwarm,
};
use libp2p::{Multiaddr, PeerId, Stream};

/// A [`NetworkBehaviour`] that multiplexes a homogeneous collection of inner behaviours keyed by `K`.
///
/// The key set is fixed at construction time so that every per-connection [`HandlerMap`] maintains
/// a stable index mapping to its owning inner behaviour.
#[derive(Debug)]
pub struct BehaviourMap<K, B> {
    behaviours: IndexMap<K, B>,
    poll_offset: usize,
}

impl<K, B> Default for BehaviourMap<K, B> {
    fn default() -> Self {
        Self {
            behaviours: IndexMap::new(),
            poll_offset: 0,
        }
    }
}

impl<K, B> BehaviourMap<K, B>
where
    K: Eq + Hash,
{
    /// Creates a new [`BehaviourMap`] from an iterator of `(key, behaviour)` pairs.
    ///
    /// Preserves insertion order. If duplicate keys are supplied, the later entry replaces the
    /// earlier one.
    pub fn new(entries: impl IntoIterator<Item = (K, B)>) -> Self {
        Self {
            behaviours: IndexMap::from_iter(entries),
            poll_offset: 0,
        }
    }

    /// Returns the number of inner behaviours in the map.
    pub fn len(&self) -> usize {
        self.behaviours.len()
    }

    /// Returns `true` if the map contains no inner behaviours.
    pub fn is_empty(&self) -> bool {
        self.behaviours.is_empty()
    }

    /// Returns `true` if the map contains an entry for `key`.
    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: ?Sized + Hash + Eq,
    {
        self.behaviours.contains_key(key)
    }

    /// Returns a shared reference to the behaviour associated with `key`.
    pub fn get<Q>(&self, key: &Q) -> Option<&B>
    where
        K: Borrow<Q>,
        Q: ?Sized + Hash + Eq,
    {
        self.behaviours.get(key)
    }

    /// Returns a mutable reference to the behaviour associated with `key`.
    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut B>
    where
        K: Borrow<Q>,
        Q: ?Sized + Hash + Eq,
    {
        self.behaviours.get_mut(key)
    }

    /// Returns the first `(key, behaviour)` pair in insertion order, if any.
    pub fn first(&self) -> Option<(&K, &B)> {
        self.behaviours.first()
    }

    /// Returns a mutable reference to the first `(key, behaviour)` pair in insertion order, if any.
    pub fn first_mut(&mut self) -> Option<(&K, &mut B)> {
        self.behaviours.first_mut()
    }

    /// Iterates over all keys in insertion order.
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.behaviours.keys()
    }

    /// Iterates over all behaviours in insertion order.
    pub fn values(&self) -> impl Iterator<Item = &B> {
        self.behaviours.values()
    }

    /// Mutably iterates over all behaviours in insertion order.
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut B> {
        self.behaviours.values_mut()
    }

    /// Iterates over all `(key, behaviour)` pairs in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &B)> {
        self.behaviours.iter()
    }

    /// Mutably iterates over all `(key, behaviour)` pairs in insertion order.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&K, &mut B)> {
        self.behaviours.iter_mut()
    }
}

impl<K, B> FromIterator<(K, B)> for BehaviourMap<K, B>
where
    K: Eq + Hash,
{
    fn from_iter<T: IntoIterator<Item = (K, B)>>(iter: T) -> Self {
        Self::new(iter)
    }
}

impl<K, B> NetworkBehaviour for BehaviourMap<K, B>
where
    K: Eq + Hash + Clone + Send + 'static,
    B: NetworkBehaviour,
{
    type ConnectionHandler = HandlerMap<B::ConnectionHandler>;
    type ToSwarm = (K, B::ToSwarm);

    fn handle_pending_inbound_connection(
        &mut self,
        connection_id: ConnectionId,
        local_addr: &Multiaddr,
        remote_addr: &Multiaddr,
    ) -> Result<(), ConnectionDenied> {
        for behaviour in self.behaviours.values_mut() {
            behaviour.handle_pending_inbound_connection(connection_id, local_addr, remote_addr)?;
        }
        Ok(())
    }

    fn handle_established_inbound_connection(
        &mut self,
        connection_id: ConnectionId,
        peer: PeerId,
        local_addr: &Multiaddr,
        remote_addr: &Multiaddr,
    ) -> Result<THandler<Self>, ConnectionDenied> {
        let mut handlers = Vec::with_capacity(self.behaviours.len());
        for behaviour in self.behaviours.values_mut() {
            handlers.push(behaviour.handle_established_inbound_connection(
                connection_id,
                peer,
                local_addr,
                remote_addr,
            )?);
        }
        Ok(HandlerMap::new(handlers))
    }

    fn handle_pending_outbound_connection(
        &mut self,
        connection_id: ConnectionId,
        maybe_peer: Option<PeerId>,
        addresses: &[Multiaddr],
        effective_role: Endpoint,
    ) -> Result<Vec<Multiaddr>, ConnectionDenied> {
        let mut discovered = Vec::new();
        for behaviour in self.behaviours.values_mut() {
            discovered.extend(behaviour.handle_pending_outbound_connection(
                connection_id,
                maybe_peer,
                addresses,
                effective_role,
            )?);
        }
        Ok(discovered)
    }

    fn handle_established_outbound_connection(
        &mut self,
        connection_id: ConnectionId,
        peer: PeerId,
        addr: &Multiaddr,
        role_override: Endpoint,
        port_use: PortUse,
    ) -> Result<THandler<Self>, ConnectionDenied> {
        let mut handlers = Vec::with_capacity(self.behaviours.len());
        for behaviour in self.behaviours.values_mut() {
            handlers.push(behaviour.handle_established_outbound_connection(
                connection_id,
                peer,
                addr,
                role_override,
                port_use,
            )?);
        }
        Ok(HandlerMap::new(handlers))
    }

    fn on_swarm_event(&mut self, event: FromSwarm) {
        for behaviour in self.behaviours.values_mut() {
            behaviour.on_swarm_event(event);
        }
    }

    fn on_connection_handler_event(
        &mut self,
        peer_id: PeerId,
        connection_id: ConnectionId,
        event: THandlerOutEvent<Self>,
    ) {
        let (index, event) = event;
        if let Some((_, behaviour)) = self.behaviours.get_index_mut(index) {
            behaviour.on_connection_handler_event(peer_id, connection_id, event);
        }
    }

    fn poll(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<ToSwarm<Self::ToSwarm, THandlerInEvent<Self>>> {
        let len = self.behaviours.len();
        if len == 0 {
            return Poll::Pending;
        }

        for i in 0..len {
            let index = (self.poll_offset + i) % len;
            let (key, behaviour) = self
                .behaviours
                .get_index_mut(index)
                .expect("index is within bounds");

            if let Poll::Ready(event) = behaviour.poll(cx) {
                self.poll_offset = (index + 1) % len;
                let event = event
                    .map_out(|out| (key.clone(), out))
                    .map_in(|in_ev| (index, in_ev));
                return Poll::Ready(event);
            }
        }

        Poll::Pending
    }
}

/// [`ConnectionHandler`] paired with [`BehaviourMap`], multiplexing `N` homogeneous handlers.
#[derive(Debug)]
pub struct HandlerMap<H> {
    handlers: Vec<H>,
    poll_offset: usize,
    close_index: usize,
}

impl<H> HandlerMap<H> {
    fn new(handlers: Vec<H>) -> Self {
        Self {
            handlers,
            poll_offset: 0,
            close_index: 0,
        }
    }
}

impl<H> ConnectionHandler for HandlerMap<H>
where
    H: ConnectionHandler,
{
    type FromBehaviour = (usize, H::FromBehaviour);
    type ToBehaviour = (usize, H::ToBehaviour);
    type InboundProtocol = SelectManyUpgrade<H::InboundProtocol>;
    type OutboundProtocol = H::OutboundProtocol;
    type InboundOpenInfo = Vec<H::InboundOpenInfo>;
    type OutboundOpenInfo = (usize, H::OutboundOpenInfo);

    fn listen_protocol(&self) -> SubstreamProtocol<Self::InboundProtocol, Self::InboundOpenInfo> {
        let mut upgrades = Vec::with_capacity(self.handlers.len());
        let mut infos = Vec::with_capacity(self.handlers.len());
        let mut max_timeout = None;

        for handler in &self.handlers {
            let proto = handler.listen_protocol();
            let timeout = *proto.timeout();
            max_timeout = Some(match max_timeout {
                Some(current) => std::cmp::max(current, timeout),
                None => timeout,
            });
            let (upgrade, info) = proto.into_upgrade();
            upgrades.push(upgrade);
            infos.push(info);
        }

        let protocol = SubstreamProtocol::new(SelectManyUpgrade::new(upgrades), infos);
        match max_timeout {
            Some(timeout) => protocol.with_timeout(timeout),
            None => protocol,
        }
    }

    fn on_behaviour_event(&mut self, event: Self::FromBehaviour) {
        let (index, event) = event;
        if let Some(handler) = self.handlers.get_mut(index) {
            handler.on_behaviour_event(event);
        }
    }

    fn connection_keep_alive(&self) -> bool {
        self.handlers
            .iter()
            .any(ConnectionHandler::connection_keep_alive)
    }

    fn poll(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<
        ConnectionHandlerEvent<Self::OutboundProtocol, Self::OutboundOpenInfo, Self::ToBehaviour>,
    > {
        let len = self.handlers.len();
        if len == 0 {
            return Poll::Pending;
        }

        for i in 0..len {
            let index = (self.poll_offset + i) % len;
            if let Poll::Ready(event) = self.handlers[index].poll(cx) {
                self.poll_offset = (index + 1) % len;
                let event = event
                    .map_outbound_open_info(|info| (index, info))
                    .map_custom(|ev| (index, ev));
                return Poll::Ready(event);
            }
        }

        Poll::Pending
    }

    fn poll_close(&mut self, cx: &mut Context<'_>) -> Poll<Option<Self::ToBehaviour>> {
        while self.close_index < self.handlers.len() {
            let index = self.close_index;
            match self.handlers[index].poll_close(cx) {
                Poll::Ready(Some(event)) => return Poll::Ready(Some((index, event))),
                Poll::Ready(None) => self.close_index += 1,
                Poll::Pending => return Poll::Pending,
            }
        }
        Poll::Ready(None)
    }

    fn on_connection_event(
        &mut self,
        event: ConnectionEvent<
            Self::InboundProtocol,
            Self::OutboundProtocol,
            Self::InboundOpenInfo,
            Self::OutboundOpenInfo,
        >,
    ) {
        match event {
            ConnectionEvent::FullyNegotiatedInbound(FullyNegotiatedInbound {
                protocol: (index, protocol),
                mut info,
            }) => {
                if let Some(handler) = self.handlers.get_mut(index) {
                    let inner_info = info.swap_remove(index);
                    handler.on_connection_event(ConnectionEvent::FullyNegotiatedInbound(
                        FullyNegotiatedInbound {
                            protocol,
                            info: inner_info,
                        },
                    ));
                }
            }
            ConnectionEvent::FullyNegotiatedOutbound(FullyNegotiatedOutbound {
                protocol,
                info: (index, info),
            }) => {
                if let Some(handler) = self.handlers.get_mut(index) {
                    handler.on_connection_event(ConnectionEvent::FullyNegotiatedOutbound(
                        FullyNegotiatedOutbound { protocol, info },
                    ));
                }
            }
            ConnectionEvent::AddressChange(AddressChange { new_address }) => {
                for handler in &mut self.handlers {
                    handler.on_connection_event(ConnectionEvent::AddressChange(AddressChange {
                        new_address,
                    }));
                }
            }
            ConnectionEvent::DialUpgradeError(DialUpgradeError {
                info: (index, info),
                error,
            }) => {
                if let Some(handler) = self.handlers.get_mut(index) {
                    handler.on_connection_event(ConnectionEvent::DialUpgradeError(
                        DialUpgradeError { info, error },
                    ));
                }
            }
            ConnectionEvent::ListenUpgradeError(ListenUpgradeError {
                mut info,
                error: (index, error),
            }) => {
                if let Some(handler) = self.handlers.get_mut(index) {
                    let inner_info = info.swap_remove(index);
                    handler.on_connection_event(ConnectionEvent::ListenUpgradeError(
                        ListenUpgradeError {
                            info: inner_info,
                            error,
                        },
                    ));
                }
            }
            ConnectionEvent::LocalProtocolsChange(change) => {
                for handler in &mut self.handlers {
                    handler
                        .on_connection_event(ConnectionEvent::LocalProtocolsChange(change.clone()));
                }
            }
            ConnectionEvent::RemoteProtocolsChange(change) => {
                for handler in &mut self.handlers {
                    handler.on_connection_event(ConnectionEvent::RemoteProtocolsChange(
                        change.clone(),
                    ));
                }
            }
            _ => {}
        }
    }
}

/// Protocol identifier tagged with the slot index of its owning handler in [`HandlerMap`].
#[derive(Debug, Clone)]
pub struct IndexedProtocol<P> {
    index: usize,
    protocol: P,
}

impl<P: AsRef<str>> AsRef<str> for IndexedProtocol<P> {
    fn as_ref(&self) -> &str {
        self.protocol.as_ref()
    }
}

/// N-way inbound upgrade combining `Vec<U>`, tagging outputs and errors with the selected index.
#[derive(Debug, Clone)]
pub struct SelectManyUpgrade<U> {
    upgrades: Vec<U>,
}

impl<U> SelectManyUpgrade<U> {
    fn new(upgrades: Vec<U>) -> Self {
        Self { upgrades }
    }
}

impl<U> UpgradeInfo for SelectManyUpgrade<U>
where
    U: UpgradeInfoSend,
{
    type Info = IndexedProtocol<U::Info>;
    type InfoIter = std::vec::IntoIter<Self::Info>;

    fn protocol_info(&self) -> Self::InfoIter {
        let mut protocols = Vec::new();
        for (index, upgrade) in self.upgrades.iter().enumerate() {
            for protocol in upgrade.protocol_info() {
                protocols.push(IndexedProtocol { index, protocol });
            }
        }
        protocols.into_iter()
    }
}

/// Future returned by [`SelectManyUpgrade::upgrade_inbound`].
pub struct IndexedUpgradeFuture<F> {
    index: usize,
    future: Pin<Box<F>>,
}

impl<F, O, E> Future for IndexedUpgradeFuture<F>
where
    F: Future<Output = Result<O, E>>,
{
    type Output = Result<(usize, O), (usize, E)>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let index = self.index;
        match self.future.as_mut().poll(cx) {
            Poll::Ready(Ok(out)) => Poll::Ready(Ok((index, out))),
            Poll::Ready(Err(err)) => Poll::Ready(Err((index, err))),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<U> InboundUpgrade<Stream> for SelectManyUpgrade<U>
where
    U: InboundUpgradeSend,
{
    type Output = (usize, U::Output);
    type Error = (usize, U::Error);
    type Future = IndexedUpgradeFuture<U::Future>;

    fn upgrade_inbound(mut self, socket: Stream, info: Self::Info) -> Self::Future {
        let IndexedProtocol { index, protocol } = info;
        let upgrade = self.upgrades.swap_remove(index);
        IndexedUpgradeFuture {
            index,
            future: Box::pin(upgrade.upgrade_inbound(socket, protocol)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(
        not(target_arch = "wasm32"),
        feature = "request-response",
        feature = "noise",
        feature = "yamux"
    ))]
    use crate::behaviour::request_response::{self, RequestResponseConfig};
    #[cfg(all(
        not(target_arch = "wasm32"),
        feature = "request-response",
        feature = "noise",
        feature = "yamux"
    ))]
    use futures::StreamExt;
    #[cfg(all(
        not(target_arch = "wasm32"),
        feature = "request-response",
        feature = "noise",
        feature = "yamux"
    ))]
    use libp2p::core::muxing::StreamMuxerBox;
    #[cfg(all(
        not(target_arch = "wasm32"),
        feature = "request-response",
        feature = "noise",
        feature = "yamux"
    ))]
    use libp2p::core::transport::MemoryTransport;
    #[cfg(all(
        not(target_arch = "wasm32"),
        feature = "request-response",
        feature = "noise",
        feature = "yamux"
    ))]
    use libp2p::core::upgrade::Version;
    #[cfg(all(
        not(target_arch = "wasm32"),
        feature = "request-response",
        feature = "noise",
        feature = "yamux"
    ))]
    use libp2p::multiaddr::Protocol;
    #[cfg(all(
        not(target_arch = "wasm32"),
        feature = "request-response",
        feature = "noise",
        feature = "yamux"
    ))]
    use libp2p::swarm::SwarmEvent;
    #[cfg(all(
        not(target_arch = "wasm32"),
        feature = "request-response",
        feature = "noise",
        feature = "yamux"
    ))]
    use libp2p::{StreamProtocol, Swarm, SwarmBuilder, Transport, noise, yamux};

    #[test]
    fn map_accessors_preserve_insertion_order() {
        let mut map = BehaviourMap::new([
            ("first", crate::behaviour::dummy::Behaviour),
            ("second", crate::behaviour::dummy::Behaviour),
        ]);

        assert_eq!(map.len(), 2);
        assert!(!map.is_empty());
        assert!(map.contains_key("first"));
        assert!(!map.contains_key("missing"));
        assert_eq!(map.first().map(|(k, _)| *k), Some("first"));
        assert_eq!(map.first_mut().map(|(k, _)| *k), Some("first"));
        assert_eq!(
            map.keys().copied().collect::<Vec<_>>(),
            vec!["first", "second"]
        );
        assert!(map.get("second").is_some());
        assert!(map.get_mut("second").is_some());
    }

    #[cfg(all(
        not(target_arch = "wasm32"),
        feature = "request-response",
        feature = "noise",
        feature = "yamux"
    ))]
    async fn spawn_rr_map_node(
        protocols: &[&str],
    ) -> Swarm<BehaviourMap<StreamProtocol, request_response::Behaviour>> {
        let entries: Vec<_> = protocols
            .iter()
            .map(|proto| {
                let sp = StreamProtocol::try_from_owned((*proto).to_string()).unwrap();
                let behaviour =
                    request_response::Behaviour::new(RequestResponseConfig::new(*proto));
                (sp, behaviour)
            })
            .collect();

        let mut swarm = SwarmBuilder::with_new_identity()
            .with_tokio()
            .with_other_transport(|k| {
                let auth_upgrade = noise::Config::new(k)?;
                let multiplex_upgrade = yamux::Config::default();
                let transport = MemoryTransport::new()
                    .upgrade(Version::V1)
                    .authenticate(auth_upgrade)
                    .multiplex(multiplex_upgrade)
                    .map(|(peer, muxer), _| (peer, StreamMuxerBox::new(muxer)))
                    .boxed();
                Ok(transport)
            })
            .unwrap()
            .with_behaviour(|_| Ok(BehaviourMap::new(entries)))
            .unwrap()
            .build();

        let id = swarm
            .listen_on(Multiaddr::empty().with(Protocol::Memory(0)))
            .expect("valid listener");

        if let SwarmEvent::NewListenAddr { listener_id, .. } =
            swarm.next().await.expect("swarm active")
        {
            assert_eq!(listener_id, id);
        }

        swarm
    }

    #[cfg(all(
        not(target_arch = "wasm32"),
        feature = "request-response",
        feature = "noise",
        feature = "yamux"
    ))]
    #[tokio::test]
    async fn routes_multiple_request_response_protocols() {
        let protocols = [
            "/connexa/map-test/0",
            "/connexa/map-test/1",
            "/connexa/map-test/2",
            "/connexa/map-test/3",
            "/connexa/map-test/4",
            "/connexa/map-test/5",
            "/connexa/map-test/6",
            "/connexa/map-test/7",
            "/connexa/map-test/8",
            "/connexa/map-test/9",
            "/connexa/map-test/10",
            "/connexa/map-test/11",
        ];

        let mut node_a = spawn_rr_map_node(&protocols).await;
        let mut node_b = spawn_rr_map_node(&protocols).await;

        let peer_a = *node_a.local_peer_id();
        let peer_b = *node_b.local_peer_id();
        let addr_b = node_b.listeners().next().unwrap().clone();
        node_a.add_peer_address(peer_b, addr_b);

        for (i, proto) in protocols.iter().enumerate() {
            let sp = StreamProtocol::try_from_owned((*proto).to_string()).unwrap();
            let req_body = format!("req-{i}");
            let expected_resp = format!("resp-{i}");

            let mut listener = node_b
                .behaviour_mut()
                .get_mut(&sp)
                .expect("protocol registered on node B")
                .subscribe();
            let mut resp_fut = node_a
                .behaviour_mut()
                .get_mut(&sp)
                .expect("protocol registered on node A")
                .send_request(peer_b, req_body.clone());

            let mut got_req = false;
            let mut got_resp = false;

            loop {
                tokio::select! {
                    _ = node_a.select_next_some() => {},
                    _ = node_b.select_next_some() => {},
                    Some((sender, id, body)) = listener.next() => {
                        assert_eq!(sender, peer_a);
                        assert_eq!(body, req_body);
                        got_req = true;
                        node_b
                            .behaviour_mut()
                            .get_mut(&sp)
                            .unwrap()
                            .send_response(peer_a, id, expected_resp.clone())
                            .expect("response sent");
                    }
                    resp = &mut resp_fut => {
                        assert_eq!(resp.expect("valid response"), expected_resp);
                        got_resp = true;
                    }
                }

                if got_req && got_resp {
                    break;
                }
            }
        }
    }

    #[cfg(all(
        not(target_arch = "wasm32"),
        feature = "request-response",
        feature = "noise",
        feature = "yamux"
    ))]
    #[tokio::test]
    async fn empty_behaviour_map_connects_cleanly() {
        let mut node_a = spawn_rr_map_node(&[]).await;
        let mut node_b = spawn_rr_map_node(&[]).await;

        let peer_b = *node_b.local_peer_id();
        let addr_b = node_b.listeners().next().unwrap().clone();
        node_a.dial(addr_b).unwrap();

        let mut a_connected = false;
        let mut b_connected = false;

        loop {
            tokio::select! {
                ev = node_a.select_next_some() => {
                    if let SwarmEvent::ConnectionEstablished { peer_id, .. } = ev {
                        assert_eq!(peer_id, peer_b);
                        a_connected = true;
                    }
                }
                ev = node_b.select_next_some() => {
                    if let SwarmEvent::ConnectionEstablished { .. } = ev {
                        b_connected = true;
                    }
                }
            }

            if a_connected && b_connected {
                break;
            }
        }
    }
}
