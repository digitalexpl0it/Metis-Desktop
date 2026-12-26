use crate::mapping::MappingError;

#[derive(Debug, thiserror::Error)]
pub enum OidcError {
    #[error("request to {url} failed: {message}")]
    Http { url: String, message: String },
    #[error("{url} returned HTTP {status}")]
    Status { url: String, status: u16 },
    #[error("unexpected response from {url}: {message}")]
    Json { url: String, message: String },
    #[error("refusing untrusted URL {url}: {reason}")]
    UntrustedUrl { url: String, reason: &'static str },
    #[error("issuer mismatch: configured {expected}, provider says {actual}")]
    IssuerMismatch { expected: String, actual: String },
    #[error("the identity provider does not offer the device authorization grant")]
    NoDeviceFlow,
    #[error("the identity provider does not offer the authorization-code grant")]
    NoAuthCode,
    #[error("identity provider error {code}: {description}")]
    Provider { code: String, description: String },
    #[error("ID token rejected: {0}")]
    Token(String),
    #[error("not authorized: {0}")]
    NotAuthorized(String),
    #[error(transparent)]
    Mapping(#[from] MappingError),
    #[error("configuration error: {0}")]
    Config(String),
    #[error("cannot generate random bytes: {0}")]
    Random(String),
}
