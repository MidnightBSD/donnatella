//! Error type for donnatella-net.

use std::fmt;

#[derive(Debug)]
pub enum Error {
    Url(crate::url::ParseError),
    Io(std::io::Error),
    Tls(String),
    Http(String),
    UnsupportedScheme(String),
    TooManyRedirects,
    ResponseTooLarge,
    InvalidResponse(String),
    H2(String),
    H3(String),
    /// The proxy could not be reached or would not make the connection.
    Proxy(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Url(e) => write!(f, "url error: {}", e),
            Error::Io(e) => write!(f, "io error: {}", e),
            Error::Tls(e) => write!(f, "tls error: {}", e),
            Error::Http(e) => write!(f, "http error: {}", e),
            Error::UnsupportedScheme(s) => write!(f, "unsupported scheme: {}", s),
            Error::TooManyRedirects => write!(f, "too many redirects"),
            Error::ResponseTooLarge => write!(f, "response body exceeds the requested limit"),
            Error::InvalidResponse(e) => write!(f, "invalid response: {}", e),
            Error::H2(e) => write!(f, "http/2 error: {}", e),
            Error::H3(e) => write!(f, "http/3 error: {}", e),
            Error::Proxy(e) => write!(f, "proxy error: {}", e),
        }
    }
}

impl std::error::Error for Error {}

impl From<crate::url::ParseError> for Error {
    fn from(e: crate::url::ParseError) -> Self {
        Error::Url(e)
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::FileTooLarge {
            return Error::ResponseTooLarge;
        }
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;
