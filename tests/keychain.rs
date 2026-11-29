#![cfg(feature = "ed25519")]

mod common;

use connexa::error::Error;
use connexa::keystore::{
    Error as KeystoreError, Keychain, generate_key, store::memory::MemoryKeystore,
};
use connexa::prelude::DefaultConnexaBuilder;
use connexa::prelude::identity::Keypair;

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn with_keychain_identity_creates_and_reuses_identity() {
    common::timeout(async {
        let keychain = Keychain::<MemoryKeystore>::new(generate_key());

        let first = DefaultConnexaBuilder::with_keychain_identity(keychain.clone(), "node-id")
            .enable_memory_transport()
            .build()
            .await
            .unwrap();
        let second = DefaultConnexaBuilder::with_keychain_identity(keychain.clone(), "node-id")
            .enable_memory_transport()
            .build()
            .await
            .unwrap();
        let loaded =
            DefaultConnexaBuilder::with_existing_keychain_identity(keychain.clone(), "node-id")
                .enable_memory_transport()
                .build()
                .await
                .unwrap();

        let expected = first.keypair().public().to_peer_id();
        assert_eq!(second.keypair().public().to_peer_id(), expected);
        assert_eq!(loaded.keypair().public().to_peer_id(), expected);
        assert_eq!(keychain.peer_id("node-id").await.unwrap(), expected);
    })
    .await;
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn with_existing_keychain_identity_errors_when_missing() {
    common::timeout(async {
        let keychain = Keychain::<MemoryKeystore>::new(generate_key());

        let result = DefaultConnexaBuilder::with_existing_keychain_identity(keychain, "missing")
            .enable_memory_transport()
            .build()
            .await;

        assert!(matches!(
            result,
            Err(Error::Keystore(KeystoreError::NotFound(label))) if label == "missing"
        ));
    })
    .await;
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn with_identity_and_keychain_exposes_active_keychain() {
    common::timeout(async {
        let identity = Keypair::generate_ed25519();
        let expected_peer = identity.public().to_peer_id();
        let keychain = Keychain::<MemoryKeystore>::new(generate_key());

        let node = DefaultConnexaBuilder::with_identity_and_keychain(identity, keychain)
            .unwrap()
            .enable_memory_transport()
            .build()
            .await
            .unwrap();

        assert_eq!(node.keypair().public().to_peer_id(), expected_peer);
        assert!(!node.keychain().is_disabled());

        let runtime_key = node.keychain().generate_ed25519("session").await.unwrap();
        assert_eq!(
            node.keychain().peer_id("session").await.unwrap(),
            runtime_key.public().to_peer_id()
        );
    })
    .await;
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn new_identity_with_set_keychain_persists_default_label() {
    common::timeout(async {
        let keychain = Keychain::<MemoryKeystore>::new(generate_key());

        let first = DefaultConnexaBuilder::new_identity()
            .set_keychain(keychain.clone())
            .enable_memory_transport()
            .build()
            .await
            .unwrap();
        let second = DefaultConnexaBuilder::new_identity()
            .set_keychain(keychain.clone())
            .enable_memory_transport()
            .build()
            .await
            .unwrap();

        let peer_id = first.keypair().public().to_peer_id();
        assert_eq!(second.keypair().public().to_peer_id(), peer_id);
        assert_eq!(keychain.peer_id("identity").await.unwrap(), peer_id);
    })
    .await;
}

#[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
async fn default_builder_exposes_disabled_keychain() {
    common::timeout(async {
        let node = DefaultConnexaBuilder::new_identity()
            .enable_memory_transport()
            .build()
            .await
            .unwrap();

        assert!(node.keychain().is_disabled());
        assert!(matches!(
            node.keychain().list().await,
            Err(KeystoreError::Disabled)
        ));
    })
    .await;
}
