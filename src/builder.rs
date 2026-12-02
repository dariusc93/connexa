mod executor;
pub(crate) mod transport;

#[cfg(all(feature = "dns", target_arch = "wasm32"))]
pub(crate) mod dns_websys;

#[cfg(feature = "kad")]
use crate::behaviour::kad_store::{
    KadStore, RecordPersistence, WriteBehindConfig, WriteBehindStore,
};
#[cfg(feature = "request-response")]
use crate::behaviour::request_response::RequestResponseConfig;
#[cfg(feature = "dns")]
use crate::builder::transport::DnsResolver;
use crate::builder::transport::{
    TTransport, TransportConfig, TryIntoTransport, build_other_transport,
};
use crate::error::{ConnexaResult, Error};
use crate::handle::Connexa;
use crate::keystore::{Keychain, Keystore, store::memory::MemoryKeystore};
#[cfg(all(feature = "identify", feature = "kad"))]
use crate::multiaddr_ext::MultiaddrExt;
#[cfg(all(feature = "identify", feature = "kad"))]
use crate::prelude::Multiaddr;
use crate::prelude::PeerId;
use crate::task::ConnexaTask;
use crate::{
    TEventCallback, TPollableCallback, TPreloadCallback, TSwarmEventCallback, TTaskCallback,
    behaviour,
};
use executor::ConnexaExecutor;
#[cfg(feature = "kad")]
use futures::future::BoxFuture;
#[cfg(feature = "autonat")]
use libp2p::autonat::v1::Config as AutonatV1Config;
#[cfg(feature = "autonat")]
use libp2p::autonat::v2::client::Config as AutonatV2ClientConfig;
#[cfg(feature = "floodsub")]
use libp2p::floodsub::Config as FloodsubConfig;
#[cfg(feature = "identify")]
use libp2p::identify::Config as IdentifyConfig;
use libp2p::identity::Keypair;
#[cfg(feature = "kad")]
use libp2p::kad::{
    Config as KadConfig,
    store::{MemoryStoreConfig as KadMemoryStoreConfig, RecordStore},
};
#[cfg(feature = "ping")]
use libp2p::ping::Config as PingConfig;
#[cfg(feature = "pnet")]
#[cfg(not(target_arch = "wasm32"))]
use libp2p::pnet::PreSharedKey;
#[cfg(feature = "relay")]
use libp2p::relay::Config as RelayServerConfig;
use libp2p::swarm::{NetworkBehaviour, SwarmEvent};
use libp2p::{Swarm, Transport};
use libp2p_connection_limits::ConnectionLimits;
use std::fmt::Debug;
use std::task::{Context, Poll};
// Since this used for quic duration, we will feature gate it to satisfy lint
use crate::behaviour::peer_store::store::Store;
use crate::behaviour::peer_store::store::memory::MemoryStore;
use std::any::Any;
#[cfg(feature = "quic")]
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;
use tracing::{Instrument, Span};

#[derive(Debug, Copy, Clone)]
pub enum FileDescLimit {
    Max,
    Custom(u64),
}

/// Buffer sizes for event listener channels created by the background task.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct ListenerBufferConfig {
    /// Buffer size for swarm event listener channels.
    pub swarm: usize,
    /// Buffer size for gossipsub event listener channels.
    #[cfg(feature = "gossipsub")]
    pub gossipsub: usize,
    /// Buffer size for floodsub event listener channels.
    #[cfg(feature = "floodsub")]
    pub floodsub: usize,
    /// Buffer size for DHT event listener and streaming query channels.
    #[cfg(feature = "kad")]
    pub dht: usize,
}

impl Default for ListenerBufferConfig {
    fn default() -> Self {
        Self {
            swarm: 50,
            #[cfg(feature = "gossipsub")]
            gossipsub: 50,
            #[cfg(feature = "floodsub")]
            floodsub: 50,
            #[cfg(feature = "kad")]
            dht: 64,
        }
    }
}

impl ListenerBufferConfig {
    /// Sets the buffer size for swarm event listener channels.
    pub fn with_swarm(mut self, size: usize) -> Self {
        self.swarm = size;
        self
    }

    /// Sets the buffer size for gossipsub event listener channels.
    #[cfg(feature = "gossipsub")]
    pub fn with_gossipsub(mut self, size: usize) -> Self {
        self.gossipsub = size;
        self
    }

    /// Sets the buffer size for floodsub event listener channels.
    #[cfg(feature = "floodsub")]
    pub fn with_floodsub(mut self, size: usize) -> Self {
        self.floodsub = size;
        self
    }

    /// Sets the buffer size for DHT event listener and streaming query channels.
    #[cfg(feature = "kad")]
    pub fn with_dht(mut self, size: usize) -> Self {
        self.dht = size;
        self
    }
}

/// Predicate type used by [`IdentifyKadAddressFilter::Custom`].
#[cfg(all(feature = "identify", feature = "kad"))]
pub type IdentifyKadAddressFilterFn = Box<dyn Fn(&PeerId, &Multiaddr) -> bool + Send + Sync>;

/// Controls which addresses received from Identify are automatically added to Kademlia.
#[cfg(all(feature = "identify", feature = "kad"))]
#[derive(Default)]
pub enum IdentifyKadAddressFilter {
    /// Add all listen addresses reported by Identify.
    #[default]
    All,
    /// Only add public addresses (excluding loopback, private, and unspecified addresses).
    PublicOnly,
    /// Do not automatically add addresses from Identify to Kademlia.
    None,
    /// Only add addresses accepted by a custom predicate.
    Custom(IdentifyKadAddressFilterFn),
}

#[cfg(all(feature = "identify", feature = "kad"))]
impl IdentifyKadAddressFilter {
    /// Creates a custom address filter predicate.
    pub fn custom<F>(f: F) -> Self
    where
        F: Fn(&PeerId, &Multiaddr) -> bool + Send + Sync + 'static,
    {
        Self::Custom(Box::new(f))
    }

    pub(crate) fn allows(&self, peer_id: &PeerId, addr: &Multiaddr) -> bool {
        match self {
            Self::All => true,
            Self::PublicOnly => addr.is_public(),
            Self::None => false,
            Self::Custom(f) => f(peer_id, addr),
        }
    }
}

#[allow(clippy::large_enum_variant)]
enum Identity {
    Explicit(Keypair),
    FromKeychain { label: String, create: bool },
}

type CustomBehaviourFn<B> = Box<dyn FnOnce(&Keypair) -> ConnexaResult<B>>;
type CustomTransportFn = Box<dyn FnOnce(&Keypair) -> ConnexaResult<TTransport>>;
#[cfg(feature = "webrtc")]
#[cfg(not(target_arch = "wasm32"))]
type WebRtcCertFn = Box<dyn FnOnce(&Keypair) -> std::io::Result<String>>;
#[cfg(feature = "websocket")]
#[cfg(not(target_arch = "wasm32"))]
type WebSocketCertFn = Box<dyn FnOnce(&Keypair) -> std::io::Result<(Vec<String>, String)>>;

pub struct ConnexaBuilder<
    B = behaviour::dummy::Behaviour,
    Ctx = (),
    Cmd = (),
    S = MemoryStore,
    K = MemoryKeystore,
> where
    B: NetworkBehaviour,
    S: Store,
    K: Keystore,
{
    identity: Identity,
    keychain: Keychain<K>,
    span: Option<Span>,
    context: Ctx,
    custom_behaviour: Option<CustomBehaviourFn<B>>,
    file_descriptor_limits: Option<FileDescLimit>,
    listener_buffers: ListenerBufferConfig,
    #[cfg(all(feature = "identify", feature = "kad"))]
    identify_kad_address_filter: IdentifyKadAddressFilter,
    custom_task_callback: Option<TTaskCallback<B, Ctx, Cmd, S, K>>,
    custom_event_callback: Option<TEventCallback<B, Ctx, S, K>>,
    swarm_event_callback: Option<TSwarmEventCallback<B, Ctx, S, K>>,
    preload_callback: Option<TPreloadCallback<B, Ctx, S, K>>,
    custom_pollable_callback: Option<TPollableCallback<B, Ctx, S, K>>,
    config: Config<S>,
    swarm_config: Box<dyn FnOnce(libp2p::swarm::Config) -> libp2p::swarm::Config>,
    transport_config: TransportConfig,
    custom_transport: Option<CustomTransportFn>,
    #[cfg(feature = "webrtc")]
    #[cfg(not(target_arch = "wasm32"))]
    webrtc_cert: Option<WebRtcCertFn>,
    #[cfg(feature = "websocket")]
    #[cfg(not(target_arch = "wasm32"))]
    websocket_cert: Option<WebSocketCertFn>,
    protocols: Protocols,
}

fn preserve_callback<Old: 'static, New: 'static>(cb: Option<Old>, name: &str) -> Option<New> {
    let cb = cb?;
    match (Box::new(cb) as Box<dyn Any>).downcast::<New>() {
        Ok(preserved) => Some(*preserved),
        Err(_) => {
            tracing::warn!(
                callback = name,
                "builder type changed after registering callback, resetting it"
            );
            None
        }
    }
}

#[cfg(feature = "gossipsub")]
type GossipsubConfigFn = Box<
    dyn FnOnce(
        &Keypair,
        libp2p::gossipsub::ConfigBuilder,
    ) -> (
        libp2p::gossipsub::ConfigBuilder,
        libp2p::gossipsub::MessageAuthenticity,
    ),
>;

#[cfg(feature = "kad")]
type KadStoreFactory = Box<dyn FnOnce(PeerId) -> KadStore>;

#[cfg(feature = "kad")]
type KadStoreHydrateFn = Box<
    dyn FnOnce(
        PeerId,
        KadMemoryStoreConfig,
    ) -> BoxFuture<'static, ConnexaResult<(KadStore, BoxFuture<'static, ()>)>>,
>;

#[cfg(feature = "kad")]
pub(crate) enum KadStoreConfig {
    Memory,
    Custom(KadStoreFactory),
    Persistence(KadStoreHydrateFn),
}

pub(crate) struct Config<S: Store> {
    #[cfg(feature = "kad")]
    pub kademlia_config: (String, Box<dyn FnOnce(KadConfig) -> KadConfig>),
    #[cfg(feature = "kad")]
    pub kademlia_store_config: Box<dyn FnOnce(KadMemoryStoreConfig) -> KadMemoryStoreConfig>,
    #[cfg(feature = "kad")]
    pub kademlia_store_factory: KadStoreConfig,
    #[cfg(feature = "kad")]
    pub kademlia_store: Option<KadStore>,
    #[cfg(feature = "gossipsub")]
    pub gossipsub_config: Option<GossipsubConfigFn>,
    #[cfg(feature = "gossipsub")]
    pub gossipsub_validate_messages: bool,
    #[cfg(feature = "gossipsub")]
    pub gossipsub: Option<(
        libp2p::gossipsub::Config,
        libp2p::gossipsub::MessageAuthenticity,
    )>,
    #[cfg(feature = "floodsub")]
    pub floodsub_config: Box<dyn FnOnce(FloodsubConfig) -> FloodsubConfig>,
    #[cfg(feature = "ping")]
    pub ping_config: Box<dyn FnOnce(PingConfig) -> PingConfig>,
    #[cfg(feature = "autonat")]
    pub autonat_v1_config: Box<dyn FnOnce(AutonatV1Config) -> AutonatV1Config>,
    #[cfg(feature = "autonat")]
    pub autonat_v2_client_config: Box<dyn FnOnce(AutonatV2ClientConfig) -> AutonatV2ClientConfig>,
    #[cfg(feature = "relay")]
    pub relay_server_config: Box<dyn FnOnce(RelayServerConfig) -> RelayServerConfig>,
    #[cfg(feature = "relay")]
    pub autorelay_config:
        Box<dyn FnOnce(behaviour::autorelay::Config) -> behaviour::autorelay::Config>,
    #[cfg(feature = "identify")]
    pub identify_config: (String, Box<dyn FnOnce(IdentifyConfig) -> IdentifyConfig>),
    #[cfg(feature = "request-response")]
    pub request_response_config: Vec<RequestResponseConfig>,
    pub allow_list: Vec<PeerId>,
    pub deny_list: Vec<PeerId>,
    pub connection_limits: Box<dyn FnOnce(ConnectionLimits) -> ConnectionLimits>,
    pub peer_store: Option<S>,
}

impl<S: Store> Config<S> {
    fn with_peer_store<NewS: Store>(self, store: NewS) -> Config<NewS> {
        Config {
            #[cfg(feature = "kad")]
            kademlia_config: self.kademlia_config,
            #[cfg(feature = "kad")]
            kademlia_store_config: self.kademlia_store_config,
            #[cfg(feature = "kad")]
            kademlia_store_factory: self.kademlia_store_factory,
            #[cfg(feature = "kad")]
            kademlia_store: self.kademlia_store,
            #[cfg(feature = "gossipsub")]
            gossipsub_config: self.gossipsub_config,
            #[cfg(feature = "gossipsub")]
            gossipsub_validate_messages: self.gossipsub_validate_messages,
            #[cfg(feature = "gossipsub")]
            gossipsub: self.gossipsub,
            #[cfg(feature = "floodsub")]
            floodsub_config: self.floodsub_config,
            #[cfg(feature = "ping")]
            ping_config: self.ping_config,
            #[cfg(feature = "autonat")]
            autonat_v1_config: self.autonat_v1_config,
            #[cfg(feature = "autonat")]
            autonat_v2_client_config: self.autonat_v2_client_config,
            #[cfg(feature = "relay")]
            relay_server_config: self.relay_server_config,
            #[cfg(feature = "relay")]
            autorelay_config: self.autorelay_config,
            #[cfg(feature = "identify")]
            identify_config: self.identify_config,
            #[cfg(feature = "request-response")]
            request_response_config: self.request_response_config,
            allow_list: self.allow_list,
            deny_list: self.deny_list,
            connection_limits: self.connection_limits,
            peer_store: Some(store),
        }
    }
}

impl<S: Store> Default for Config<S> {
    fn default() -> Self {
        Self {
            #[cfg(feature = "kad")]
            kademlia_config: ("/ipfs/kad/1.0.0".to_string(), Box::new(|config| config)),
            #[cfg(feature = "kad")]
            kademlia_store_config: Box::new(|config| config),
            #[cfg(feature = "kad")]
            kademlia_store_factory: KadStoreConfig::Memory,
            #[cfg(feature = "kad")]
            kademlia_store: None,
            #[cfg(feature = "gossipsub")]
            gossipsub_config: None,
            #[cfg(feature = "gossipsub")]
            gossipsub_validate_messages: false,
            #[cfg(feature = "gossipsub")]
            gossipsub: None,
            #[cfg(feature = "floodsub")]
            floodsub_config: Box::new(|config| config),
            #[cfg(feature = "ping")]
            ping_config: Box::new(|config| config),
            #[cfg(feature = "autonat")]
            autonat_v1_config: Box::new(|config| config),
            #[cfg(feature = "autonat")]
            autonat_v2_client_config: Box::new(|config| config),
            #[cfg(feature = "relay")]
            relay_server_config: Box::new(|config| config),
            #[cfg(feature = "relay")]
            autorelay_config: Box::new(|config| config),
            #[cfg(feature = "identify")]
            identify_config: (String::from("/ipfs/id"), Box::new(|config| config)),
            #[cfg(feature = "request-response")]
            request_response_config: vec![],
            allow_list: Vec::new(),
            deny_list: Vec::new(),
            connection_limits: Box::new(|config| config),
            peer_store: None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Protocols {
    #[cfg(feature = "gossipsub")]
    pub(crate) gossipsub: bool,
    #[cfg(feature = "floodsub")]
    pub(crate) floodsub: bool,
    #[cfg(feature = "kad")]
    pub(crate) kad: bool,
    #[cfg(feature = "relay")]
    pub(crate) relay_client: bool,
    #[cfg(feature = "relay")]
    pub(crate) relay_server: bool,
    #[cfg(feature = "relay")]
    pub(crate) autorelay: bool,
    #[cfg(feature = "dcutr")]
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) dcutr: bool,
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg(feature = "mdns")]
    pub(crate) mdns: bool,
    #[cfg(feature = "identify")]
    pub(crate) identify: bool,
    #[cfg(feature = "autonat")]
    pub(crate) autonat_v1: bool,
    #[cfg(feature = "autonat")]
    pub(crate) autonat_v2_client: bool,
    #[cfg(feature = "autonat")]
    pub(crate) autonat_v2_server: bool,
    #[cfg(feature = "rendezvous")]
    pub(crate) rendezvous_client: bool,
    #[cfg(feature = "rendezvous")]
    pub(crate) rendezvous_server: bool,
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg(feature = "upnp")]
    pub(crate) upnp: bool,
    #[cfg(feature = "ping")]
    pub(crate) ping: bool,
    #[cfg(feature = "stream")]
    pub(crate) streams: bool,
    #[cfg(feature = "request-response")]
    pub(crate) request_response: bool,
    pub(crate) connection_limits: bool,
    pub(crate) allow_list: bool,
    pub(crate) deny_list: bool,
    pub(crate) peer_store: bool,
}

impl<B, Ctx, Cmd, S, K> ConnexaBuilder<B, Ctx, Cmd, S, K>
where
    B: NetworkBehaviour,
    B: Send,
    B::ToSwarm: Debug,
    Ctx: Default + Unpin + Send + Sync + 'static,
    Cmd: Send + Sync + 'static,
    S: Store,
    K: Keystore + Default,
{
    /// Create a new instance.
    pub fn new_identity() -> Self {
        Self::from_identity(
            Identity::FromKeychain {
                label: "identity".to_string(),
                create: true,
            },
            Keychain::disabled(),
        )
    }

    /// Create an instance with an existing keypair, backed by a default in-memory keychain.
    pub fn with_existing_identity(keypair: impl IntoKeypair) -> ConnexaResult<Self> {
        let keypair = keypair.into_keypair()?;
        Ok(Self::from_identity(
            Identity::Explicit(keypair),
            Keychain::disabled(),
        ))
    }
}

impl<B, Ctx, Cmd, S, K> ConnexaBuilder<B, Ctx, Cmd, S, K>
where
    B: NetworkBehaviour,
    B: Send,
    B::ToSwarm: Debug,
    Ctx: Default + Unpin + Send + Sync + 'static,
    Cmd: Send + Sync + 'static,
    S: Store,
    K: Keystore,
{
    /// Create an instance with an existing keypair and a caller-supplied keychain.
    pub fn with_identity_and_keychain(
        keypair: impl IntoKeypair,
        keychain: Keychain<K>,
    ) -> ConnexaResult<Self> {
        let keypair = keypair.into_keypair()?;
        Ok(Self::from_identity(Identity::Explicit(keypair), keychain))
    }

    /// Create an instance that resolves its identity from `keychain` under `label`
    /// loading it, or generating and storing a new identity if none exists yet.
    pub fn with_keychain_identity(keychain: Keychain<K>, label: impl Into<String>) -> Self {
        Self::from_identity(
            Identity::FromKeychain {
                label: label.into(),
                create: true,
            },
            keychain,
        )
    }

    /// Create an instance that loads its identity from `keychain` under `label`.
    pub fn with_existing_keychain_identity(
        keychain: Keychain<K>,
        label: impl Into<String>,
    ) -> Self {
        Self::from_identity(
            Identity::FromKeychain {
                label: label.into(),
                create: false,
            },
            keychain,
        )
    }

    fn from_identity(identity: Identity, keychain: Keychain<K>) -> Self {
        Self {
            identity,
            keychain,
            span: None,
            custom_behaviour: None,
            context: Ctx::default(),
            file_descriptor_limits: None,
            listener_buffers: ListenerBufferConfig::default(),
            #[cfg(all(feature = "identify", feature = "kad"))]
            identify_kad_address_filter: IdentifyKadAddressFilter::default(),
            custom_task_callback: None,
            custom_event_callback: None,
            swarm_event_callback: None,
            preload_callback: None,
            custom_pollable_callback: None,
            config: Config::default(),
            protocols: Protocols::default(),
            swarm_config: Box::new(|config| config),
            transport_config: TransportConfig::default(),
            custom_transport: None,
            #[cfg(feature = "webrtc")]
            #[cfg(not(target_arch = "wasm32"))]
            webrtc_cert: None,
            #[cfg(feature = "websocket")]
            #[cfg(not(target_arch = "wasm32"))]
            websocket_cert: None,
        }
    }
}

impl<B, Ctx, Cmd, S, K> ConnexaBuilder<B, Ctx, Cmd, S, K>
where
    B: NetworkBehaviour,
    B: Send,
    B::ToSwarm: Debug,
    Ctx: Unpin + Send + Sync + 'static,
    Cmd: Send + Sync + 'static,
    S: Store,
    K: Keystore,
{
    /// Configuration for the swarm.
    pub fn set_swarm_config<F>(mut self, f: F) -> Self
    where
        F: FnOnce(libp2p::swarm::Config) -> libp2p::swarm::Config + 'static,
    {
        self.swarm_config = Box::new(f);
        self
    }

    /// Set a file descriptor limit.
    /// Note that this is only available on Unix-based operating systems, while others will only output
    /// a warning in the logs
    pub fn set_file_descriptor_limit(mut self, limit: FileDescLimit) -> Self {
        self.file_descriptor_limits = Some(limit);
        self
    }

    /// Configure the channel buffer sizes for event listeners.
    pub fn set_listener_buffers<F>(mut self, f: F) -> Self
    where
        F: FnOnce(ListenerBufferConfig) -> ListenerBufferConfig,
    {
        self.listener_buffers = f(self.listener_buffers);
        self
    }

    /// Sets an explicit tracing span for the background swarm task.
    ///
    /// If not set, the span active when `build` is called (`Span::current()`) is used.
    pub fn set_span(mut self, span: Span) -> Self {
        self.span = Some(span);
        self
    }

    /// Configure which addresses received via Identify are automatically added to Kademlia.
    #[cfg(all(feature = "identify", feature = "kad"))]
    pub fn set_identify_kad_address_filter(mut self, filter: IdentifyKadAddressFilter) -> Self {
        self.identify_kad_address_filter = filter;
        self
    }

    /// Set a callback for custom task events.
    pub fn set_custom_task_callback<NewCmd, F>(self, f: F) -> ConnexaBuilder<B, Ctx, NewCmd, S, K>
    where
        NewCmd: Send + Sync + 'static,
        F: Fn(&mut Swarm<behaviour::Behaviour<B, S>>, &Keychain<K>, &mut Ctx, NewCmd)
            + 'static
            + Send,
    {
        ConnexaBuilder {
            identity: self.identity,
            keychain: self.keychain,
            span: self.span,
            context: self.context,
            custom_behaviour: self.custom_behaviour,
            file_descriptor_limits: self.file_descriptor_limits,
            listener_buffers: self.listener_buffers,
            #[cfg(all(feature = "identify", feature = "kad"))]
            identify_kad_address_filter: self.identify_kad_address_filter,
            custom_task_callback: Some(Box::new(f)),
            custom_event_callback: self.custom_event_callback,
            swarm_event_callback: self.swarm_event_callback,
            preload_callback: self.preload_callback,
            custom_pollable_callback: self.custom_pollable_callback,
            config: self.config,
            swarm_config: self.swarm_config,
            transport_config: self.transport_config,
            custom_transport: self.custom_transport,
            #[cfg(feature = "webrtc")]
            #[cfg(not(target_arch = "wasm32"))]
            webrtc_cert: self.webrtc_cert,
            #[cfg(feature = "websocket")]
            #[cfg(not(target_arch = "wasm32"))]
            websocket_cert: self.websocket_cert,
            protocols: self.protocols,
        }
    }

    /// Handles events from the custom behaviour.
    pub fn set_custom_event_callback<F>(mut self, f: F) -> Self
    where
        F: Fn(&mut Swarm<behaviour::Behaviour<B, S>>, &Keychain<K>, &mut Ctx, B::ToSwarm)
            + 'static
            + Send,
    {
        self.custom_event_callback = Some(Box::new(f));
        self
    }

    /// Sets a custom callback for polling futures or streams held in context.
    ///
    /// Returning `Poll::Ready(())` indicates the callback made progress and should be polled again
    /// (up to a per-tick burst limit, after which the task is re-scheduled). Returning
    /// `Poll::Pending` indicates there is no more immediate work to do until a registered waker
    /// fires. Any mutations made to the `Swarm` during the callback are driven immediately before
    /// the task yields.
    pub fn set_pollable_callback<F>(mut self, f: F) -> Self
    where
        F: Fn(
                &mut Context<'_>,
                &mut Swarm<behaviour::Behaviour<B, S>>,
                &Keychain<K>,
                &mut Ctx,
            ) -> Poll<()>
            + Send
            + 'static,
    {
        self.custom_pollable_callback = Some(Box::new(f));
        self
    }

    /// Handles libp2p swarm events
    pub fn set_swarm_event_callback<F>(mut self, f: F) -> Self
    where
        F: Fn(
                &mut Swarm<behaviour::Behaviour<B, S>>,
                &Keychain<K>,
                &SwarmEvent<behaviour::BehaviourEvent<B, S>>,
                &mut Ctx,
            )
            + 'static
            + Send,
    {
        self.swarm_event_callback = Some(Box::new(f));
        self
    }

    /// Sets a callback that will be executed before the swarm starts processing any events.
    /// This can be useful for initializing state or setting up subscriptions that needs
    /// immediate activation before any other events are processed.
    pub fn set_preload<F>(mut self, f: F) -> Self
    where
        F: FnOnce(&Keypair, &mut Swarm<behaviour::Behaviour<B, S>>, &Keychain<K>, &mut Ctx)
            + 'static
            + Send,
    {
        self.preload_callback = Some(Box::new(f));
        self
    }

    /// Set the context that will be used for custom state.
    ///
    /// Call this before registering callbacks if changing the context type, since callbacks tied
    /// to a different context type cannot be preserved across the transition.
    pub fn set_context<NewCtx>(self, context: NewCtx) -> ConnexaBuilder<B, NewCtx, Cmd, S, K>
    where
        NewCtx: Unpin + Send + Sync + 'static,
    {
        ConnexaBuilder {
            identity: self.identity,
            keychain: self.keychain,
            span: self.span,
            context,
            custom_behaviour: self.custom_behaviour,
            file_descriptor_limits: self.file_descriptor_limits,
            listener_buffers: self.listener_buffers,
            #[cfg(all(feature = "identify", feature = "kad"))]
            identify_kad_address_filter: self.identify_kad_address_filter,
            custom_task_callback: preserve_callback(
                self.custom_task_callback,
                "custom_task_callback",
            ),
            custom_event_callback: preserve_callback(
                self.custom_event_callback,
                "custom_event_callback",
            ),
            swarm_event_callback: preserve_callback(
                self.swarm_event_callback,
                "swarm_event_callback",
            ),
            preload_callback: preserve_callback(self.preload_callback, "preload_callback"),
            custom_pollable_callback: preserve_callback(
                self.custom_pollable_callback,
                "custom_pollable_callback",
            ),
            config: self.config,
            swarm_config: self.swarm_config,
            transport_config: self.transport_config,
            custom_transport: self.custom_transport,
            #[cfg(feature = "webrtc")]
            #[cfg(not(target_arch = "wasm32"))]
            webrtc_cert: self.webrtc_cert,
            #[cfg(feature = "websocket")]
            #[cfg(not(target_arch = "wasm32"))]
            websocket_cert: self.websocket_cert,
            protocols: self.protocols,
        }
    }

    /// Set a keychain.
    ///
    /// Call this before registering callbacks if changing the keystore backnd type, since
    /// callbacks tied to a different keystore type cannot be preserved across the transition.
    pub fn set_keychain<NewK>(self, keychain: Keychain<NewK>) -> ConnexaBuilder<B, Ctx, Cmd, S, NewK>
    where
        NewK: Keystore,
    {
        ConnexaBuilder {
            identity: self.identity,
            keychain,
            span: self.span,
            context: self.context,
            custom_behaviour: self.custom_behaviour,
            file_descriptor_limits: self.file_descriptor_limits,
            listener_buffers: self.listener_buffers,
            #[cfg(all(feature = "identify", feature = "kad"))]
            identify_kad_address_filter: self.identify_kad_address_filter,
            custom_task_callback: preserve_callback(
                self.custom_task_callback,
                "custom_task_callback",
            ),
            custom_event_callback: preserve_callback(
                self.custom_event_callback,
                "custom_event_callback",
            ),
            swarm_event_callback: preserve_callback(
                self.swarm_event_callback,
                "swarm_event_callback",
            ),
            preload_callback: preserve_callback(self.preload_callback, "preload_callback"),
            custom_pollable_callback: preserve_callback(
                self.custom_pollable_callback,
                "custom_pollable_callback",
            ),
            config: self.config,
            swarm_config: self.swarm_config,
            transport_config: self.transport_config,
            custom_transport: self.custom_transport,
            #[cfg(feature = "webrtc")]
            #[cfg(not(target_arch = "wasm32"))]
            webrtc_cert: self.webrtc_cert,
            #[cfg(feature = "websocket")]
            #[cfg(not(target_arch = "wasm32"))]
            websocket_cert: self.websocket_cert,
            protocols: self.protocols,
        }
    }

    /// Enables kademlia
    #[cfg(feature = "kad")]
    pub fn with_kademlia(self) -> Self {
        self.with_kademlia_with_config("/ipfs/kad/1.0.0", |config| config)
    }

    /// Enables kademlia with custom configuration
    #[cfg(feature = "kad")]
    pub fn with_kademlia_with_config<F>(mut self, protocol: impl Into<String>, f: F) -> Self
    where
        F: FnOnce(KadConfig) -> KadConfig + 'static,
    {
        self.protocols.kad = true;
        self.config.kademlia_config = (protocol.into(), Box::new(f));
        self
    }

    /// Enables kademlia with custom memory store configuration.
    ///
    /// Applies to both the default in-memory store and [`WriteBehindStore`]. Ignored when a
    /// custom store is registered via [`Self::with_kademlia_store`] or
    /// [`Self::with_kademlia_store_with`].
    #[cfg(feature = "kad")]
    pub fn with_kademlia_store_config<F>(mut self, f: F) -> Self
    where
        F: FnOnce(KadMemoryStoreConfig) -> KadMemoryStoreConfig + 'static,
    {
        self.protocols.kad = true;
        self.config.kademlia_store_config = Box::new(f);
        self
    }

    /// Enables kademlia with a custom [`RecordStore`] implementation.
    #[cfg(feature = "kad")]
    pub fn with_kademlia_store<R>(mut self, store: R) -> Self
    where
        R: RecordStore + Send + 'static,
    {
        self.protocols.kad = true;
        self.config.kademlia_store_factory =
            KadStoreConfig::Custom(Box::new(move |_| KadStore::custom(store)));
        self
    }

    /// Enables kademlia with a custom [`RecordStore`] constructed from the node's resolved [`PeerId`].
    #[cfg(feature = "kad")]
    pub fn with_kademlia_store_with<R, F>(mut self, f: F) -> Self
    where
        R: RecordStore + Send + 'static,
        F: FnOnce(PeerId) -> R + 'static,
    {
        self.protocols.kad = true;
        self.config.kademlia_store_factory =
            KadStoreConfig::Custom(Box::new(move |peer_id| KadStore::custom(f(peer_id))));
        self
    }

    /// Enables kademlia with a hydrated [`WriteBehindStore`] backed by `backend` using default
    /// [`WriteBehindConfig`].
    ///
    /// Persisted records are loaded asynchronously during [`Self::build`] and subsequent writes
    /// are coalesced and flushed in the background so disk or IndexedDB I/O never blocks the swarm.
    /// Call `ConnexaDht::flush_store` before runtime shutdown if you need guaranteed durability.
    #[cfg(feature = "kad")]
    pub fn with_kademlia_persistence<P>(self, backend: P) -> Self
    where
        P: RecordPersistence,
    {
        self.with_kademlia_persistence_with_config(backend, WriteBehindConfig::default())
    }

    /// Enables kademlia with a hydrated [`WriteBehindStore`] backed by `backend` and custom
    /// [`WriteBehindConfig`].
    #[cfg(feature = "kad")]
    pub fn with_kademlia_persistence_with_config<P>(
        mut self,
        backend: P,
        config: WriteBehindConfig,
    ) -> Self
    where
        P: RecordPersistence,
    {
        self.protocols.kad = true;
        self.config.kademlia_store_factory = KadStoreConfig::Persistence(Box::new(
            move |peer_id, store_config| {
                Box::pin(async move {
                    let (store, flusher) =
                        WriteBehindStore::hydrate(peer_id, store_config, backend, config).await?;
                    Ok((
                        KadStore::write_behind(store),
                        Box::pin(flusher.run()) as BoxFuture<'static, ()>,
                    ))
                })
            },
        ));
        self
    }

    /// Enables peer store
    pub fn with_peer_store(mut self) -> Self
    where
        S: Default,
    {
        self.protocols.peer_store = true;
        self.config.peer_store = Some(S::default());
        self
    }

    /// Enables peer store with a custom store backend.
    ///
    /// Call this before registering callbacks if changing the store type, since callbacks tied to
    /// a different store type cannot be preserved across the transition.
    pub fn with_peer_store_with_store<NewS>(
        mut self,
        store: NewS,
    ) -> ConnexaBuilder<B, Ctx, Cmd, NewS, K>
    where
        NewS: Store,
    {
        self.protocols.peer_store = true;
        ConnexaBuilder {
            identity: self.identity,
            keychain: self.keychain,
            span: self.span,
            context: self.context,
            custom_behaviour: self.custom_behaviour,
            file_descriptor_limits: self.file_descriptor_limits,
            listener_buffers: self.listener_buffers,
            #[cfg(all(feature = "identify", feature = "kad"))]
            identify_kad_address_filter: self.identify_kad_address_filter,
            custom_task_callback: preserve_callback(
                self.custom_task_callback,
                "custom_task_callback",
            ),
            custom_event_callback: preserve_callback(
                self.custom_event_callback,
                "custom_event_callback",
            ),
            swarm_event_callback: preserve_callback(
                self.swarm_event_callback,
                "swarm_event_callback",
            ),
            preload_callback: preserve_callback(self.preload_callback, "preload_callback"),
            custom_pollable_callback: preserve_callback(
                self.custom_pollable_callback,
                "custom_pollable_callback",
            ),
            config: self.config.with_peer_store(store),
            swarm_config: self.swarm_config,
            transport_config: self.transport_config,
            custom_transport: self.custom_transport,
            #[cfg(feature = "webrtc")]
            #[cfg(not(target_arch = "wasm32"))]
            webrtc_cert: self.webrtc_cert,
            #[cfg(feature = "websocket")]
            #[cfg(not(target_arch = "wasm32"))]
            websocket_cert: self.websocket_cert,
            protocols: self.protocols,
        }
    }

    /// Enable mdns
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg(feature = "mdns")]
    pub fn with_mdns(mut self) -> Self {
        self.protocols.mdns = true;
        self
    }

    /// Enable relay client
    #[cfg(feature = "relay")]
    pub fn with_relay(mut self) -> Self {
        self.protocols.relay_client = true;
        self
    }

    /// Enable autorelay
    #[cfg(feature = "relay")]
    pub fn with_autorelay(self) -> Self {
        self.with_autorelay_with_config(|config| config)
    }

    /// Enable autorelay
    #[cfg(feature = "relay")]
    pub fn with_autorelay_with_config<F>(mut self, f: F) -> Self
    where
        F: FnOnce(behaviour::autorelay::Config) -> behaviour::autorelay::Config + 'static,
    {
        self.config.autorelay_config = Box::new(f);
        self.protocols.autorelay = true;
        self
    }

    /// Enables DCuTR
    #[cfg(all(feature = "relay", feature = "dcutr"))]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_dcutr(mut self) -> Self {
        self.protocols.dcutr = true;
        self
    }

    /// Enable relay server
    #[cfg(feature = "relay")]
    pub fn with_relay_server(self) -> Self {
        self.with_relay_server_with_config(|config| config)
    }

    /// Enable relay server with custom configuration
    #[cfg(feature = "relay")]
    pub fn with_relay_server_with_config<F>(mut self, config: F) -> Self
    where
        F: FnOnce(RelayServerConfig) -> RelayServerConfig + 'static,
    {
        self.protocols.relay_server = true;
        self.config.relay_server_config = Box::new(config);
        self
    }

    /// Enable port mapping (AKA UPnP)
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg(feature = "upnp")]
    pub fn with_upnp(mut self) -> Self {
        self.protocols.upnp = true;
        self
    }

    /// Enables rendezvous server
    #[cfg(feature = "rendezvous")]
    pub fn with_rendezvous_server(mut self) -> Self {
        self.protocols.rendezvous_server = true;
        self
    }

    /// Enables rendezvous client
    #[cfg(feature = "rendezvous")]
    pub fn with_rendezvous_client(mut self) -> Self {
        self.protocols.rendezvous_client = true;
        self
    }

    /// Enables identify
    #[cfg(feature = "identify")]
    pub fn with_identify(self) -> Self {
        self.with_identify_with_config("/ipfs/id", |config| config)
    }

    /// Enables identify with custom configuration
    #[cfg(feature = "identify")]
    pub fn with_identify_with_config<F>(mut self, protocol: impl Into<String>, config: F) -> Self
    where
        F: FnOnce(IdentifyConfig) -> IdentifyConfig + 'static,
    {
        let protocol = protocol.into();
        self.protocols.identify = true;
        self.config.identify_config = (protocol, Box::new(config));
        self
    }

    /// Enables stream
    #[cfg(feature = "stream")]
    pub fn with_streams(mut self) -> Self {
        self.protocols.streams = true;
        self
    }

    /// Enables gossipsub
    #[cfg(feature = "gossipsub")]
    pub fn with_gossipsub(self) -> Self {
        self.with_gossipsub_with_config(|keypair, config| {
            (
                config,
                libp2p::gossipsub::MessageAuthenticity::Signed(keypair.clone()),
            )
        })
    }

    /// Enables gossipsub with custom configuration
    #[cfg(feature = "gossipsub")]
    pub fn with_gossipsub_with_config<F>(mut self, config: F) -> Self
    where
        F: FnOnce(
                &Keypair,
                libp2p::gossipsub::ConfigBuilder,
            ) -> (
                libp2p::gossipsub::ConfigBuilder,
                libp2p::gossipsub::MessageAuthenticity,
            ) + 'static,
    {
        self.protocols.gossipsub = true;
        self.config.gossipsub_config = Some(Box::new(config));
        self
    }

    /// Enables manual message validation for gossipsub propagation.
    ///
    /// When enabled, received gossipsub messages are not forwarded automatically and must be
    /// accepted, rejected, or ignored via [`crate::types::GossipsubMessage::accept`],
    /// [`crate::types::GossipsubMessage::reject`], [`crate::types::GossipsubMessage::ignore`],
    /// or `ConnexaGossipsub::report_message`.
    #[cfg(feature = "gossipsub")]
    pub fn with_gossipsub_manual_validation(mut self) -> Self {
        self.protocols.gossipsub = true;
        self.config.gossipsub_validate_messages = true;
        self
    }

    /// Enables floodsub
    #[cfg(feature = "floodsub")]
    pub fn with_floodsub(self) -> Self {
        self.with_floodsub_with_config(|config| config)
    }

    /// Enables floodsub with custom configuration
    #[cfg(feature = "floodsub")]
    pub fn with_floodsub_with_config<F>(mut self, config: F) -> Self
    where
        F: FnOnce(FloodsubConfig) -> FloodsubConfig + 'static,
    {
        self.protocols.floodsub = true;
        self.config.floodsub_config = Box::new(config);
        self
    }

    /// Enables request response.
    #[cfg(feature = "request-response")]
    pub fn with_request_response(mut self, mut config: Vec<RequestResponseConfig>) -> Self {
        self.protocols.request_response = true;
        if config.is_empty() {
            config.push(RequestResponseConfig::default());
        }

        self.config.request_response_config = config;

        self
    }

    /// Enables autonat v1
    #[cfg(feature = "autonat")]
    pub fn with_autonat_v1(self) -> Self {
        self.with_autonat_v1_with_config(|config| config)
    }

    /// Enables autonat v1 with custom configuration
    #[cfg(feature = "autonat")]
    pub fn with_autonat_v1_with_config<F>(mut self, config: F) -> Self
    where
        F: FnOnce(AutonatV1Config) -> AutonatV1Config + 'static,
    {
        self.protocols.autonat_v1 = true;
        self.config.autonat_v1_config = Box::new(config);
        self
    }

    /// Enables autonat v2 client
    #[cfg(feature = "autonat")]
    pub fn with_autonat_v2_client(self) -> Self {
        self.with_autonat_v2_client_with_config(|config| config)
    }

    /// Enables autonat v2 client with custom configuration
    #[cfg(feature = "autonat")]
    pub fn with_autonat_v2_client_with_config<F>(mut self, config: F) -> Self
    where
        F: FnOnce(AutonatV2ClientConfig) -> AutonatV2ClientConfig + 'static,
    {
        self.protocols.autonat_v2_client = true;
        self.config.autonat_v2_client_config = Box::new(config);
        self
    }

    /// Enables autonat v2 server
    #[cfg(feature = "autonat")]
    pub fn with_autonat_v2_server(mut self) -> Self {
        self.protocols.autonat_v2_server = true;
        self
    }

    /// Enables ping
    #[cfg(feature = "ping")]
    pub fn with_ping(self) -> Self {
        self.with_ping_with_config(|config| config)
    }

    /// Enables ping with custom configuration
    #[cfg(feature = "ping")]
    pub fn with_ping_with_config<F>(mut self, config: F) -> Self
    where
        F: FnOnce(PingConfig) -> PingConfig + 'static,
    {
        self.protocols.ping = true;
        self.config.ping_config = Box::new(config);
        self
    }

    /// Enables whitelist
    pub fn with_whitelist(self) -> Self {
        self.with_whitelist_with_list([])
    }

    /// Enables whitelist with a preset list of whitelisted peers
    pub fn with_whitelist_with_list(mut self, list: impl IntoIterator<Item = PeerId>) -> Self {
        self.config.allow_list = list.into_iter().collect();
        self.protocols.allow_list = true;
        self
    }

    /// Enables blacklist
    pub fn with_blacklist(self) -> Self {
        self.with_blacklist_with_list([])
    }

    /// Enables blacklist with a preset list of blacklisted peers
    pub fn with_blacklist_with_list(mut self, list: impl IntoIterator<Item = PeerId>) -> Self {
        self.protocols.deny_list = true;
        self.config.deny_list = list.into_iter().collect();
        self
    }

    /// Enables connection limits.
    pub fn with_connection_limits(self) -> Self {
        self.with_connection_limits_with_config(|config| config)
    }

    /// Enables connection limits with custom configuration.
    pub fn with_connection_limits_with_config<F>(mut self, f: F) -> Self
    where
        F: FnOnce(ConnectionLimits) -> ConnectionLimits + 'static,
    {
        self.protocols.connection_limits = true;
        self.config.connection_limits = Box::new(f);
        self
    }

    /// Set a custom behaviour.
    ///
    /// Call this before registering callbacks if changing the behaviour type, since callbacks tied
    /// to a different behaviour type cannot be preserved across the transition.
    pub fn with_custom_behaviour<NewB, F>(self, f: F) -> ConnexaBuilder<NewB, Ctx, Cmd, S, K>
    where
        NewB: NetworkBehaviour + Send,
        NewB::ToSwarm: Debug,
        F: FnOnce(&Keypair) -> std::io::Result<NewB> + 'static,
    {
        ConnexaBuilder {
            identity: self.identity,
            keychain: self.keychain,
            span: self.span,
            context: self.context,
            custom_behaviour: Some(Box::new(move |keypair| f(keypair).map_err(Error::from))),
            file_descriptor_limits: self.file_descriptor_limits,
            listener_buffers: self.listener_buffers,
            #[cfg(all(feature = "identify", feature = "kad"))]
            identify_kad_address_filter: self.identify_kad_address_filter,
            custom_task_callback: preserve_callback(
                self.custom_task_callback,
                "custom_task_callback",
            ),
            custom_event_callback: preserve_callback(
                self.custom_event_callback,
                "custom_event_callback",
            ),
            swarm_event_callback: preserve_callback(
                self.swarm_event_callback,
                "swarm_event_callback",
            ),
            preload_callback: preserve_callback(self.preload_callback, "preload_callback"),
            custom_pollable_callback: preserve_callback(
                self.custom_pollable_callback,
                "custom_pollable_callback",
            ),
            config: self.config,
            swarm_config: self.swarm_config,
            transport_config: self.transport_config,
            custom_transport: self.custom_transport,
            #[cfg(feature = "webrtc")]
            #[cfg(not(target_arch = "wasm32"))]
            webrtc_cert: self.webrtc_cert,
            #[cfg(feature = "websocket")]
            #[cfg(not(target_arch = "wasm32"))]
            websocket_cert: self.websocket_cert,
            protocols: self.protocols,
        }
    }

    /// Set a custom behaviour with an initialization context.
    ///
    /// Call this before registering callbacks if changing the behaviour type, since callbacks tied
    /// to a different behaviour type cannot be preserved across the transition.
    pub fn with_custom_behaviour_with_context<NewB, F, IC>(
        self,
        context: IC,
        f: F,
    ) -> ConnexaBuilder<NewB, Ctx, Cmd, S, K>
    where
        NewB: NetworkBehaviour + Send,
        NewB::ToSwarm: Debug,
        F: FnOnce(&Keypair, IC) -> std::io::Result<NewB> + 'static,
        IC: 'static,
    {
        self.with_custom_behaviour(move |keypair| f(keypair, context))
    }

    /// Enables quic transport
    #[cfg(feature = "quic")]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn enable_quic(self) -> Self {
        //Note: It might be wise to set the timeout and keepalive low on
        //      quic transport since its not properly resetting connection state when reconnecting before connection timeout
        //      While in smaller settings this would be alright, we should be cautious of this setting for nodes with larger connections
        //      since this may increase cpu and network usage.
        //      see https://github.com/libp2p/rust-libp2p/issues/5097
        self.enable_quic_with_config(|mut config| {
            config.keep_alive_interval = Duration::from_millis(100);
            config.max_idle_timeout = 300;
            config
        })
    }

    /// Enables quic transport with custom configuration
    #[cfg(feature = "quic")]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn enable_quic_with_config<F>(mut self, f: F) -> Self
    where
        F: FnOnce(libp2p::quic::Config) -> libp2p::quic::Config + 'static,
    {
        let callback = Box::new(f);
        self.transport_config.quic_config_callback = callback;
        self.transport_config.enable_quic = true;
        self
    }

    /// Enables tcp transport
    #[cfg(feature = "tcp")]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn enable_tcp(self) -> Self {
        self.enable_tcp_with_config(|config| config.nodelay(true))
    }

    /// Enables tcp transport with custom configuration
    #[cfg(feature = "tcp")]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn enable_tcp_with_config<F>(mut self, f: F) -> Self
    where
        F: FnOnce(libp2p::tcp::Config) -> libp2p::tcp::Config + 'static,
    {
        let callback = Box::new(f);
        self.transport_config.tcp_config_callback = callback;
        self.transport_config.enable_tcp = true;
        self
    }

    /// Enables pnet transport
    #[cfg(feature = "pnet")]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn enable_pnet(mut self, psk: PreSharedKey) -> Self {
        self.transport_config.enable_pnet = true;
        self.transport_config.pnet_psk = Some(psk);
        self
    }

    /// Enables websocket transport
    #[cfg(feature = "websocket")]
    pub fn enable_websocket(mut self) -> Self {
        self.transport_config.enable_websocket = true;
        self
    }

    /// Enables secure websocket transport
    #[cfg(feature = "websocket")]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn enable_secure_websocket(mut self) -> Self {
        self.transport_config.enable_secure_websocket = true;
        self.transport_config.enable_websocket = true;
        self
    }

    /// Enables secure websocket transport
    #[cfg(feature = "websocket")]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn enable_secure_websocket_with_pem(mut self, keypair: String, certs: Vec<String>) -> Self {
        self.transport_config.enable_secure_websocket = true;
        self.transport_config.enable_websocket = true;
        self.transport_config.websocket_pem = Some((certs, keypair));
        self
    }

    /// Enables secure websocket transport
    #[cfg(feature = "websocket")]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn enable_secure_websocket_with_config<F>(mut self, f: F) -> Self
    where
        F: FnOnce(&Keypair) -> std::io::Result<(Vec<String>, String)> + 'static,
    {
        self.transport_config.enable_secure_websocket = true;
        self.transport_config.enable_websocket = true;
        self.websocket_cert = Some(Box::new(f));
        self
    }

    /// Enables DNS
    #[cfg(feature = "dns")]
    pub fn enable_dns(self) -> Self {
        self.enable_dns_with_resolver(DnsResolver::default())
    }

    /// Enables DNS with a specific resolver
    #[cfg(feature = "dns")]
    pub fn enable_dns_with_resolver(mut self, resolver: DnsResolver) -> Self {
        self.transport_config.dns_resolver = Some(resolver);
        self.transport_config.enable_dns = true;
        self
    }

    /// Enables DNS with a specific resolver and configuration
    #[cfg(target_arch = "wasm32")]
    #[cfg(feature = "dns")]
    pub fn enable_dns_with_resolver_and_config<F>(mut self, resolver: DnsResolver, f: F) -> Self
    where
        F: FnOnce(dns_websys::Config) -> dns_websys::Config + 'static,
    {
        self.transport_config.dns_resolver = Some(resolver);
        self.transport_config.dns_config_fn = Box::new(f);
        self.transport_config.enable_dns = true;
        self
    }

    /// Enables WebRTC transport
    #[cfg(feature = "webrtc")]
    pub fn enable_webrtc(mut self) -> Self {
        self.transport_config.enable_webrtc = true;
        self
    }

    /// Enables WebRTC transport, allowing one to generate a certificate using the provided keypair in the closure.
    #[cfg(feature = "webrtc")]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn enable_webrtc_with_config<F>(mut self, f: F) -> Self
    where
        F: FnOnce(&Keypair) -> std::io::Result<String> + 'static,
    {
        self.transport_config.enable_webrtc = true;
        self.webrtc_cert = Some(Box::new(f));
        self
    }

    /// Enable WebRTC transport with a provided pre-generated pem.
    #[cfg(feature = "webrtc")]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn enable_webrtc_with_pem(self, pem: impl Into<String>) -> Self {
        let pem = pem.into();
        self.enable_webrtc_with_config(move |_| Ok(pem))
    }

    /// Enables WebTransport.
    #[cfg(feature = "webtransport")]
    #[cfg(target_arch = "wasm32")]
    pub fn enable_webtransport(mut self) -> Self {
        self.transport_config.enable_webtransport = true;
        self
    }

    /// Enables memory transport
    pub fn enable_memory_transport(mut self) -> Self {
        self.transport_config.enable_memory_transport = true;
        self
    }

    /// Implements custom transport that will override the existing transport construction.
    pub fn with_custom_transport<F, M, TP, R>(mut self, f: F) -> Self
    where
        M: libp2p::core::muxing::StreamMuxer + Send + 'static,
        M::Substream: Send,
        M::Error: Send + Sync,
        TP: Transport<Output = (PeerId, M)> + Send + Unpin + 'static,
        TP::Error: Send + Sync + 'static,
        TP::Dial: Send,
        TP::ListenerUpgrade: Send,
        R: TryIntoTransport<TP>,
        F: FnOnce(&Keypair) -> R + 'static,
    {
        self.custom_transport = Some(Box::new(move |keypair| {
            build_other_transport(keypair, f).map_err(Error::from)
        }));
        self
    }

    pub async fn build(self) -> ConnexaResult<Connexa<Cmd, K>> {
        let ConnexaBuilder {
            identity,
            keychain,
            span,
            context,
            custom_behaviour,
            file_descriptor_limits,
            listener_buffers,
            #[cfg(all(feature = "identify", feature = "kad"))]
            identify_kad_address_filter,
            custom_task_callback,
            custom_event_callback,
            swarm_event_callback,
            custom_pollable_callback,
            preload_callback,
            config,
            protocols,
            swarm_config,
            transport_config,
            custom_transport,
            #[cfg(feature = "webrtc")]
            #[cfg(not(target_arch = "wasm32"))]
            webrtc_cert,
            #[cfg(feature = "websocket")]
            #[cfg(not(target_arch = "wasm32"))]
            websocket_cert,
        } = self;

        #[cfg(feature = "pnet")]
        #[cfg(not(target_arch = "wasm32"))]
        if transport_config.enable_pnet && custom_transport.is_some() {
            return Err(Error::InvalidConfig(
                "pnet cannot be combined with a custom transport because custom transports replace the built-in pnet handshake"
                    .into(),
            ));
        }

        // Finalize the identity (this is the single async point), then run the keypair-dependent
        // config that was deferred from the builder methods.
        let keypair = match identity {
            Identity::Explicit(keypair) => keypair,
            Identity::FromKeychain { label, create } => {
                if keychain.is_disabled() {
                    if create {
                        Keypair::generate_ed25519()
                    } else {
                        return Err(Error::KeychainNotProvided);
                    }
                } else if create {
                    keychain.get_or_create(&label).await?
                } else {
                    keychain.get(&label).await?
                }
            }
        };

        let custom_behaviour = custom_behaviour.map(|f| f(&keypair)).transpose()?;

        #[allow(unused_mut)]
        let mut transport_config = transport_config;

        #[cfg(feature = "webrtc")]
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(cert) = webrtc_cert {
            transport_config.webrtc_pem = Some(cert(&keypair)?);
        }
        #[cfg(feature = "websocket")]
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(cert) = websocket_cert {
            transport_config.websocket_pem = Some(cert(&keypair)?);
        }

        let custom_transport = custom_transport.map(|f| f(&keypair)).transpose()?;

        let span = span.unwrap_or_else(Span::current);

        if let Some(limit) = file_descriptor_limits {
            #[cfg(unix)]
            {
                let (_, hard) = rlimit::Resource::NOFILE.get()?;
                let limit = match limit {
                    FileDescLimit::Max => hard,
                    FileDescLimit::Custom(limit) => limit,
                };

                let target = std::cmp::min(hard, limit);
                rlimit::Resource::NOFILE.set(target, hard)?;
                let (soft, _) = rlimit::Resource::NOFILE.get()?;
                if soft < 2048 {
                    tracing::warn!("Limit is too low: {soft}");
                }
            }
            #[cfg(not(unix))]
            {
                tracing::warn!(
                    ?limit,
                    "fd limit can only be set on unix systems. Ignoring..."
                )
            }
        }

        let peer_id = keypair.public().to_peer_id();

        #[allow(unused_mut)]
        let mut config = config;

        #[cfg(feature = "kad")]
        let kad_flusher = if protocols.kad {
            let store_config_fn =
                std::mem::replace(&mut config.kademlia_store_config, Box::new(|c| c));
            let store_config = store_config_fn(Default::default());
            let (store, flusher) = match std::mem::replace(
                &mut config.kademlia_store_factory,
                KadStoreConfig::Memory,
            ) {
                KadStoreConfig::Memory => (KadStore::memory(peer_id, store_config), None),
                KadStoreConfig::Custom(factory) => (factory(peer_id), None),
                KadStoreConfig::Persistence(hydrate) => {
                    let (store, flusher) = hydrate(peer_id, store_config).await?;
                    (store, Some(flusher))
                }
            };
            config.kademlia_store = Some(store);
            flusher
        } else {
            None
        };

        #[cfg(feature = "gossipsub")]
        let gossipsub_validate_messages = if protocols.gossipsub {
            let (mut config_builder, auth) = match config.gossipsub_config.take() {
                Some(config_fn) => config_fn(&keypair, libp2p::gossipsub::ConfigBuilder::default()),
                None => (
                    libp2p::gossipsub::ConfigBuilder::default(),
                    libp2p::gossipsub::MessageAuthenticity::Signed(keypair.clone()),
                ),
            };
            if config.gossipsub_validate_messages {
                config_builder.validate_messages();
            }
            let built_config = config_builder.build().map_err(std::io::Error::other)?;
            let validate_messages = built_config.validate_messages();
            config.gossipsub = Some((built_config, auth));
            validate_messages
        } else {
            false
        };

        let swarm_config = swarm_config(libp2p::swarm::Config::with_executor(ConnexaExecutor));
        let (behaviour, relay_transport) =
            behaviour::Behaviour::new(&keypair, custom_behaviour, config, protocols)?;

        let transport = match custom_transport {
            Some(custom_transport) => custom_transport.boxed(),
            None => transport::build_transport(&keypair, relay_transport, transport_config)?,
        };

        let swarm = Swarm::new(transport, behaviour, peer_id, swarm_config);

        let mut connexa_task = ConnexaTask::with_context(swarm, keychain.clone(), context);
        connexa_task.set_listener_buffers(listener_buffers);
        #[cfg(all(feature = "identify", feature = "kad"))]
        connexa_task.set_identify_kad_address_filter(identify_kad_address_filter);
        #[cfg(feature = "gossipsub")]
        connexa_task.set_gossipsub_validate_messages(gossipsub_validate_messages);

        if let Some(preload_callback) = preload_callback {
            let _entered = span.enter();
            let swarm = connexa_task.swarm.as_mut().expect("valid swarm");
            preload_callback(&keypair, swarm, &keychain, &mut connexa_task.context);
        }

        #[cfg(feature = "kad")]
        if let Some(flusher) = kad_flusher {
            async_rt::task::dispatch(flusher.instrument(span.clone()));
        }

        let task_span = span.clone();
        let to_task = async_rt::task::spawn_coroutine_with_receiver_and_context(
            (
                task_span,
                custom_task_callback,
                custom_event_callback,
                swarm_event_callback,
                custom_pollable_callback,
                connexa_task,
            ),
            |(task_span, tcb, ecb, scb, pcb, mut ctx), rx| async move {
                if let Some(tcb) = tcb {
                    ctx.set_task_callback(tcb);
                }
                if let Some(ecb) = ecb {
                    ctx.set_event_callback(ecb);
                }
                ctx.set_command_receiver(rx);
                if let Some(scb) = scb {
                    ctx.set_swarm_event_callback(scb);
                }
                if let Some(pcb) = pcb {
                    ctx.set_pollable_callback(pcb);
                }

                ctx.instrument(task_span).await
            },
        );

        let connexa = Connexa::new(span, keypair, keychain, to_task);

        Ok(connexa)
    }
}

/// Converts a value into a [`Keypair`]. The keychain that holds runtime keys is configured
/// separately on the builder, so this is solely responsible for producing the identity.
pub trait IntoKeypair {
    fn into_keypair(self) -> std::io::Result<Keypair>;
}

impl IntoKeypair for Keypair {
    fn into_keypair(self) -> std::io::Result<Keypair> {
        Ok(self)
    }
}

impl IntoKeypair for &Keypair {
    fn into_keypair(self) -> std::io::Result<Keypair> {
        Ok(self.clone())
    }
}

// should only be used in testing environments and not in productions
#[cfg(feature = "testing")]
impl IntoKeypair for u8 {
    fn into_keypair(self) -> std::io::Result<Keypair> {
        let mut bytes = [0u8; 32];
        bytes[0] = self;
        Ok(Keypair::ed25519_from_bytes(bytes).expect("only errors on wrong length"))
    }
}

impl IntoKeypair for &mut [u8] {
    fn into_keypair(self) -> std::io::Result<Keypair> {
        Keypair::ed25519_from_bytes(self).map_err(std::io::Error::other)
    }
}

impl IntoKeypair for Vec<u8> {
    fn into_keypair(self) -> std::io::Result<Keypair> {
        Keypair::ed25519_from_bytes(self).map_err(std::io::Error::other)
    }
}

impl<R: std::io::Read> IntoKeypair for std::io::BufReader<R> {
    fn into_keypair(mut self) -> std::io::Result<Keypair> {
        use std::io::Read;
        let mut kp_bytes = Vec::new();
        match self.read_to_end(&mut kp_bytes) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "empty keypair",
                ));
            }
            Ok(_) => {}
            Err(e) => return Err(e),
        };

        kp_bytes.into_keypair()
    }
}

#[cfg(feature = "keypair_base64_encoding")]
impl IntoKeypair for String {
    fn into_keypair(self) -> std::io::Result<Keypair> {
        self.as_str().into_keypair()
    }
}

#[cfg(feature = "keypair_base64_encoding")]
impl IntoKeypair for &str {
    fn into_keypair(self) -> std::io::Result<Keypair> {
        use base64::{
            Engine,
            alphabet::STANDARD,
            engine::{GeneralPurpose, general_purpose::PAD},
        };

        let engine = GeneralPurpose::new(&STANDARD, PAD);
        let keypair_bytes = engine.decode(self).map_err(std::io::Error::other)?;
        Keypair::from_protobuf_encoding(&keypair_bytes).map_err(std::io::Error::other)
    }
}

impl<T: IntoKeypair> IntoKeypair for Option<T> {
    fn into_keypair(self) -> std::io::Result<Keypair> {
        match self {
            Some(source) => source.into_keypair(),
            None => Ok(Keypair::generate_ed25519()),
        }
    }
}

#[cfg(all(test, feature = "identify", feature = "kad"))]
mod tests {
    use super::*;

    #[test]
    fn identify_kad_address_filter_modes() {
        let peer = PeerId::random();
        let public: Multiaddr = "/ip4/8.8.8.8/tcp/4001".parse().unwrap();
        let loopback: Multiaddr = "/ip4/127.0.0.1/tcp/4001".parse().unwrap();
        let private: Multiaddr = "/ip4/192.168.1.10/tcp/4001".parse().unwrap();
        let unspecified: Multiaddr = "/ip4/0.0.0.0/tcp/4001".parse().unwrap();

        let all = IdentifyKadAddressFilter::All;
        assert!(all.allows(&peer, &public));
        assert!(all.allows(&peer, &loopback));
        assert!(all.allows(&peer, &private));
        assert!(all.allows(&peer, &unspecified));

        let public_only = IdentifyKadAddressFilter::PublicOnly;
        assert!(public_only.allows(&peer, &public));
        assert!(!public_only.allows(&peer, &loopback));
        assert!(!public_only.allows(&peer, &private));
        assert!(!public_only.allows(&peer, &unspecified));

        let none = IdentifyKadAddressFilter::None;
        assert!(!none.allows(&peer, &public));
        assert!(!none.allows(&peer, &loopback));

        let custom = IdentifyKadAddressFilter::custom(|_, addr| addr.is_loopback());
        assert!(!custom.allows(&peer, &public));
        assert!(custom.allows(&peer, &loopback));
    }
}
