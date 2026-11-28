#![cfg(feature = "request-response")]

use connexa::behaviour::request_response::RequestResponseConfig;
use connexa::error::{Error, Protocol};
use connexa::prelude::StreamProtocol;
use futures::StreamExt;
use futures_timeout::TimeoutExt;
use std::time::Duration;

mod common;

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn send_request_to_peer() {
    let [
        (node1, node1_peer_id, _node1_addr),
        (node2, node2_peer_id, node2_addr),
    ] = common::spawn_connexa_nodes_with_default_keys::<2>().await;

    node1.swarm().dial(node2_addr).await.unwrap();

    let mut node_1_st = node1
        .request_response()
        .listen_for_requests(())
        .await
        .unwrap();
    let mut node_2_st = node2
        .request_response()
        .listen_for_requests(())
        .await
        .unwrap();

    let _handle = async_rt::task::spawn_abortable({
        let node_0 = node1.clone();
        let node_1 = node2.clone();
        async move {
            loop {
                tokio::select! {
                    Some((peer_id, id, request)) = node_1_st.next() => {
                        assert_eq!(peer_id, node2_peer_id);
                        assert_eq!(request, "ping");
                        node_0.request_response().send_response(peer_id, id, "pong").await.expect("able to response");
                    },
                    Some((peer_id, id, request)) = node_2_st.next() => {
                        assert_eq!(peer_id, node1_peer_id);
                        assert_eq!(request, "ping");
                        node_1.request_response().send_response(peer_id, id, "pong").await.expect("able to response");
                    },
                }
            }
        }
    });

    let response = node1
        .request_response()
        .send_request(node2_peer_id, b"ping")
        .timeout(Duration::from_secs(5))
        .await
        .expect("respond in time")
        .expect("valid response");
    assert_eq!(response, "pong");

    let response = node2
        .request_response()
        .send_request(node1_peer_id, b"ping")
        .timeout(Duration::from_secs(5))
        .await
        .expect("respond in time")
        .expect("valid response");
    assert_eq!(response, "pong");

    drop(_handle);
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn fail_to_respond_to_request() {
    let [
        (node1, _node1_peer_id, _node1_addr),
        (_node2, node2_peer_id, node2_addr),
    ] = common::spawn_connexa_nodes_with_default_keys::<2>().await;

    node1.swarm().dial(node2_addr).await.unwrap();

    node1
        .request_response()
        .send_request(node2_peer_id, b"ping")
        .await
        .unwrap_err();
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn multiple_request_response_protocols() {
    common::timeout(async {
        let protocols: Vec<StreamProtocol> = (0..12)
            .map(|i| StreamProtocol::try_from_owned(format!("/connexa/rr-test/{i}")).unwrap())
            .collect();

        let make_configs = || {
            protocols
                .iter()
                .map(|p| RequestResponseConfig::new(p.as_ref()))
                .collect::<Vec<_>>()
        };

        let (node1, node1_peer_id, _) = common::spawn_connexa_with_config(|builder| {
            builder.with_request_response(make_configs())
        })
        .await;
        let (node2, node2_peer_id, node2_addr) = common::spawn_connexa_with_config(|builder| {
            builder.with_request_response(make_configs())
        })
        .await;

        node1.swarm().dial(node2_addr).await.unwrap();

        let mut listeners = Vec::with_capacity(protocols.len());
        for protocol in &protocols {
            listeners.push((
                protocol.clone(),
                node2
                    .request_response()
                    .listen_for_requests(protocol.clone())
                    .await
                    .unwrap(),
            ));
        }

        // Verify each registered protocol routes independently.
        for (i, (protocol, listener)) in listeners.iter_mut().enumerate() {
            let req = format!("req-{i}");
            let resp = format!("resp-{i}");

            let (response, _) = futures::join!(
                async {
                    node1
                        .request_response()
                        .send_request(node2_peer_id, (protocol.clone(), req.clone()))
                        .await
                },
                async {
                    let (peer_id, id, payload) = listener.next().await.expect("request received");
                    assert_eq!(peer_id, node1_peer_id);
                    assert_eq!(payload, req);
                    node2
                        .request_response()
                        .send_response(peer_id, id, (protocol.clone(), resp.clone()))
                        .await
                        .expect("response sent");
                }
            );

            assert_eq!(response.expect("valid response"), resp);
        }

        let mut default_listener = node2
            .request_response()
            .listen_for_requests(())
            .await
            .unwrap();
        let (response, _) = futures::join!(
            async {
                node1
                    .request_response()
                    .send_request(node2_peer_id, "default-ping")
                    .await
            },
            async {
                let (peer_id, id, payload) =
                    default_listener.next().await.expect("default request");
                assert_eq!(peer_id, node1_peer_id);
                assert_eq!(payload, "default-ping");
                node2
                    .request_response()
                    .send_response(peer_id, id, "default-pong")
                    .await
                    .expect("default response sent");
            }
        );
        assert_eq!(response.expect("valid default response"), "default-pong");

        // Verify an unregistered protocol returns Disabled.
        let unknown = StreamProtocol::new("/connexa/rr-test/unknown");
        assert!(matches!(
            node1
                .request_response()
                .send_request(node2_peer_id, (unknown, "ping"))
                .await,
            Err(Error::Disabled {
                protocol: Protocol::RequestResponse
            })
        ));
    })
    .await;
}
