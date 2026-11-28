mod common;

use connexa::error::{Error, Protocol};
use connexa::prelude::connection_limits::{ConnectionLimits, Exceeded};
use connexa::prelude::swarm::DialError;

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn get_and_set_connection_limits() {
    common::timeout(async {
        let (_peer1, peer1_id, peer1_addr) =
            common::spawn_connexa_with_config(|builder| builder).await;
        let (_peer2, peer2_id, peer2_addr) =
            common::spawn_connexa_with_config(|builder| builder).await;
        let (node, _, _) = common::spawn_connexa_with_config(|builder| {
            builder.with_connection_limits_with_config(|limits| {
                limits.with_max_established_outgoing(Some(1))
            })
        })
        .await;

        let current = node.connection_limits().get().await.unwrap();

        node.swarm().dial(peer1_addr).await.unwrap();
        assert!(node.swarm().is_connected(peer1_id).await.unwrap());

        let Error::Dial(error) = node.swarm().dial(peer2_addr.clone()).await.unwrap_err() else {
            panic!("dial returns a connection error");
        };
        let DialError::Denied { cause } = error.as_ref() else {
            panic!("connection limits deny the second outbound connection");
        };
        let exceeded = cause
            .downcast_ref::<Exceeded>()
            .expect("connection limit exceeded");
        assert_eq!(exceeded.limit(), 1);

        node.connection_limits()
            .set(current.with_max_established_outgoing(Some(2)))
            .await
            .unwrap();
        let _updated = node.connection_limits().get().await.unwrap();

        node.swarm().dial(peer2_addr).await.unwrap();
        assert!(node.swarm().is_connected(peer2_id).await.unwrap());
    })
    .await;
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn disabled_connection_limits_returns_errors() {
    common::timeout(async {
        let (node, _, _) = common::spawn_connexa_with_config(|builder| builder).await;
        for result in [
            node.connection_limits().get().await.map(|_| ()),
            node.connection_limits()
                .set(ConnectionLimits::default())
                .await,
        ] {
            assert!(matches!(
                result,
                Err(Error::Disabled {
                    protocol: Protocol::Other("connection_limits")
                })
            ));
        }
    })
    .await;
}
