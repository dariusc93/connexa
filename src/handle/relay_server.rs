use crate::error::ConnexaResult;
use crate::handle::Connexa;
use crate::types::RelayServerCommand;
use libp2p::relay::Status as RelayServerStatus;

pub struct ConnexaRelayServer<'a, T = (), K = crate::keystore::store::memory::MemoryKeystore> {
    connexa: &'a Connexa<T, K>,
}

impl<'a, T, K> Copy for ConnexaRelayServer<'a, T, K> {}

impl<'a, T, K> Clone for ConnexaRelayServer<'a, T, K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T, K> ConnexaRelayServer<'a, T, K>
where
    T: Send + Sync + 'static,
{
    pub(crate) fn new(connexa: &'a Connexa<T, K>) -> Self {
        Self { connexa }
    }

    pub async fn change_status(
        &self,
        status: impl Into<Option<RelayServerStatus>>,
    ) -> ConnexaResult<()> {
        let status = status.into();
        self.connexa
            .send_result_request(|resp| RelayServerCommand::StatusChanged { status, resp })
            .await
    }
}
