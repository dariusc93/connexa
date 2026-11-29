mod common;

use connexa::prelude::{ConnexaSwarmEvent, Multiaddr, PeerId};
use futures::StreamExt;
use futures_timeout::TimeoutExt;
use libp2p::swarm::dial_opts::{DialOpts, PeerCondition};
use std::time::Duration;

use crate::common::spawn_connexa_with_default_key;

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_listen_on_address() {
    let node = spawn_connexa_with_default_key().await;
    let addr: Multiaddr = "/memory/0".parse().unwrap();

    let listener_id = node.swarm().listen_on(addr).await.unwrap();

    // Get the actual listening addresses
    let addrs = node
        .swarm()
        .get_listening_addresses(listener_id)
        .await
        .unwrap();
    assert!(
        !addrs.is_empty(),
        "Should have at least one listening address"
    );
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_listening_addresses() {
    let node = spawn_connexa_with_default_key().await;
    let addr: Multiaddr = "/memory/0".parse().unwrap();

    // Start listening
    let listener_id = node.swarm().listen_on(addr).await.unwrap();

    // verify listening id
    node.swarm()
        .get_listening_addresses(listener_id)
        .await
        .unwrap();
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_remove_listener() {
    let node = spawn_connexa_with_default_key().await;
    let addr: Multiaddr = "/memory/0".parse().unwrap();

    let listener_id = node.swarm().listen_on(addr).await.unwrap();

    // Verify we're listening
    let addrs = node
        .swarm()
        .get_listening_addresses(listener_id)
        .await
        .unwrap();
    assert!(!addrs.is_empty());

    // Remove the listener
    node.swarm().remove_listener(listener_id).await.unwrap();

    // Should no longer have this listener
    let result = node.swarm().get_listening_addresses(listener_id).await;
    assert!(result.is_err() || result.unwrap().is_empty());
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_external_addresses() {
    let node = spawn_connexa_with_default_key().await;
    let addr: Multiaddr = "/ip4/127.0.0.1/tcp/1234".parse().unwrap();

    // Initially no external addresses
    let addrs = node.swarm().external_addresses().await.unwrap();
    assert_eq!(addrs.len(), 1);

    // Add an external address
    node.swarm()
        .add_external_address(addr.clone())
        .await
        .unwrap();

    // Check external addresses
    let addrs = node.swarm().external_addresses().await.unwrap();
    assert_eq!(addrs.len(), 2);
    assert!(addrs.contains(&addr));
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_remove_external_address() {
    let node = spawn_connexa_with_default_key().await;
    let addr: Multiaddr = "/ip4/127.0.0.1/tcp/1234".parse().unwrap();

    // Add an external address
    node.swarm()
        .add_external_address(addr.clone())
        .await
        .unwrap();

    // Verify it was added
    let addrs = node.swarm().external_addresses().await.unwrap();
    assert_eq!(addrs.len(), 2);

    // Remove the external address
    node.swarm().remove_external_address(addr).await.unwrap();

    // Verify it was removed
    let addrs = node.swarm().external_addresses().await.unwrap();
    assert_eq!(addrs.len(), 1);
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_dial_and_connect() {
    let [
        (_node1, node1_peer_id, node1_addr),
        (node2, _node2_peer_id, _node2_addr),
    ] = common::spawn_connexa_nodes_with_default_keys::<2>().await;

    // Node2 dials node1
    node2.swarm().dial(node1_addr).await.unwrap();

    // Check if connected
    let is_connected = node2.swarm().is_connected(node1_peer_id).await.unwrap();
    assert!(is_connected);
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_connected_peers() {
    let [
        (node1, _node1_peer_id, node1_addr),
        (node2, node2_peer_id, _node2_addr),
        (node3, node3_peer_id, _node3_addr),
    ] = common::spawn_connexa_nodes_with_default_keys::<3>().await;

    // Initially no connected peers
    let peers = node1.swarm().connected_peers().await.unwrap();
    assert_eq!(peers.len(), 0);

    let mut listener = node1.swarm().listener().await.unwrap();

    // Node2 and Node3 connect to Node1
    node2.swarm().dial(node1_addr.clone()).await.unwrap();
    node3.swarm().dial(node1_addr).await.unwrap();

    // Node1 should have 2 connected peers
    let peers = async {
        loop {
            let peers = node1.swarm().connected_peers().await.unwrap();
            if peers.len() == 2 {
                break peers;
            }
            listener.next().await.expect("swarm listener is open");
        }
    }
    .timeout(common::DEFAULT_TIMEOUT)
    .await
    .expect("both peers should connect");
    assert_eq!(peers.len(), 2);

    let expected_peers = vec![node2_peer_id, node3_peer_id];

    for peer in expected_peers {
        assert!(peers.contains(&peer));
    }
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_disconnect_by_peer_id() {
    let [
        (_node1, node1_peer_id, node1_addr),
        (node2, _node2_peer_id, _node2_addr),
    ] = common::spawn_connexa_nodes_with_default_keys::<2>().await;

    // Establish connection
    node2.swarm().dial(node1_addr).await.unwrap();

    // Verify connection
    let is_connected = node2.swarm().is_connected(node1_peer_id).await.unwrap();
    assert!(is_connected);

    // Disconnect by PeerId

    node2.swarm().disconnect(node1_peer_id).await.unwrap();

    // Verify disconnection
    let is_connected = node2.swarm().is_connected(node1_peer_id).await.unwrap();
    assert!(!is_connected);
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_disconnect_by_connection_id() {
    let [
        (_node1, node1_peer_id, node1_addr),
        (node2, _node2_peer_id, _node2_addr),
    ] = common::spawn_connexa_nodes_with_default_keys::<2>().await;

    // Establish connection
    let connection_id = node2.swarm().dial(node1_addr).await.unwrap();

    // Verify connection
    let is_connected = node2.swarm().is_connected(node1_peer_id).await.unwrap();
    assert!(is_connected);

    // Disconnect by ConnectionId
    node2.swarm().disconnect(connection_id).await.unwrap();

    // Verify disconnection
    let is_connected = node2.swarm().is_connected(node1_peer_id).await.unwrap();
    assert!(!is_connected);
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_disconnect_by_peer_id_multiple_connections() {
    let [
        (_node1, node1_peer_id, node1_addr),
        (node2, _node2_peer_id, _node2_addr),
    ] = common::spawn_connexa_nodes_with_default_keys::<2>().await;

    let conn1 = node2
        .swarm()
        .dial(
            DialOpts::peer_id(node1_peer_id)
                .condition(PeerCondition::Always)
                .addresses(vec![node1_addr.clone()])
                .build(),
        )
        .await
        .unwrap();
    let conn2 = node2
        .swarm()
        .dial(
            DialOpts::peer_id(node1_peer_id)
                .condition(PeerCondition::Always)
                .addresses(vec![node1_addr])
                .build(),
        )
        .await
        .unwrap();
    assert_ne!(conn1, conn2);

    let mut listener = node2.swarm().listener().await.unwrap();

    node2
        .swarm()
        .disconnect(node1_peer_id)
        .timeout(common::DEFAULT_TIMEOUT)
        .await
        .expect("disconnect should complete")
        .unwrap();

    assert!(!node2.swarm().is_connected(node1_peer_id).await.unwrap());

    let mut closed_events = Vec::new();
    async {
        while closed_events.len() < 2 {
            if let Some(ConnexaSwarmEvent::ConnectionClosed {
                peer_id,
                num_established,
                ..
            }) = listener.next().await
                && peer_id == node1_peer_id
            {
                closed_events.push(num_established);
            }
        }
    }
    .timeout(common::DEFAULT_TIMEOUT)
    .await
    .expect("both connections should emit ConnectionClosed");

    assert_eq!(closed_events, vec![1, 0]);
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_concurrent_disconnect_by_peer_id() {
    let [
        (_node1, node1_peer_id, node1_addr),
        (node2, _node2_peer_id, _node2_addr),
    ] = common::spawn_connexa_nodes_with_default_keys::<2>().await;

    node2.swarm().dial(node1_addr).await.unwrap();
    assert!(node2.swarm().is_connected(node1_peer_id).await.unwrap());

    let (res1, res2) = futures::join!(
        async { node2.swarm().disconnect(node1_peer_id).await },
        async { node2.swarm().disconnect(node1_peer_id).await },
    );

    assert!(res1.is_ok(), "first disconnect failed: {res1:?}");
    assert!(res2.is_ok(), "second disconnect failed: {res2:?}");
    assert!(!node2.swarm().is_connected(node1_peer_id).await.unwrap());
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_concurrent_disconnect_by_connection_id() {
    let [
        (_node1, node1_peer_id, node1_addr),
        (node2, _node2_peer_id, _node2_addr),
    ] = common::spawn_connexa_nodes_with_default_keys::<2>().await;

    let connection_id = node2.swarm().dial(node1_addr).await.unwrap();
    assert!(node2.swarm().is_connected(node1_peer_id).await.unwrap());

    let (res1, res2) = futures::join!(
        async { node2.swarm().disconnect(connection_id).await },
        async { node2.swarm().disconnect(connection_id).await },
    );

    assert!(res1.is_ok(), "first disconnect failed: {res1:?}");
    assert!(res2.is_ok(), "second disconnect failed: {res2:?}");
    assert!(!node2.swarm().is_connected(node1_peer_id).await.unwrap());
}

// TODO: Uncomment when re-adding peer store
// #[tokio::test]
// async fn test_add_peer_address() {
//     let node1 = spawn_connexa_with_default_key().await;
//     let node2 = spawn_connexa_with_default_key().await;
//
//     let peer_id = node2.keypair().public().to_peer_id();
//     let addr: Multiaddr = "/memory/1234".parse().unwrap();
//
//     // Add peer address
//     node1
//         .swarm()
//         .add_peer_address(peer_id, addr.clone())
//         .await
//         .unwrap();
//
//     // Now we should be able to dial using just the PeerId
//     let dial_opts = DialOpts::peer_id(peer_id).build();
//
//     // This would fail without the address being added first
//     let result = node1.swarm().dial(dial_opts).await;
//     // The dial might fail because the address isn't actually listening,
//     // but the important part is that the address was added to the peer store
//     assert!(result.is_ok() || result.is_err());
// }

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_dial_with_dial_opts() {
    let [
        (_node1, node1_peer_id, node1_addr),
        (node2, _node2_peer_id, _node2_addr),
    ] = common::spawn_connexa_nodes_with_default_keys::<2>().await;

    // Create DialOpts with peer_id and addresses
    let dial_opts = DialOpts::peer_id(node1_peer_id)
        .addresses(vec![node1_addr])
        .build();

    // Node2 dials node1 using DialOpts
    node2.swarm().dial(dial_opts).await.unwrap();

    // Check if connected
    let is_connected = node2.swarm().is_connected(node1_peer_id).await.unwrap();
    assert!(is_connected);
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_connection_listener() {
    let [
        (node1, _node1_peer_id, node1_addr),
        (node2, _node2_peer_id, _node2_addr),
    ] = common::spawn_connexa_nodes_with_default_keys::<2>().await;

    let mut listener = node1.swarm().listener().await.unwrap();

    // Node2 connects to node1
    node2.swarm().dial(node1_addr).await.unwrap();

    // Wait for a connection event
    async move {
        loop {
            if let Some(ConnexaSwarmEvent::ConnectionEstablished { .. }) = listener.next().await {
                break;
            }
        }
    }
    .timeout(Duration::from_secs(2))
    .await
    .expect("Timeout waiting for connection event");
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_multiple_connections_same_peer() {
    let [
        (_node1, node1_peer_id, node1_addr),
        (node2, _node2_peer_id, _node2_addr),
        (node3, _node3_peer_id, _node3_addr),
    ] = common::spawn_connexa_nodes_with_default_keys::<3>().await;

    // Node2 connects to both addresses
    node2.swarm().dial(node1_addr.clone()).await.unwrap();
    node3.swarm().dial(node1_addr).await.unwrap();

    // Should still be connected (even with multiple connections)
    let is_connected1 = node2.swarm().is_connected(node1_peer_id).await.unwrap();
    assert!(is_connected1);
    let is_connected2 = node3.swarm().is_connected(node1_peer_id).await.unwrap();
    assert!(is_connected2)
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_is_connected_nonexistent_peer() {
    let node = spawn_connexa_with_default_key().await;
    let random_peer_id = PeerId::random();

    let is_connected = node.swarm().is_connected(random_peer_id).await.unwrap();
    assert!(!is_connected);
}

// FIXME: Maybe have another test to check for tcp properly, but using memory transport would make it easier to use in CI environment
// due to most restrains
#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_listening_on_invalid_address() {
    let node = spawn_connexa_with_default_key().await;

    // Try to listen on an invalid address (requires specific transport)
    let addr: Multiaddr = "/ip4/0.0.0.0/tcp/0".parse().unwrap();
    let result = node.swarm().listen_on(addr).await;

    // This should fail because we only enabled memory transport
    assert!(result.is_err());
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_dial_self() {
    let [(node, _node_peer_id, self_addr)] =
        common::spawn_connexa_nodes_with_default_keys::<1>().await;

    // Try to dial self
    let result = node.swarm().dial(self_addr).await;

    // Dialing self should fail
    assert!(result.is_err());
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_external_addresses_add_remove() {
    let node = spawn_connexa_with_default_key().await;

    let addr: Multiaddr = "/ip4/1.2.3.4/tcp/1234".parse().unwrap();

    // Add external address
    node.swarm()
        .add_external_address(addr.clone())
        .await
        .unwrap();

    // Check address is present
    let addrs = node.swarm().external_addresses().await.unwrap();
    assert_eq!(addrs.len(), 2);
    assert!(addrs.contains(&addr));

    // Remove address
    node.swarm()
        .remove_external_address(addr.clone())
        .await
        .unwrap();

    // Check address is removed
    let addrs = node.swarm().external_addresses().await.unwrap();
    assert_eq!(addrs.len(), 1);
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_pollable_callback_handles_ready_and_burst_reschedule() {
    use connexa::prelude::DefaultConnexaBuilder;
    use futures::channel::mpsc;
    use std::task::Poll;

    struct PollCtx {
        rx: Option<mpsc::UnboundedReceiver<usize>>,
        tx: mpsc::UnboundedSender<usize>,
    }

    let (in_tx, in_rx) = mpsc::unbounded();
    let (out_tx, mut out_rx) = mpsc::unbounded();

    let _node = DefaultConnexaBuilder::new_identity()
        .enable_memory_transport()
        .set_context(PollCtx {
            rx: Some(in_rx),
            tx: out_tx,
        })
        .set_pollable_callback(|cx, _swarm, _keychain, ctx| {
            let Some(rx) = ctx.rx.as_mut() else {
                return Poll::Pending;
            };
            match rx.poll_next_unpin(cx) {
                Poll::Ready(Some(value)) => {
                    let _ = ctx.tx.unbounded_send(value);
                    Poll::Ready(())
                }
                Poll::Ready(None) => {
                    ctx.rx = None;
                    Poll::Pending
                }
                Poll::Pending => Poll::Pending,
            }
        })
        .build()
        .await
        .unwrap();

    // Send more items than the per-tick burst limit (64) to exercise both immediate re-poll and reschedule.
    const COUNT: usize = 80;
    for i in 0..COUNT {
        in_tx.unbounded_send(i).unwrap();
    }

    let received = async {
        let mut items = Vec::with_capacity(COUNT);
        while items.len() < COUNT {
            items.push(out_rx.next().await.expect("output channel open"));
        }
        items
    }
    .timeout(common::DEFAULT_TIMEOUT)
    .await
    .expect("all items should be drained by pollable callback");

    assert_eq!(received, (0..COUNT).collect::<Vec<_>>());
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_pollable_callback_drives_swarm_immediately() {
    use connexa::prelude::DefaultConnexaBuilder;
    use futures::FutureExt;
    use futures::channel::oneshot;
    use std::task::Poll;

    struct DialCtx {
        dial_rx: Option<oneshot::Receiver<Multiaddr>>,
    }

    let [(node1, _node1_peer_id, node1_addr)] =
        common::spawn_connexa_nodes_with_default_keys::<1>().await;
    let mut node1_events = node1.swarm().listener().await.unwrap();

    let (dial_tx, dial_rx) = oneshot::channel();

    let node2 = DefaultConnexaBuilder::new_identity()
        .enable_memory_transport()
        .set_context(DialCtx {
            dial_rx: Some(dial_rx),
        })
        .set_pollable_callback(|cx, swarm, _keychain, ctx| {
            if let Some(rx) = ctx.dial_rx.as_mut()
                && let Poll::Ready(result) = rx.poll_unpin(cx)
            {
                ctx.dial_rx = None;
                if let Ok(addr) = result {
                    swarm.dial(addr).expect("valid dial address");
                }
            }
            Poll::Pending
        })
        .build()
        .await
        .unwrap();

    let node2_peer_id = node2.keypair().public().to_peer_id();
    dial_tx.send(node1_addr).unwrap();

    // Don't send any commands to node2 so the pollable callback's dial has to run on its own
    async {
        loop {
            if let Some(ConnexaSwarmEvent::ConnectionEstablished { peer_id, .. }) =
                node1_events.next().await
                && peer_id == node2_peer_id
            {
                break;
            }
        }
    }
    .timeout(common::DEFAULT_TIMEOUT)
    .await
    .expect("node2 pollable callback dial should connect promptly");
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_builder_type_transitions() {
    use connexa::keystore::{
        EncryptedEntry, Error as KeystoreError, KeyMetadata, Keychain, Keystore, generate_key,
        store::memory::MemoryKeystore,
    };
    use connexa::prelude::DefaultConnexaBuilder;
    use futures::channel::oneshot;

    struct CustomKeystore(MemoryKeystore);

    impl Keystore for CustomKeystore {
        async fn put(&self, entry: EncryptedEntry) -> Result<(), KeystoreError> {
            self.0.put(entry).await
        }
        async fn put_many(&self, entries: Vec<EncryptedEntry>) -> Result<(), KeystoreError> {
            self.0.put_many(entries).await
        }
        async fn get(&self, label: &str) -> Result<Option<EncryptedEntry>, KeystoreError> {
            self.0.get(label).await
        }
        async fn list(&self) -> Result<Vec<KeyMetadata>, KeystoreError> {
            self.0.list().await
        }
        async fn remove(&self, label: &str) -> Result<bool, KeystoreError> {
            self.0.remove(label).await
        }
    }

    struct CounterCtx {
        count: usize,
    }

    enum CustomCmd {
        Increment(oneshot::Sender<usize>),
    }

    // Transition B, Ctx, Cmd, S, and K starting from DefaultConnexaBuilder with no turbofish
    let keychain = Keychain::new_with_store(generate_key(), CustomKeystore(MemoryKeystore::default()));
    let node = DefaultConnexaBuilder::new_identity()
        .enable_memory_transport()
        .with_custom_behaviour(|_| Ok(libp2p::swarm::dummy::Behaviour))
        .set_context(CounterCtx { count: 10 })
        .with_peer_store_with_store(())
        .set_keychain(keychain)
        .set_custom_task_callback(|_swarm, keychain, ctx, cmd| match cmd {
            CustomCmd::Increment(resp) => {
                assert!(!keychain.is_disabled());
                ctx.count += 1;
                let _ = resp.send(ctx.count);
            }
        })
        .build()
        .await
        .unwrap();

    let (tx, rx) = oneshot::channel();
    node.send_custom_event(CustomCmd::Increment(tx))
        .await
        .unwrap();
    assert_eq!(rx.await.unwrap(), 11);
    assert!(!node.keychain().is_disabled());
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_command_burst_beyond_poll_limit() {
    let node = spawn_connexa_with_default_key().await;
    let random_peer = PeerId::random();

    // Exceed the 64-command per-poll cap to ensure ConnexaTask reschedules and drains the rest
    const COUNT: usize = 150;
    let futures: Vec<_> = (0..COUNT)
        .map(|_| async { node.swarm().is_connected(random_peer).await.unwrap() })
        .collect();

    let results = futures::future::join_all(futures)
        .timeout(common::DEFAULT_TIMEOUT)
        .await
        .expect("all queued commands should complete across poll bursts");

    assert_eq!(results.len(), COUNT);
    assert!(results.into_iter().all(|connected| !connected));
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn test_custom_swarm_listener_buffer_size() {
    use connexa::prelude::DefaultConnexaBuilder;
    use futures::FutureExt;

    let node = DefaultConnexaBuilder::new_identity()
        .enable_memory_transport()
        .set_listener_buffers(|cfg| cfg.with_swarm(1))
        .build()
        .await
        .unwrap();

    // Do not drain the listener yet so the bounded channel fills up
    let mut listener = node.swarm().listener().await.unwrap();

    for _ in 0..5 {
        let addr: Multiaddr = "/memory/0".parse().unwrap();
        node.swarm().listen_on(addr).await.unwrap();
    }

    // futures::channel::mpsc::channel(1) holds buffer (1) + 1 sender slot = 2 items
    let mut buffered = 0;
    while let Some(Some(event)) = listener.next().now_or_never() {
        assert!(matches!(event, ConnexaSwarmEvent::NewListenAddr { .. }));
        buffered += 1;
    }
    assert_eq!(buffered, 2);
}

#[cfg(not(target_arch = "wasm32"))]
#[tokio::test]
async fn test_connexa_task_inherits_captured_span() {
    use connexa::prelude::DefaultConnexaBuilder;
    use futures::channel::oneshot;
    use std::sync::atomic::{AtomicU64, Ordering};

    // Minimal subscriber that records entered span IDs on the current thread
    struct IdSubscriber {
        next_id: AtomicU64,
    }

    thread_local! {
        static ENTERED_SPANS: std::cell::RefCell<Vec<tracing::span::Id>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    impl tracing::Subscriber for IdSubscriber {
        fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            let raw = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::span::Id::from_u64(raw)
        }
        fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}
        fn event(&self, _event: &tracing::Event<'_>) {}
        fn enter(&self, span: &tracing::span::Id) {
            ENTERED_SPANS.with(|stack| stack.borrow_mut().push(span.clone()));
        }
        fn exit(&self, _span: &tracing::span::Id) {
            ENTERED_SPANS.with(|stack| {
                stack.borrow_mut().pop();
            });
        }
    }

    let dispatch = tracing::Dispatch::new(IdSubscriber {
        next_id: AtomicU64::new(0),
    });
    let _guard = tracing::dispatcher::set_default(&dispatch);

    let build_span = tracing::info_span!("connexa_test_span");
    let expected_id = build_span.id().expect("subscriber assigns span id");

    let node = DefaultConnexaBuilder::new_identity()
        .enable_memory_transport()
        .set_span(build_span)
        .set_custom_task_callback(
            |_swarm, _keychain, _ctx, resp: oneshot::Sender<Option<tracing::span::Id>>| {
                let active = ENTERED_SPANS.with(|stack| stack.borrow().last().cloned());
                let _ = resp.send(active);
            },
        )
        .build()
        .await
        .unwrap();

    assert_eq!(node.span().id(), Some(expected_id.clone()));
    // Outside the background task the span is not entered on this thread
    assert!(ENTERED_SPANS.with(|stack| stack.borrow().is_empty()));

    let (tx, rx) = oneshot::channel();
    node.send_custom_event(tx).await.unwrap();
    let task_span_id = rx
        .timeout(common::DEFAULT_TIMEOUT)
        .await
        .expect("custom command should resolve")
        .unwrap();

    assert_eq!(task_span_id, Some(expected_id));
}
