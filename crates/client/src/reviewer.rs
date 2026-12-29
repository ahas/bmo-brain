//! Which agent reviews (docs/design.md, 「The reviewer」), as the service answers it and as it is chosen.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The reviewer's seat and how it stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Reviewer {
  /// Whether anything is reviewed.
  pub on: bool,
  /// The agent chosen; null for the agent named `reviewer`.
  pub agent: Option<String>,
  /// The code of why no ask is read now, while it is on; null where none stands in the way.
  pub resting: Option<String>,
}

/// The seat as it is chosen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewerChoice {
  pub on: bool,
  /// The agent's name; null or absent for the agent named `reviewer`.
  #[serde(default)]
  pub agent: Option<String>,
}
