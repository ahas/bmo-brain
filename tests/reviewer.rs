//! The reviewer's seat as the service first makes it (docs/design.md, 「The reviewer」).

use crate::support::{Served, brain_of};

async fn made(served: &Served, classifier_named: bool) -> bool {
  served.store.seat_reviewer(classifier_named).await.unwrap();
  served.store.reviewer().on
}

#[tokio::test]
async fn a_new_install_starts_on_and_a_standing_one_only_where_it_named_a_classifier() {
  let new = Served::new().await;
  new.store.base_made().await.unwrap();
  assert!(made(&new, false).await, "the base alone is no standing brain");

  let named = Served::new().await;
  brain_of(&named.client).await;
  assert!(made(&named, true).await);

  let standing = Served::new().await;
  brain_of(&standing.client).await;
  assert!(!made(&standing, false).await);
  assert!(!made(&standing, true).await, "a seat once made is kept");
}
