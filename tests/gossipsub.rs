#![cfg(feature = "gossipsub")]

mod common;

use connexa::error::{Error, Protocol, gossipsub};
use connexa::prelude::{GossipsubEvent, GossipsubMessage};
use futures::stream::BoxStream;

async fn next_message(events: &mut BoxStream<'static, GossipsubEvent>) -> GossipsubMessage {
    let event = common::next_matching(events, |event| {
        matches!(event, GossipsubEvent::Message { .. })
    })
    .await;
    let GossipsubEvent::Message { message } = event else {
        unreachable!();
    };
    message
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn deliver_messages_to_topic_listeners() {
    common::timeout(async {
        let (sender, sender_id, _) =
            common::spawn_connexa_with_config(|builder| builder.with_gossipsub()).await;
        let (receiver, receiver_id, addr) =
            common::spawn_connexa_with_config(|builder| builder.with_gossipsub()).await;
        let mut first_subscriptions = sender.gossipsub().listener("first").await.unwrap();
        let mut second_subscriptions = sender.gossipsub().listener("second").await.unwrap();
        let mut first_events = receiver.gossipsub().listener("first").await.unwrap();
        let mut another_listener = receiver.gossipsub().listener("first").await.unwrap();
        let mut second_events = receiver.gossipsub().listener("second").await.unwrap();

        sender.swarm().dial(addr).await.unwrap();
        for topic in ["first", "second"] {
            sender.gossipsub().subscribe(topic).await.unwrap();
            receiver.gossipsub().subscribe(topic).await.unwrap();
        }
        for events in [&mut first_subscriptions, &mut second_subscriptions] {
            common::next_matching(events, |event| {
                matches!(event, GossipsubEvent::Subscribed { peer_id } if *peer_id == receiver_id)
            })
            .await;
        }
        assert_eq!(
            sender.gossipsub().peers("first").await.unwrap(),
            vec![receiver_id]
        );

        sender
            .gossipsub()
            .publish("first", "first message")
            .await
            .unwrap();
        sender
            .gossipsub()
            .publish("second", "second message")
            .await
            .unwrap();

        let first = next_message(&mut first_events).await;
        assert!(!first.requires_validation());
        assert!(!first.accept());
        assert_eq!(first.source, Some(sender_id));
        assert_eq!(first.propagated_source, sender_id);
        assert_eq!(first.data.as_ref(), b"first message");
        assert_eq!(next_message(&mut another_listener).await, first);
        let second = next_message(&mut second_events).await;
        assert_eq!(second.source, Some(sender_id));
        assert_eq!(second.data.as_ref(), b"second message");

        drop(another_listener);
        sender
            .gossipsub()
            .publish("first", "next message")
            .await
            .unwrap();
        assert_eq!(
            next_message(&mut first_events).await.data.as_ref(),
            b"next message"
        );
    })
    .await;
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn track_remote_subscriptions() {
    common::timeout(async {
        let (node, _, _) =
            common::spawn_connexa_with_config(|builder| builder.with_gossipsub()).await;
        let (peer, peer_id, addr) =
            common::spawn_connexa_with_config(|builder| builder.with_gossipsub()).await;
        let mut events = node.gossipsub().listener("topic").await.unwrap();
        assert!(node.gossipsub().peers("topic").await.unwrap().is_empty());
        node.swarm().dial(addr).await.unwrap();

        peer.gossipsub().subscribe("topic").await.unwrap();
        common::next_matching(
            &mut events,
            |event| matches!(event, GossipsubEvent::Subscribed { peer_id: id } if *id == peer_id),
        )
        .await;
        assert_eq!(
            node.gossipsub().peers("topic").await.unwrap(),
            vec![peer_id]
        );

        peer.gossipsub().unsubscribe("topic").await.unwrap();
        common::next_matching(
            &mut events,
            |event| matches!(event, GossipsubEvent::Unsubscribed { peer_id: id } if *id == peer_id),
        )
        .await;
        assert!(node.gossipsub().peers("topic").await.unwrap().is_empty());
    })
    .await;
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn invalid_subscription_changes_return_errors() {
    common::timeout(async {
        let (node, _, _) =
            common::spawn_connexa_with_config(|builder| builder.with_gossipsub()).await;
        assert!(node.gossipsub().subscribed().await.unwrap().is_empty());
        node.gossipsub().subscribe("topic").await.unwrap();
        let subscribed = node.gossipsub().subscribed().await.unwrap();
        assert_eq!(subscribed.len(), 1);
        assert_eq!(subscribed[0].as_str(), "topic");
        assert!(matches!(
            node.gossipsub().subscribe("topic").await,
            Err(Error::Gossipsub(gossipsub::Error::AlreadySubscribed(topic))) if topic.as_str() == "topic"
        ));
        node.gossipsub().unsubscribe("topic").await.unwrap();
        assert!(node.gossipsub().subscribed().await.unwrap().is_empty());
        assert!(matches!(
            node.gossipsub().unsubscribe("topic").await,
            Err(Error::Gossipsub(gossipsub::Error::NotSubscribed(topic))) if topic.as_str() == "topic"
        ));
    })
    .await;
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn disabled_gossipsub_returns_errors() {
    common::timeout(async {
        let (node, _, _) = common::spawn_connexa_with_config(|builder| builder).await;
        for result in [
            node.gossipsub().subscribe("topic").await,
            node.gossipsub().unsubscribe("topic").await,
            node.gossipsub().subscribed().await.map(|_| ()),
            node.gossipsub().listener("topic").await.map(|_| ()),
            node.gossipsub().peers("topic").await.map(|_| ()),
            node.gossipsub().publish("topic", "message").await,
        ] {
            assert!(matches!(
                result,
                Err(Error::Disabled {
                    protocol: Protocol::Gossipsub
                })
            ));
        }
    })
    .await;
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn manual_validation_controls_message_propagation() {
    use connexa::prelude::gossipsub::{MessageAcceptance, MessageAuthenticity};
    use futures_timeout::TimeoutExt;
    use std::time::Duration;

    common::timeout(async {
        let fast_gossipsub = |builder: connexa::prelude::DefaultConnexaBuilder| {
            builder.with_gossipsub_with_config(|keypair, mut config| {
                config
                    .heartbeat_initial_delay(Duration::from_millis(50))
                    .heartbeat_interval(Duration::from_millis(50));
                (config, MessageAuthenticity::Signed(keypair.clone()))
            })
        };

        let (sender, sender_id, _) = common::spawn_connexa_with_config(fast_gossipsub).await;
        let (relay, relay_id, relay_addr) = common::spawn_connexa_with_config(|builder| {
            fast_gossipsub(builder).with_gossipsub_manual_validation()
        })
        .await;
        let (receiver, receiver_id, _) = common::spawn_connexa_with_config(fast_gossipsub).await;

        let topic = "validated-topic";
        let mut sender_events = sender.gossipsub().listener(topic).await.unwrap();
        let mut relay_events = relay.gossipsub().listener(topic).await.unwrap();
        let mut relay_second_events = relay.gossipsub().listener(topic).await.unwrap();
        let mut receiver_events = receiver.gossipsub().listener(topic).await.unwrap();

        // Line topology: sender <-> relay <-> receiver (no direct sender <-> receiver link)
        sender.swarm().dial(relay_addr.clone()).await.unwrap();
        receiver.swarm().dial(relay_addr).await.unwrap();

        sender.gossipsub().subscribe(topic).await.unwrap();
        relay.gossipsub().subscribe(topic).await.unwrap();
        receiver.gossipsub().subscribe(topic).await.unwrap();

        common::next_matching(
            &mut sender_events,
            |e| matches!(e, GossipsubEvent::Subscribed { peer_id } if *peer_id == relay_id),
        )
        .await;
        common::next_matching(
            &mut receiver_events,
            |e| matches!(e, GossipsubEvent::Subscribed { peer_id } if *peer_id == relay_id),
        )
        .await;

        let mut seen = std::collections::HashSet::new();
        while seen.len() < 2 {
            let event = common::next_matching(&mut relay_events, |e| {
                matches!(e, GossipsubEvent::Subscribed { .. })
            })
            .await;
            if let GossipsubEvent::Subscribed { peer_id } = event
                && (peer_id == sender_id || peer_id == receiver_id)
            {
                seen.insert(peer_id);
            }
        }

        // Allow gossipsub heartbeats to graft sender and receiver into relay's mesh
        let _ = futures::future::pending::<()>()
            .timeout(Duration::from_millis(200))
            .await;

        // 1. Rejected message is not propagated to receiver
        sender
            .gossipsub()
            .publish(topic, "rejected-payload")
            .await
            .unwrap();
        let msg = next_message(&mut relay_events).await;
        let msg_clone = next_message(&mut relay_second_events).await;
        assert_eq!(msg.data.as_ref(), b"rejected-payload");
        assert!(msg.requires_validation());
        assert!(msg.reject());
        assert!(!msg.requires_validation());
        assert!(!msg_clone.requires_validation());
        assert!(!msg_clone.accept());
        assert!(
            next_message(&mut receiver_events)
                .timeout(Duration::from_millis(200))
                .await
                .is_err()
        );

        // 2. Ignored message is not propagated to receiver
        sender
            .gossipsub()
            .publish(topic, "ignored-payload")
            .await
            .unwrap();
        let msg = next_message(&mut relay_events).await;
        let _ = next_message(&mut relay_second_events).await;
        assert_eq!(msg.data.as_ref(), b"ignored-payload");
        assert!(msg.ignore());
        assert!(
            next_message(&mut receiver_events)
                .timeout(Duration::from_millis(200))
                .await
                .is_err()
        );

        // 3. Accepted message is held until accepted, then forwarded to receiver
        sender
            .gossipsub()
            .publish(topic, "accepted-payload")
            .await
            .unwrap();
        let msg = next_message(&mut relay_events).await;
        let msg_clone = next_message(&mut relay_second_events).await;
        assert_eq!(msg.data.as_ref(), b"accepted-payload");
        assert!(msg.requires_validation());
        assert!(
            next_message(&mut receiver_events)
                .timeout(Duration::from_millis(150))
                .await
                .is_err()
        );
        assert!(msg.accept());
        assert!(!msg_clone.accept());

        let forwarded = next_message(&mut receiver_events).await;
        assert_eq!(forwarded.data.as_ref(), b"accepted-payload");
        assert_eq!(forwarded.source, Some(sender_id));
        assert_eq!(forwarded.propagated_source, relay_id);

        // 4. Out-of-band ConnexaGossipsub::report_message still works after dropping the message
        sender
            .gossipsub()
            .publish(topic, "out-of-band-payload")
            .await
            .unwrap();
        let msg = next_message(&mut relay_events).await;
        let _ = next_message(&mut relay_second_events).await;
        let msg_source = msg.propagated_source;
        let msg_id = msg.message_id.clone();
        drop(msg);
        assert!(
            relay
                .gossipsub()
                .report_message(msg_source, msg_id, MessageAcceptance::Accept)
                .await
                .unwrap()
        );
        let forwarded = next_message(&mut receiver_events).await;
        assert_eq!(forwarded.data.as_ref(), b"out-of-band-payload");
        assert_eq!(forwarded.source, Some(sender_id));
        assert_eq!(forwarded.propagated_source, relay_id);
    })
    .await;
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn manual_validation_detected_from_config_builder() {
    use connexa::prelude::gossipsub::MessageAuthenticity;
    use futures_timeout::TimeoutExt;
    use std::time::Duration;

    common::timeout(async {
        let (sender, sender_id, _) = common::spawn_connexa_with_config(|builder| {
            builder.with_gossipsub_with_config(|keypair, mut config| {
                config
                    .heartbeat_initial_delay(Duration::from_millis(50))
                    .heartbeat_interval(Duration::from_millis(50));
                (config, MessageAuthenticity::Signed(keypair.clone()))
            })
        })
        .await;
        // Enable validate_messages directly on libp2p's ConfigBuilder without the helper method
        let (relay, relay_id, relay_addr) = common::spawn_connexa_with_config(|builder| {
            builder.with_gossipsub_with_config(|keypair, mut config| {
                config
                    .heartbeat_initial_delay(Duration::from_millis(50))
                    .heartbeat_interval(Duration::from_millis(50))
                    .validate_messages();
                (config, MessageAuthenticity::Signed(keypair.clone()))
            })
        })
        .await;
        let (receiver, receiver_id, _) = common::spawn_connexa_with_config(|builder| {
            builder.with_gossipsub_with_config(|keypair, mut config| {
                config
                    .heartbeat_initial_delay(Duration::from_millis(50))
                    .heartbeat_interval(Duration::from_millis(50));
                (config, MessageAuthenticity::Signed(keypair.clone()))
            })
        })
        .await;

        let topic = "config-validated-topic";
        let mut sender_events = sender.gossipsub().listener(topic).await.unwrap();
        let mut relay_events = relay.gossipsub().listener(topic).await.unwrap();
        let mut receiver_events = receiver.gossipsub().listener(topic).await.unwrap();

        sender.swarm().dial(relay_addr.clone()).await.unwrap();
        receiver.swarm().dial(relay_addr).await.unwrap();

        sender.gossipsub().subscribe(topic).await.unwrap();
        relay.gossipsub().subscribe(topic).await.unwrap();
        receiver.gossipsub().subscribe(topic).await.unwrap();

        common::next_matching(
            &mut sender_events,
            |e| matches!(e, GossipsubEvent::Subscribed { peer_id } if *peer_id == relay_id),
        )
        .await;
        common::next_matching(
            &mut receiver_events,
            |e| matches!(e, GossipsubEvent::Subscribed { peer_id } if *peer_id == relay_id),
        )
        .await;
        let mut seen = std::collections::HashSet::new();
        while seen.len() < 2 {
            let event = common::next_matching(&mut relay_events, |e| {
                matches!(e, GossipsubEvent::Subscribed { .. })
            })
            .await;
            if let GossipsubEvent::Subscribed { peer_id } = event
                && (peer_id == sender_id || peer_id == receiver_id)
            {
                seen.insert(peer_id);
            }
        }
        let _ = futures::future::pending::<()>()
            .timeout(Duration::from_millis(200))
            .await;

        sender
            .gossipsub()
            .publish(topic, "config-validated")
            .await
            .unwrap();
        let msg = next_message(&mut relay_events).await;
        assert!(msg.requires_validation());
        assert!(msg.accept());

        let forwarded = next_message(&mut receiver_events).await;
        assert_eq!(forwarded.data.as_ref(), b"config-validated");
        assert_eq!(forwarded.propagated_source, relay_id);
    })
    .await;
}
