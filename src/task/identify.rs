use crate::behaviour::peer_store::store::Store;
#[cfg(feature = "kad")]
use crate::builder::IdentifyKadAddressFilter;
use crate::task::ConnexaTask;
use libp2p::identify::Event as IdentifyEvent;
use libp2p::swarm::NetworkBehaviour;
use std::fmt::Debug;

impl<X, C: NetworkBehaviour, S, T, K> ConnexaTask<X, C, S, T, K>
where
    X: Send + 'static,
    C: Send,
    C::ToSwarm: Debug,
    S: Store,
{
    pub fn process_identify_event(&mut self, event: IdentifyEvent) {
        #[allow(unused_variables)]
        let Some(swarm) = self.swarm.as_mut() else {
            return;
        };
        match event {
            IdentifyEvent::Received {
                peer_id,
                connection_id,
                info,
            } => {
                tracing::info!(%peer_id, %connection_id, ?info, "identify received");
                let libp2p::identify::Info {
                    listen_addrs,
                    protocols,
                    ..
                } = info;

                #[cfg(feature = "kad")]
                if !matches!(
                    self.identify_kad_address_filter,
                    IdentifyKadAddressFilter::None
                ) && let Some(kad) = swarm.behaviour_mut().kademlia.as_mut()
                {
                    let supports_kademlia = kad
                        .protocol_names()
                        .iter()
                        .any(|protocol| protocols.contains(protocol));

                    if supports_kademlia {
                        for addr in &listen_addrs {
                            if self.identify_kad_address_filter.allows(&peer_id, addr) {
                                kad.add_address(&peer_id, addr.clone());
                            }
                        }
                    }
                }

                let _ = listen_addrs;
                let _ = protocols;
            }
            IdentifyEvent::Sent {
                peer_id,
                connection_id,
            } => {
                tracing::info!(%peer_id, %connection_id, "identify sent");
            }
            IdentifyEvent::Pushed {
                peer_id,
                connection_id,
                info,
            } => {
                tracing::info!(%peer_id, %connection_id, ?info, "identify pushed");
            }
            IdentifyEvent::Error {
                peer_id,
                connection_id,
                error,
            } => {
                tracing::error!(%peer_id, %connection_id, error=%error, "identify error");
            }
        }
    }
}
