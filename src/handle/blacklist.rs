use crate::error::ConnexaResult;
use crate::handle::Connexa;
use crate::prelude::PeerId;
use crate::types::BlacklistCommand;

pub struct ConnexaBlacklist<'a, T, K> {
    connexa: &'a Connexa<T, K>,
}

impl<'a, T, K> Copy for ConnexaBlacklist<'a, T, K> {}

impl<'a, T, K> Clone for ConnexaBlacklist<'a, T, K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T, K> ConnexaBlacklist<'a, T, K>
where
    T: Send + Sync + 'static,
{
    pub(crate) fn new(connexa: &'a Connexa<T, K>) -> Self {
        Self { connexa }
    }

    /// Adds a peer to the blacklist.
    pub async fn add(&self, peer_id: PeerId) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| BlacklistCommand::Add { peer_id, resp })
            .await
    }

    /// Removes a peer from the blacklist.
    pub async fn remove(&self, peer_id: PeerId) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| BlacklistCommand::Remove { peer_id, resp })
            .await
    }

    /// Retrieves the list of blacklisted peers.
    pub async fn list(&self) -> ConnexaResult<Vec<PeerId>> {
        self.connexa
            .send_result_request(|resp| BlacklistCommand::List { resp })
            .await
    }
}
