//! The review of the base (docs/design.md, 「Raising a memory to the base」): how the service's last pass over
//! the agents' brains came out, and what waits on the administrator.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Why a pass left memories unasked or unanswered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BaseStopped {
  /// The review is off, or no gateway is configured.
  NoClassifier,
  /// The reviewer's agent does not answer.
  NoAnswer,
  /// The candidates waiting are as many as a pass raises to.
  Full,
}

/// The latest pass for the base, and the candidates waiting now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BaseReview {
  /// Whether a pass is going.
  pub running: bool,
  /// When the last pass ended; null before the first one has.
  pub ended_at: Option<i64>,
  /// The memories the last pass left without a verdict.
  pub waiting: i64,
  /// The candidates waiting on a decision.
  pub candidates: i64,
  /// Why the last pass stopped short, where it did.
  pub stopped: Option<BaseStopped>,
  /// The last pass's failure, where one failed.
  pub error: Option<String>,
}
