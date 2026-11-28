use crate::error::ConnexaResult;
use crate::handle::Connexa;
use crate::prelude::{Multiaddr, PeerId};
use crate::types::AutoRelayCommand;

pub struct ConnexaRelay<'a, T, K> {
    connexa: &'a Connexa<T, K>,
}

impl<'a, T, K> Copy for ConnexaRelay<'a, T, K> {}

impl<'a, T, K> Clone for ConnexaRelay<'a, T, K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T, K> ConnexaRelay<'a, T, K>
where
    T: Send + Sync + 'static,
{
    pub(crate) fn new(connexa: &'a Connexa<T, K>) -> Self {
        Self { connexa }
    }

    pub async fn add_static_relay(&self, peer_id: PeerId, addr: Multiaddr) -> ConnexaResult<bool> {
        self.connexa
            .send_result_request(|resp| AutoRelayCommand::AddStaticRelay {
                peer_id,
                relay_addr: addr,
                resp,
            })
            .await
    }

    pub async fn remove_static_relay(&self, peer_id: PeerId) -> ConnexaResult<bool> {
        self.connexa
            .send_result_request(|resp| AutoRelayCommand::RemoveStaticRelay { peer_id, resp })
            .await
    }

    pub async fn list_static_relays(&self) -> ConnexaResult<Vec<(PeerId, Vec<Multiaddr>)>> {
        self.connexa
            .send_result_request(|resp| AutoRelayCommand::ListStaticRelays { resp })
            .await
    }

    pub async fn get_static_relay(&self, peer_id: PeerId) -> ConnexaResult<Vec<Multiaddr>> {
        self.connexa
            .send_result_request(|resp| AutoRelayCommand::GetStaticRelay { peer_id, resp })
            .await
    }

    pub async fn enable_auto_relay(&self) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| AutoRelayCommand::EnableAutoRelay { resp })
            .await
    }

    pub async fn disable_auto_relay(&self) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| AutoRelayCommand::DisableAutoRelay { resp })
            .await
    }

    pub async fn reset_auto_relay(&self) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| AutoRelayCommand::ResetAutoRelay { resp })
            .await
    }

    pub async fn disable_relays(&self) -> ConnexaResult<()> {
        self.connexa
            .send_result_request(|resp| AutoRelayCommand::DisableRelays { resp })
            .await
    }
}
