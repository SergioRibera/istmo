//! The HTTP client seam: one request in, one response out.

use std::future::Future;

use crate::TransportError;

/// A request the clients build (body already encoded).
pub type HttpRequest = http::Request<Vec<u8>>;
/// A response with its whole body read.
pub type HttpResponse = http::Response<Vec<u8>>;

/// Sends one HTTP request. APNs needs HTTP/2; the other providers work
/// over HTTP/1.1 too.
///
/// Implementations must not log or put the request URL in errors: APNs
/// paths and Web Push endpoints carry device tokens.
pub trait Transport: Send + Sync {
    /// Sends `request` and reads the whole response.
    fn send(
        &self,
        request: HttpRequest,
    ) -> impl Future<Output = Result<HttpResponse, TransportError>> + Send;
}

/// [`Transport`] over `reqwest` with rustls (ring) and HTTP/2 (ALPN for
/// `https`). Needs a Tokio runtime.
#[cfg(feature = "reqwest")]
#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    client: reqwest::Client,
}

#[cfg(feature = "reqwest")]
impl ReqwestTransport {
    /// A client with a 30 s timeout per request.
    pub fn new() -> Result<Self, TransportError> {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map(Self::from_client)
            .map_err(|e| TransportError::with_source("build HTTP client", e.without_url()))
    }

    /// Wraps an existing client (a proxy, other timeouts, or
    /// `http2_prior_knowledge` for a cleartext test server).
    #[must_use]
    pub const fn from_client(client: reqwest::Client) -> Self {
        Self { client }
    }
}

#[cfg(feature = "reqwest")]
impl Transport for ReqwestTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let request = reqwest::Request::try_from(request)
            .map_err(|e| TransportError::with_source("build request", e.without_url()))?;
        let response = self
            .client
            .execute(request)
            .await
            .map_err(|e| TransportError::with_source("send request", e.without_url()))?;
        let mut builder = http::Response::builder()
            .status(response.status())
            .version(response.version());
        if let Some(headers) = builder.headers_mut() {
            headers.extend(
                response
                    .headers()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone())),
            );
        }
        let body = response
            .bytes()
            .await
            .map_err(|e| TransportError::with_source("read response", e.without_url()))?;
        builder
            .body(body.to_vec())
            .map_err(|e| TransportError::with_source("build response", e))
    }
}
