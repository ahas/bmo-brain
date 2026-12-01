//! The road a call takes to the brain: its socket where one answers beside its port on this machine,
//! its address everywhere else (`docs/boundary-api.md`).

use axum::Json;
use axum::routing::get;
use bmo_brain_client::{BrainClient, Health};
use serde_json::json;

/// A stand-in brain answering its health as the road that brought the call named it.
fn road(said: &'static str) -> axum::Router {
  let body = json!({ "ready": true, "reason": null, "version": said, "rules": {} });
  axum::Router::new().route(
    "/health",
    get(move || {
      let body = body.clone();
      async move { Json::<Health>(serde_json::from_value(body).expect("the health shape")) }
    }),
  )
}

#[tokio::test]
async fn a_call_to_a_brain_with_a_socket_beside_its_port_is_answered_on_that_socket() {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let base = format!("http://{}", listener.local_addr().unwrap());
  let standing = bmo_app_transport::beside(&listener)
    .into_iter()
    .next()
    .expect("the socket beside the port");
  let (on_socket, held) = standing.into_parts();
  let over_address = tokio::spawn(async move { axum::serve(listener, road("address")).await });
  let over_socket = tokio::spawn(async move { axum::serve(on_socket, road("socket")).await });

  let health = BrainClient::new(&base, "the-token")
    .expect("the client takes the address")
    .health()
    .await
    .expect("the brain answered");
  assert_eq!(health.version, "socket", "the published client reached the brain by its socket");

  over_address.abort();
  over_socket.abort();
  drop(held);
}

#[tokio::test]
async fn a_call_to_a_brain_with_no_socket_beside_its_port_is_answered_on_its_address() {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let base = format!("http://{}", listener.local_addr().unwrap());
  if let Some(standing) = bmo_app_transport::path_for(&base) {
    let _ = std::fs::remove_file(standing);
  }
  let over_address = tokio::spawn(async move { axum::serve(listener, road("address")).await });

  let health = BrainClient::new(&base, "the-token")
    .expect("the client takes the address")
    .health()
    .await
    .expect("the brain answered");
  assert_eq!(health.version, "address", "with no socket the address carries the call");

  over_address.abort();
}
