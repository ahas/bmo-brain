//! The account service the data root's env file names (docs/boundary-api.md, 「Declarations and holders」): one
//! naming an address but no token is refused naming both token variables.

use bmo_brain::chain::account_service;

#[test]
fn an_address_without_a_token_is_refused_naming_both_variables() {
  let root = std::env::temp_dir().join(format!("brain-account-service-{}", std::process::id()));

  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(root.join("env")).unwrap();
  std::fs::write(root.join("env/web.env"), "WEB_ADDRESS=http://127.0.0.1:9\n").unwrap();

  let refused = account_service(Some(&root)).expect_err("no token is named");

  assert!(refused.contains("WEB_TOKEN") && refused.contains("WEB_TOKEN_FILE"), "{refused}");
}
