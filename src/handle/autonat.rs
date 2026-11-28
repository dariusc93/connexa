use crate::error::ConnexaResult;
use crate::handle::Connexa;
use crate::types::AutonatCommand;
use libp2p::autonat::NatStatus;
use libp2p::{Multiaddr, PeerId};

pub struct ConnexaAutonat<'a, T, K> {
    connexa: &'a Connexa<T, K>,
}

impl<'a, T, K> Copy for ConnexaAutonat<'a, T, K> {}

impl<'a, T, K> Clone for ConnexaAutonat<'a, T, K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T, K> ConnexaAutonat<'a, T, K>
where
    T: Send + Sync + 'static,
{
    pub(crate) fn new(connexa: &'a Connexa<T, K>) -> Self {
        Self { connexa }
    }

    /// Returns the assumed public address of the local node.
    pub async fn public_address(&self) -> ConnexaResult<Option<Multiaddr>> {
        self.connexa
            .send_result_request(|resp| AutonatCommand::PublicAddress { resp })
            .await
    }

    /// Returns the current NAT status of the local node
    pub async fn nat_status(&self) -> ConnexaResult<NatStatus> {
        self.connexa
            .send_result_request(|resp| AutonatCommand::NatStatus { resp })
            .await
    }

    /// Adds a peer to the list of servers used for probes.
    pub async fn add_server(
        &self,
        peer_id: PeerId,
        address: Option<Multiaddr>,
    ) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| AutonatCommand::AddServer {
                peer: peer_id,
                address,
                resp,
            })
            .await
    }

    /// Remove a peer from the list of servers.
    pub async fn remove_server(&self, peer_id: PeerId) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| AutonatCommand::RemoveServer {
                peer: peer_id,
                resp,
            })
            .await
    }

    /// Probes a specific address for external reachability
    pub async fn probe(&self, address: Multiaddr) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| AutonatCommand::Probe { address, resp })
            .await
    }
}
