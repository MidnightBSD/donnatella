//! Cancellation of in-flight subresource requests.

use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex};

use crate::{Error, Result};

#[derive(Clone, Debug, Default)]
pub struct RequestCancellation(Arc<Mutex<State>>);

#[derive(Debug, Default)]
enum State {
    #[default]
    Idle,
    Connected(TcpStream),
    Cancelled,
}

impl RequestCancellation {
    /// Stop any active connection and reject subsequent connection attempts
    /// that use this handle, including redirect and protocol fallback hops.
    pub fn cancel(&self) {
        let previous = std::mem::replace(&mut *self.0.lock().unwrap(), State::Cancelled);
        if let State::Connected(stream) = previous {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    pub(super) fn check(&self) -> Result<()> {
        if matches!(*self.0.lock().unwrap(), State::Cancelled) {
            return Err(Error::Http("request cancelled".into()));
        }
        Ok(())
    }

    pub(super) fn attach(&self, stream: &TcpStream) -> Result<()> {
        let mut state = self.0.lock().unwrap();
        if matches!(*state, State::Cancelled) {
            return Err(Error::Http("request cancelled".into()));
        }
        *state = State::Connected(stream.try_clone()?);
        Ok(())
    }
}
