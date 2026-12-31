//! A port of this machine that refuses connections and that nothing else is given.

use std::net::{TcpListener, TcpStream};

/// Keeps the port taken while it lives.
pub(crate) struct Held {
    _connection: [TcpStream; 2],
}

/// A listener's port after the listener is gone, while a connection it accepted is open: no
/// `bind(0)` or `connect` is given the port meanwhile, and a test can still bind it by number.
///
/// A socket that is bound but never listens would not do: macOS drops the segment instead of
/// refusing it, so the connect hangs until its timeout.
#[allow(
    clippy::unwrap_used,
    reason = "a test helper, outside a `#[test]` function"
)]
pub(crate) fn refusing_port() -> (u16, Held) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let server = listener.accept().unwrap().0;
    let held = Held {
        _connection: [client, server],
    };
    (port, held)
}
