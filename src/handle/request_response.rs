use crate::error::{ConnexaResult, Error};
use crate::handle::Connexa;
use crate::types::RequestResponseCommand;
use bytes::Bytes;
use futures::StreamExt;
use futures::stream::BoxStream;
use indexmap::IndexSet;
use libp2p::request_response::InboundRequestId;
use libp2p::{PeerId, StreamProtocol};
use std::io::Result as IoResult;

pub struct ConnexaRequestResponse<'a, T, K> {
    connexa: &'a Connexa<T, K>,
}

impl<'a, T, K> Copy for ConnexaRequestResponse<'a, T, K> {}

impl<'a, T, K> Clone for ConnexaRequestResponse<'a, T, K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T, K> ConnexaRequestResponse<'a, T, K>
where
    T: Send + Sync + 'static,
{
    pub(crate) fn new(connexa: &'a Connexa<T, K>) -> Self {
        Self { connexa }
    }

    /// Listen for incoming requests on a specified protocol
    pub async fn listen_for_requests(
        &self,
        protocol: impl TryInto<OptionalStreamProtocol, Error: Into<Error>>,
    ) -> ConnexaResult<BoxStream<'static, (PeerId, InboundRequestId, Bytes)>> {
        let protocol = protocol.try_into().map_err(Into::into)?.into_inner();
        self.connexa
            .send_result_request(|resp| RequestResponseCommand::ListenForRequests {
                protocol,
                resp,
            })
            .await
            .map(StreamExt::boxed)
    }

    /// Send a request to multiple peers, returning a stream of responses
    pub async fn send_requests(
        &self,
        peers: impl IntoIterator<Item = PeerId>,
        request: impl IntoRequest,
    ) -> ConnexaResult<BoxStream<'static, (PeerId, ConnexaResult<Bytes>)>> {
        let peers = IndexSet::from_iter(peers);
        let (protocol, request) = request.into_request()?;
        let protocol = protocol.into_inner();

        if peers.is_empty() {
            return Err(Error::InvalidConfig("no peers were provided".into()));
        }
        if request.is_empty() {
            return Err(Error::InvalidConfig("request is empty".into()));
        }

        self.connexa
            .send_result_request(|resp| RequestResponseCommand::SendRequests {
                protocol,
                peers,
                request,
                resp,
            })
            .await
            .map(StreamExt::boxed)
    }

    /// Send a request to a single peer and await the response
    pub async fn send_request(
        &self,
        peer_id: PeerId,
        request: impl IntoRequest,
    ) -> ConnexaResult<Bytes> {
        let (protocol, request) = request.into_request()?;
        let protocol = protocol.into_inner();

        if request.is_empty() {
            return Err(Error::InvalidConfig("request is empty".into()));
        }

        let fut = self
            .connexa
            .send_result_request(|resp| RequestResponseCommand::SendRequest {
                protocol,
                peer_id,
                request,
                resp,
            })
            .await?;
        fut.await
    }

    /// Send a response to a specific inbound request
    pub async fn send_response(
        &self,
        peer_id: PeerId,
        request_id: InboundRequestId,
        response: impl IntoRequest,
    ) -> ConnexaResult<()> {
        let (protocol, response) = response.into_request()?;
        let protocol = protocol.into_inner();

        if response.is_empty() {
            return Err(Error::InvalidConfig("response is empty".into()));
        }

        self.connexa
            .send_result_request(|resp| RequestResponseCommand::SendResponse {
                protocol,
                peer_id,
                request_id,
                response,
                resp,
            })
            .await
    }
}

#[derive(Clone, Default)]
pub struct OptionalStreamProtocol(pub(crate) Option<StreamProtocol>);

impl OptionalStreamProtocol {
    pub(crate) fn into_inner(self) -> Option<StreamProtocol> {
        self.0
    }
}

impl From<()> for OptionalStreamProtocol {
    fn from(_: ()) -> Self {
        Self(None)
    }
}

impl From<StreamProtocol> for OptionalStreamProtocol {
    fn from(protocol: StreamProtocol) -> Self {
        Self(Some(protocol))
    }
}

impl From<Option<StreamProtocol>> for OptionalStreamProtocol {
    fn from(protocol: Option<StreamProtocol>) -> Self {
        Self(protocol)
    }
}

impl TryFrom<String> for OptionalStreamProtocol {
    type Error = Error;

    fn try_from(protocol: String) -> Result<Self, Self::Error> {
        if !protocol.starts_with('/') {
            return Err(Error::InvalidProtocol { protocol });
        }
        let protocol =
            StreamProtocol::try_from_owned(protocol).expect("leading slash was validated above");
        Ok(Self(Some(protocol)))
    }
}

impl TryFrom<&String> for OptionalStreamProtocol {
    type Error = Error;

    fn try_from(protocol: &String) -> Result<Self, Self::Error> {
        Self::try_from(protocol.to_owned())
    }
}

impl TryFrom<&'static str> for OptionalStreamProtocol {
    type Error = Error;

    fn try_from(protocol: &'static str) -> Result<Self, Self::Error> {
        if !protocol.starts_with('/') {
            return Err(Error::InvalidProtocol {
                protocol: protocol.to_owned(),
            });
        }
        Ok(Self(Some(StreamProtocol::new(protocol))))
    }
}

// TODO: Move into a macro
pub trait IntoRequest {
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)>;
}

impl IntoRequest for Bytes {
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        Ok((OptionalStreamProtocol::default(), self))
    }
}

impl<const N: usize> IntoRequest for [u8; N] {
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        IntoRequest::into_request(Bytes::copy_from_slice(&self))
    }
}

impl<const N: usize> IntoRequest for &[u8; N] {
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        IntoRequest::into_request(Bytes::copy_from_slice(self))
    }
}

impl IntoRequest for Vec<u8> {
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        IntoRequest::into_request(Bytes::from(self))
    }
}

impl IntoRequest for &[u8] {
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        IntoRequest::into_request(Bytes::copy_from_slice(self))
    }
}

impl IntoRequest for String {
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        IntoRequest::into_request(Bytes::from(self.into_bytes()))
    }
}

impl IntoRequest for &String {
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        IntoRequest::into_request(self.as_bytes())
    }
}

impl IntoRequest for &str {
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        IntoRequest::into_request(self.to_string())
    }
}

impl<F> IntoRequest for F
where
    F: FnOnce() -> IoResult<Bytes>,
{
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        IntoRequest::into_request((OptionalStreamProtocol::default(), self))
    }
}

impl<P> IntoRequest for (P, Bytes)
where
    P: TryInto<OptionalStreamProtocol, Error: Into<Error>>,
{
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        let (protocol, request) = self;
        Ok((protocol.try_into().map_err(Into::into)?, request))
    }
}

impl<const N: usize, P> IntoRequest for (P, [u8; N])
where
    P: TryInto<OptionalStreamProtocol, Error: Into<Error>>,
{
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        IntoRequest::into_request((self.0, &self.1))
    }
}

impl<const N: usize, P> IntoRequest for (P, &[u8; N])
where
    P: TryInto<OptionalStreamProtocol, Error: Into<Error>>,
{
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        IntoRequest::into_request((self.0, Bytes::copy_from_slice(self.1)))
    }
}

impl<P> IntoRequest for (P, Vec<u8>)
where
    P: TryInto<OptionalStreamProtocol, Error: Into<Error>>,
{
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        IntoRequest::into_request((self.0, Bytes::from(self.1)))
    }
}

impl<P> IntoRequest for (P, &[u8])
where
    P: TryInto<OptionalStreamProtocol, Error: Into<Error>>,
{
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        IntoRequest::into_request((self.0, Bytes::copy_from_slice(self.1)))
    }
}

impl<P> IntoRequest for (P, String)
where
    P: TryInto<OptionalStreamProtocol, Error: Into<Error>>,
{
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        IntoRequest::into_request((self.0, self.1.into_bytes()))
    }
}

impl<P> IntoRequest for (P, &String)
where
    P: TryInto<OptionalStreamProtocol, Error: Into<Error>>,
{
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        IntoRequest::into_request((self.0, self.1.as_bytes()))
    }
}

impl<P> IntoRequest for (P, &str)
where
    P: TryInto<OptionalStreamProtocol, Error: Into<Error>>,
{
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        IntoRequest::into_request((self.0, self.1.to_string()))
    }
}

impl<P, F> IntoRequest for (P, F)
where
    P: TryInto<OptionalStreamProtocol, Error: Into<Error>>,
    F: FnOnce() -> IoResult<Bytes>,
{
    fn into_request(self) -> ConnexaResult<(OptionalStreamProtocol, Bytes)> {
        let (protocol, request) = self;
        let protocol = protocol.try_into().map_err(Into::into)?;
        let request = request()?;
        Ok((protocol, request))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_stream_protocol_accepts_valid_inputs() {
        assert!(OptionalStreamProtocol::from(()).into_inner().is_none());
        assert_eq!(
            OptionalStreamProtocol::try_from("/proto/1")
                .unwrap()
                .into_inner()
                .unwrap()
                .as_ref(),
            "/proto/1"
        );
        let owned = "/proto/2".to_string();
        assert_eq!(
            OptionalStreamProtocol::try_from(&owned)
                .unwrap()
                .into_inner()
                .unwrap()
                .as_ref(),
            "/proto/2"
        );
        assert_eq!(
            OptionalStreamProtocol::try_from(owned)
                .unwrap()
                .into_inner()
                .unwrap()
                .as_ref(),
            "/proto/2"
        );
    }

    #[test]
    fn optional_stream_protocol_rejects_invalid_inputs() {
        assert!(matches!(
            OptionalStreamProtocol::try_from("proto/1"),
            Err(Error::InvalidProtocol { protocol }) if protocol == "proto/1"
        ));
        assert!(matches!(
            OptionalStreamProtocol::try_from("".to_string()),
            Err(Error::InvalidProtocol { protocol }) if protocol.is_empty()
        ));
        let bad = "no-leading-slash".to_string();
        assert!(matches!(
            OptionalStreamProtocol::try_from(&bad),
            Err(Error::InvalidProtocol { protocol }) if protocol == "no-leading-slash"
        ));
        assert!(matches!(
            ("missing-slash", "ping").into_request(),
            Err(Error::InvalidProtocol { protocol }) if protocol == "missing-slash"
        ));
        assert!(matches!(
            (bad, b"ping").into_request(),
            Err(Error::InvalidProtocol { protocol }) if protocol == "no-leading-slash"
        ));
    }
}
