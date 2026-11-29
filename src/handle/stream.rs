use crate::error::{ConnexaResult, Error};
use crate::handle::Connexa;
use crate::types::StreamCommand;
use bytes::Bytes;
use libp2p::{PeerId, StreamProtocol};

pub struct ConnexaStream<'a, T, K> {
    connexa: &'a Connexa<T, K>,
}

impl<'a, T, K> Copy for ConnexaStream<'a, T, K> {}

impl<'a, T, K> Clone for ConnexaStream<'a, T, K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T, K> ConnexaStream<'a, T, K>
where
    T: Send + Sync + 'static,
{
    pub(crate) fn new(connexa: &'a Connexa<T, K>) -> Self {
        Self { connexa }
    }

    /// Creates a new stream with the specified protocol
    pub async fn new_stream(
        &self,
        protocol: StreamProtocol,
    ) -> ConnexaResult<libp2p_stream::IncomingStreams> {
        self.connexa
            .send_result_request(|resp| StreamCommand::NewStream { protocol, resp })
            .await
    }

    /// Gets a control handle for managing streams
    pub async fn control_handle(&self) -> ConnexaResult<libp2p_stream::Control> {
        self.connexa
            .send_result_request(|resp| StreamCommand::ControlHandle { resp })
            .await
    }

    /// Opens a stream with the specified protocol
    pub async fn open_stream(
        &self,
        peer_id: PeerId,
        protocol: impl IntoStreamProtocol,
    ) -> ConnexaResult<libp2p::Stream> {
        let protocol: StreamProtocol = protocol.into_protocol()?;

        let mut control = self.control_handle().await?;
        let stream = control
            .open_stream(peer_id, protocol)
            .await
            .map_err(std::io::Error::other)?;
        Ok(stream)
    }
}

pub trait IntoStreamProtocol {
    fn into_protocol(self) -> ConnexaResult<StreamProtocol>;
}

impl IntoStreamProtocol for StreamProtocol {
    fn into_protocol(self) -> ConnexaResult<StreamProtocol> {
        Ok(self)
    }
}

impl IntoStreamProtocol for String {
    fn into_protocol(self) -> ConnexaResult<StreamProtocol> {
        if !self.starts_with('/') {
            return Err(Error::InvalidProtocol { protocol: self });
        }
        Ok(StreamProtocol::try_from_owned(self).expect("leading slash was validated above"))
    }
}

impl IntoStreamProtocol for &String {
    fn into_protocol(self) -> ConnexaResult<StreamProtocol> {
        self.to_owned().into_protocol()
    }
}

impl IntoStreamProtocol for &'static str {
    fn into_protocol(self) -> ConnexaResult<StreamProtocol> {
        if !self.starts_with('/') {
            return Err(Error::InvalidProtocol {
                protocol: self.to_owned(),
            });
        }
        Ok(StreamProtocol::new(self))
    }
}

impl IntoStreamProtocol for Bytes {
    fn into_protocol(self) -> ConnexaResult<StreamProtocol> {
        let protocol = String::from_utf8_lossy(&self).to_string();
        protocol.into_protocol()
    }
}

impl IntoStreamProtocol for &Bytes {
    fn into_protocol(self) -> ConnexaResult<StreamProtocol> {
        let protocol = String::from_utf8_lossy(self).to_string();
        protocol.into_protocol()
    }
}

impl IntoStreamProtocol for Vec<u8> {
    fn into_protocol(self) -> ConnexaResult<StreamProtocol> {
        let protocol = String::from_utf8_lossy(&self).to_string();
        protocol.into_protocol()
    }
}

impl IntoStreamProtocol for &[u8] {
    fn into_protocol(self) -> ConnexaResult<StreamProtocol> {
        let protocol = String::from_utf8_lossy(self).to_string();
        protocol.into_protocol()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn into_stream_protocol_accepts_valid_inputs() {
        assert_eq!("/stream/1".into_protocol().unwrap().as_ref(), "/stream/1");
        assert_eq!(
            "/stream/2".to_string().into_protocol().unwrap().as_ref(),
            "/stream/2"
        );
        assert_eq!(
            b"/stream/3".as_slice().into_protocol().unwrap().as_ref(),
            "/stream/3"
        );
    }

    #[test]
    fn into_stream_protocol_rejects_invalid_inputs() {
        assert!(matches!(
            "stream/1".into_protocol(),
            Err(Error::InvalidProtocol { protocol }) if protocol == "stream/1"
        ));
        assert!(matches!(
            "".into_protocol(),
            Err(Error::InvalidProtocol { protocol }) if protocol.is_empty()
        ));
        assert!(matches!(
            "no-slash".to_string().into_protocol(),
            Err(Error::InvalidProtocol { protocol }) if protocol == "no-slash"
        ));
        assert!(matches!(
            b"no-slash".as_slice().into_protocol(),
            Err(Error::InvalidProtocol { protocol }) if protocol == "no-slash"
        ));
    }
}
