//! An address nobody listens on, for the service's tests and its tool's.

use std::net::SocketAddr;

use tokio::net::TcpSocket;

/// The socket holds its port, so no other test takes it, and every connection is refused for as long as it is held.
pub fn unheard_address() -> (TcpSocket, SocketAddr) {
  let socket = TcpSocket::new_v4().unwrap();
  socket.bind(([127, 0, 0, 1], 0).into()).unwrap();
  let address = socket.local_addr().unwrap();
  (socket, address)
}
