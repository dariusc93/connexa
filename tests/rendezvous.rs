#![cfg(feature = "rendezvous")]

mod common;

use connexa::error::{Error, Protocol};
use connexa::prelude::PeerId;
use std::time::Duration;

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn disabled_rendezvous_returns_errors() {
    common::timeout(async {
        let (node, _, _) = common::spawn_connexa_with_config(|builder| builder).await;
        let peer_id = PeerId::random();

        for result in [
            node.rendezvous().register(peer_id, "ns", None).await,
            node.rendezvous().unregister(peer_id, "ns").await,
            node.rendezvous()
                .discovery(peer_id, "ns", None, None)
                .await
                .map(|_| ()),
        ] {
            assert!(matches!(
                result,
                Err(Error::Disabled {
                    protocol: Protocol::Rendezvous
                })
            ));
        }
    })
    .await;
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn register_discover_and_unregister() {
    common::timeout(async {
        let (_server, server_id, server_addr) =
            common::spawn_connexa_with_config(|builder| builder.with_rendezvous_server()).await;
        let (client_a, client_a_id, client_a_addr) =
            common::spawn_connexa_with_config(|builder| builder.with_rendezvous_client()).await;
        let (client_b, _, _) =
            common::spawn_connexa_with_config(|builder| builder.with_rendezvous_client()).await;

        client_a.swarm().dial(server_addr.clone()).await.unwrap();
        client_b.swarm().dial(server_addr).await.unwrap();

        client_a
            .rendezvous()
            .register(server_id, "connexa-test", None)
            .await
            .unwrap();

        let (_cookie, peers) = client_b
            .rendezvous()
            .discovery(server_id, "connexa-test", None, None)
            .await
            .unwrap();
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].0, client_a_id);
        assert!(peers[0].1.contains(&client_a_addr));

        client_a
            .rendezvous()
            .unregister(server_id, "connexa-test")
            .await
            .unwrap();

        // Wait until the server processes the unregister message
        loop {
            let (_cookie, peers) = client_b
                .rendezvous()
                .discovery(server_id, "connexa-test", None, None)
                .await
                .unwrap();
            if peers.is_empty() {
                break;
            }
            futures_timer::Delay::new(Duration::from_millis(20)).await;
        }
    })
    .await;
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn discover_with_limit_and_cookie_pagination() {
    common::timeout(async {
        let (_server, server_id, server_addr) =
            common::spawn_connexa_with_config(|builder| builder.with_rendezvous_server()).await;
        let (client_a, client_a_id, _) =
            common::spawn_connexa_with_config(|builder| builder.with_rendezvous_client()).await;
        let (client_b, client_b_id, _) =
            common::spawn_connexa_with_config(|builder| builder.with_rendezvous_client()).await;
        let (discoverer, _, _) =
            common::spawn_connexa_with_config(|builder| builder.with_rendezvous_client()).await;

        client_a.swarm().dial(server_addr.clone()).await.unwrap();
        client_b.swarm().dial(server_addr.clone()).await.unwrap();
        discoverer.swarm().dial(server_addr).await.unwrap();

        client_a
            .rendezvous()
            .register(server_id, "paged", None)
            .await
            .unwrap();
        client_b
            .rendezvous()
            .register(server_id, "paged", None)
            .await
            .unwrap();

        let (cookie, first_page) = discoverer
            .rendezvous()
            .discovery(server_id, "paged", Some(1), None)
            .await
            .unwrap();
        assert_eq!(first_page.len(), 1);

        let (_next_cookie, second_page) = discoverer
            .rendezvous()
            .discovery(server_id, "paged", Some(1), Some(cookie))
            .await
            .unwrap();
        assert_eq!(second_page.len(), 1);

        let discovered_ids = [first_page[0].0, second_page[0].0];
        assert!(discovered_ids.contains(&client_a_id));
        assert!(discovered_ids.contains(&client_b_id));
        assert_ne!(discovered_ids[0], discovered_ids[1]);
    })
    .await;
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn register_and_unregister_require_namespace() {
    common::timeout(async {
        let (node, _, _) =
            common::spawn_connexa_with_config(|builder| builder.with_rendezvous_client()).await;
        let server_id = PeerId::random();

        assert!(matches!(
            node.rendezvous().register(server_id, (), None).await,
            Err(Error::InvalidConfig(_))
        ));
        assert!(matches!(
            node.rendezvous().unregister(server_id, ()).await,
            Err(Error::InvalidConfig(_))
        ));
    })
    .await;
}
