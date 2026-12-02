use crate::behaviour::peer_store::store::Store;
use crate::error::{Error, Protocol, gossipsub};
use crate::prelude::GossipsubMessage;
use crate::task::ConnexaTask;
use crate::types::{GossipsubCommand, GossipsubEvent, GossipsubPropagation};
use futures::channel::{mpsc, oneshot};
use libp2p::gossipsub::Event;
use libp2p::swarm::NetworkBehaviour;
use std::fmt::Debug;

impl<X, C: NetworkBehaviour, S, T, K> ConnexaTask<X, C, S, T, K>
where
    X: Send + 'static,
    C: Send,
    C::ToSwarm: Debug,
    S: Store,
{
    pub fn process_gossipsub_command(&mut self, command: GossipsubCommand) {
        let swarm = self.swarm.as_mut().unwrap();

        match command {
            GossipsubCommand::Subscribe { topic, resp, .. } => {
                let Some(pubsub) = swarm.behaviour_mut().gossipsub.as_mut() else {
                    let _ = resp.send(Err(Error::Disabled {
                        protocol: Protocol::Gossipsub,
                    }));
                    return;
                };

                let topic = libp2p::gossipsub::IdentTopic::new(topic.into_string());
                match pubsub.subscribe(&topic) {
                    Ok(true) => {
                        let _ = resp.send(Ok(()));
                    }
                    Ok(false) => {
                        let _ = resp.send(Err(Error::Gossipsub(
                            gossipsub::Error::AlreadySubscribed(topic.hash()),
                        )));
                    }
                    Err(e) => {
                        let _ = resp.send(Err(Error::Gossipsub(e.into())));
                    }
                }
            }
            GossipsubCommand::Unsubscribe { topic, resp, .. } => {
                let Some(pubsub) = swarm.behaviour_mut().gossipsub.as_mut() else {
                    let _ = resp.send(Err(Error::Disabled {
                        protocol: Protocol::Gossipsub,
                    }));
                    return;
                };

                let topic = libp2p::gossipsub::IdentTopic::new(topic.into_string());
                match pubsub.unsubscribe(&topic) {
                    true => {
                        let _ = resp.send(Ok(()));
                    }
                    false => {
                        let _ = resp.send(Err(Error::Gossipsub(gossipsub::Error::NotSubscribed(
                            topic.hash(),
                        ))));
                    }
                }
            }
            GossipsubCommand::Peers { topic, resp, .. } => {
                let Some(pubsub) = swarm.behaviour_mut().gossipsub.as_mut() else {
                    let _ = resp.send(Err(Error::Disabled {
                        protocol: Protocol::Gossipsub,
                    }));
                    return;
                };

                let peers = pubsub
                    .all_peers()
                    .filter_map(|(peer_id, list)| list.contains(&&topic).then_some(*peer_id))
                    .collect();

                let _ = resp.send(Ok(peers));
            }
            GossipsubCommand::Subscribed { resp, .. } => {
                let Some(pubsub) = swarm.behaviour_mut().gossipsub.as_mut() else {
                    let _ = resp.send(Err(Error::Disabled {
                        protocol: Protocol::Gossipsub,
                    }));
                    return;
                };

                let topics = pubsub.topics().cloned().collect();

                let _ = resp.send(Ok(topics));
            }
            GossipsubCommand::Publish { topic, data, resp } => {
                let Some(pubsub) = swarm.behaviour_mut().gossipsub.as_mut() else {
                    let _ = resp.send(Err(Error::Disabled {
                        protocol: Protocol::Gossipsub,
                    }));
                    return;
                };

                let ret = match pubsub.publish(topic, data) {
                    Ok(_) => Ok(()),
                    Err(e) => Err(Error::Gossipsub(e.into())),
                };

                let _ = resp.send(ret);
            }
            GossipsubCommand::GossipsubListener { topic, resp } => {
                if !swarm.behaviour_mut().gossipsub.is_enabled() {
                    let _ = resp.send(Err(Error::Disabled {
                        protocol: Protocol::Gossipsub,
                    }));
                    return;
                }

                let (tx, rx) = mpsc::channel(self.listener_buffers.gossipsub);

                self.gossipsub_listener.entry(topic).or_default().push(tx);

                let _ = resp.send(Ok(rx));
            }
            GossipsubCommand::ReportMessage {
                peer_id,
                message_id,
                accept,
                resp,
            } => {
                let Some(pubsub) = swarm.behaviour_mut().gossipsub.as_mut() else {
                    let _ = resp.send(Err(Error::Disabled {
                        protocol: Protocol::Gossipsub,
                    }));
                    return;
                };

                // Remove any pending inline validation channel so a later call on GossipsubMessage
                // cannot double-report validation for this message
                self.gossipsub_can_propagate
                    .remove(&(peer_id, message_id.clone()));

                let is_stored_in_cache =
                    pubsub.report_message_validation_result(&message_id, &peer_id, accept);

                let _ = resp.send(Ok(is_stored_in_cache));
            }
        }
    }

    pub fn process_gossipsub_event(&mut self, event: Event) {
        let (topic, event, pending_validation) = match event {
            Event::Message {
                propagation_source,
                message,
                message_id,
            } => {
                let topic = message.topic;
                let (propagate, pending) = if self.gossipsub_validate_messages {
                    let (tx, rx) = oneshot::channel();
                    (
                        Some(GossipsubPropagation::new(tx)),
                        Some(((propagation_source, message_id.clone()), rx)),
                    )
                } else {
                    (None, None)
                };
                let message = GossipsubMessage {
                    message_id,
                    propagated_source: propagation_source,
                    source: message.source,
                    sequence_number: message.sequence_number,
                    data: message.data.into(),
                    propagate,
                };

                let event = GossipsubEvent::Message { message };

                (topic, event, pending)
            }
            Event::Subscribed { peer_id, topic } => {
                let event = GossipsubEvent::Subscribed { peer_id };
                (topic, event, None)
            }
            Event::Unsubscribed { peer_id, topic } => {
                let event = GossipsubEvent::Unsubscribed { peer_id };
                (topic, event, None)
            }
            Event::GossipsubNotSupported { peer_id } => {
                tracing::info!(%peer_id, "peer does not support gossipsub");
                return;
            }
            Event::SlowPeer {
                peer_id,
                failed_messages,
            } => {
                tracing::info!(%peer_id, ?failed_messages, "peer is slow");
                return;
            }
        };

        let Some(chs) = self.gossipsub_listener.get_mut(&topic) else {
            return;
        };

        let mut delivered = false;
        chs.retain(|ch| !ch.is_closed());
        for ch in chs.iter_mut() {
            match ch.try_send(event.clone()) {
                Ok(()) => {
                    delivered = true;
                }
                Err(e) if e.is_full() => {
                    tracing::warn!(
                        %topic,
                        "dropping gossipsub event because listener channel is full"
                    );
                }
                Err(_) => {}
            }
        }
        if chs.is_empty() {
            self.gossipsub_listener.shift_remove(&topic);
        }

        if delivered && let Some((key, rx)) = pending_validation {
            self.gossipsub_can_propagate.insert(key, rx);
        }
    }
}
