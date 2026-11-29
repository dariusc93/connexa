#![cfg(feature = "autonat")]

mod common;

use connexa::behaviour::BehaviourEvent;
use connexa::error::{Error, Protocol};
use connexa::prelude::autonat::NatStatus;
use connexa::prelude::swarm::SwarmEvent;
use connexa::prelude::{Multiaddr, PeerId};
use futures::StreamExt;
use futures::channel::mpsc;
use std::time::Duration;

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn disabled_autonat_returns_errors() {
    common::timeout(async {
        let (node, _, _) = common::spawn_connexa_with_config(|builder| builder).await;
        let peer_id = PeerId::random();
        let addr: Multiaddr = "/memory/1".parse().unwrap();

        for result in [
            node.autonat().public_address().await.map(|_| ()),
            node.autonat().nat_status().await.map(|_| ()),
            node.autonat().add_server(peer_id, Some(addr.clone())).await,
            node.autonat().remove_server(peer_id).await,
            node.autonat().probe(addr).await,
        ] {
            assert!(matches!(
                result,
                Err(Error::Disabled {
                    protocol: Protocol::Autonat
                })
            ));
        }
    })
    .await;
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn autonat_v1_handle_commands() {
    common::timeout(async {
        let (node, _, addr) =
            common::spawn_connexa_with_config(|builder| builder.with_autonat_v1()).await;
        let server_id = PeerId::random();
        let server_addr: Multiaddr = "/memory/1".parse().unwrap();

        assert_eq!(node.autonat().nat_status().await.unwrap(), NatStatus::Unknown);
        assert_eq!(node.autonat().public_address().await.unwrap(), None);
        node.autonat()
            .add_server(server_id, Some(server_addr))
            .await
            .unwrap();
        node.autonat().probe(addr).await.unwrap();
        node.autonat().remove_server(server_id).await.unwrap();
    })
    .await;
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn autonat_v1_client_and_server_exchange_probe() {
    use connexa::prelude::autonat::v1::{Event as AutonatV1Event, InboundProbeEvent};

    common::timeout(async {
        let (inbound_tx, mut inbound_rx) = mpsc::unbounded();
        let (_server, server_id, server_addr) = common::spawn_connexa_with_config(|builder| {
            builder
                .with_autonat_v1_with_config(|mut cfg| {
                    cfg.only_global_ips = false;
                    cfg.throttle_server_period = Duration::ZERO;
                    cfg
                })
                .set_swarm_event_callback(move |_, _, event, _| {
                    if let SwarmEvent::Behaviour(BehaviourEvent::AutonatV1(
                        AutonatV1Event::InboundProbe(event),
                    )) = event
                    {
                        let peer = match event {
                            InboundProbeEvent::Request { peer, .. }
                            | InboundProbeEvent::Response { peer, .. }
                            | InboundProbeEvent::Error { peer, .. } => *peer,
                        };
                        let _ = inbound_tx.unbounded_send(peer);
                    }
                })
        })
        .await;

        let (client, client_id, client_addr) = common::spawn_connexa_with_config(|builder| {
            builder.with_autonat_v1_with_config(|mut cfg| {
                cfg.only_global_ips = false;
                cfg.boot_delay = Duration::from_millis(50);
                cfg.retry_interval = Duration::from_millis(100);
                cfg.throttle_server_period = Duration::ZERO;
                cfg
            })
        })
        .await;

        client
            .autonat()
            .add_server(server_id, Some(server_addr.clone()))
            .await
            .unwrap();
        client.swarm().dial(server_addr).await.unwrap();
        client.autonat().probe(client_addr).await.unwrap();

        let probed_peer = common::next_matching(&mut inbound_rx, |peer| *peer == client_id).await;
        assert_eq!(probed_peer, client_id);

        client.autonat().remove_server(server_id).await.unwrap();
    })
    .await;
}

#[cfg(feature = "identify")]
#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn autonat_v2_client_probes_via_server() {
    use connexa::prelude::DefaultConnexaBuilder;
    use connexa::prelude::autonat::v2::client::Event as AutonatV2ClientEvent;

    common::timeout(async {
        let (_server, server_id, server_addr) = common::spawn_connexa_with_config(|builder| {
            builder.with_identify().with_autonat_v2_server()
        })
        .await;

        let (probe_tx, mut probe_rx) = mpsc::unbounded();
        let client = DefaultConnexaBuilder::new_identity()
            .enable_memory_transport()
            .with_identify()
            .with_autonat_v2_client_with_config(|cfg| {
                cfg.with_probe_interval(Duration::from_millis(50))
            })
            .set_swarm_event_callback(move |_, _, event, _| {
                if let SwarmEvent::Behaviour(BehaviourEvent::AutonatV2Client(
                    AutonatV2ClientEvent { server, .. },
                )) = event
                {
                    let _ = probe_tx.unbounded_send(*server);
                }
            })
            .build()
            .await
            .unwrap();

        client.swarm().listen_on("/memory/0").await.unwrap();
        client.swarm().dial(server_addr).await.unwrap();

        let probed_server = probe_rx
            .next()
            .await
            .expect("autonat v2 client should emit a probe event");
        assert_eq!(probed_server, server_id);
    })
    .await;
}
