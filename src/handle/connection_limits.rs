use crate::error::ConnexaResult;
use crate::handle::Connexa;
use crate::types::ConnectionLimitsCommand;
use libp2p_connection_limits::ConnectionLimits;

pub struct ConnexaConnectionLimits<'a, T, K> {
    connexa: &'a Connexa<T, K>,
}

impl<'a, T, K> Copy for ConnexaConnectionLimits<'a, T, K> {}

impl<'a, T, K> Clone for ConnexaConnectionLimits<'a, T, K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T, K> ConnexaConnectionLimits<'a, T, K>
where
    T: Send + Sync + 'static,
{
    pub(crate) fn new(connexa: &'a Connexa<T, K>) -> Self {
        Self { connexa }
    }

    /// Returns the currently active connection limits.
    pub async fn get(&self) -> ConnexaResult<ConnectionLimits> {
        self.connexa
            .send_result_request(|resp| ConnectionLimitsCommand::Get { resp })
            .await
    }

    /// Replaces the currently active connection limits.
    pub async fn set(&self, limits: ConnectionLimits) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| ConnectionLimitsCommand::Set { limits, resp })
            .await
    }
}
