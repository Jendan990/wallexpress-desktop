use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("network error: {0}")]
    Network(String),

    #[error("{provider} rate limit reached; wait a minute and try again")]
    RateLimited { provider: &'static str },

    #[error("{provider} refused the request (HTTP {status}); the content may need an account, which WallExpress doesn't use yet")]
    Unauthorized { provider: &'static str, status: u16 },

    #[error("not found: {0}")]
    NotFound(String),

    #[error("{provider} answered with HTTP {status}")]
    Status { provider: &'static str, status: u16 },

    #[error("unexpected answer from {provider}: {message}")]
    BadResponse {
        provider: &'static str,
        message: String,
    },

    /// A safety check stopped a download (wrong host, not an image, too big, ...).
    #[error("download refused: {0}")]
    Rejected(String),

    #[error("invalid request: {0}")]
    Invalid(String),

    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<ureq::Error> for ProviderError {
    fn from(e: ureq::Error) -> Self {
        ProviderError::Network(e.to_string())
    }
}
