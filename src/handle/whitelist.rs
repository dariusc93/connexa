use crate::error::ConnexaResult;
use crate::handle::Connexa;
use crate::prelude::PeerId;
use crate::types::WhitelistCommand;

pub struct ConnexaWhitelist<'a, T, K> {
    connexa: &'a Connexa<T, K>,
}

impl<'a, T, K> Copy for ConnexaWhitelist<'a, T, K> {}

impl<'a, T, K> Clone for ConnexaWhitelist<'a, T, K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T, K> ConnexaWhitelist<'a, T, K>
where
    T: Send + Sync + 'static,
{
    pub(crate) fn new(connexa: &'a Connexa<T, K>) -> Self {
        Self { connexa }
    }

    /// Adds a peer to the whitelist.
    pub async fn add(&self, peer_id: PeerId) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| WhitelistCommand::Add { peer_id, resp })
            .await
    }

    /// Removes a peer from the whitelist.
    pub async fn remove(&self, peer_id: PeerId) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| WhitelistCommand::Remove { peer_id, resp })
            .await
    }

    /// Retrieves the list of whitelisted peers.
    pub async fn list(&self) -> ConnexaResult<Vec<PeerId>> {
        self.connexa
            .send_result_request(|resp| WhitelistCommand::List { resp })
            .await
    }
}
