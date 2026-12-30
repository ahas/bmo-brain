//! What a holder leaves in the brains, and the moves and removals that reach across them (docs/design.md in the
//! brain's repository).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::wire::Labels;
use crate::{BrainKind, SubjectKey};

/// What a removal of an account's or a unit's brains takes: the brains and every memory row they hold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrainsHeld {
  pub brains: i64,
  pub memories: i64,
}

/// What a removal would take now, nothing changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemovalCounts {
  pub counts: BrainsHeld,
}

/// What a removal took.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Removed {
  pub removed: BrainsHeld,
}

/// A room whose number changed, and how its messages' numbers changed with it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomMove {
  pub from_room_id: i64,
  pub to_room_id: i64,
  /// One entry for each number that changed, no `from` twice; a number not listed keeps its value.
  pub messages: Vec<MessageMove>,
}

/// One message's number before a room's move and after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MessageMove {
  pub from: i64,
  pub to: i64,
}

/// What a room's move changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RoomMoved {
  pub moved: RoomRows,
}

/// The rows a room's move changed, by kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RoomRows {
  /// The room's subjects, renamed or merged into the one standing for the new number.
  pub subjects: i64,
  /// The merged subjects' links.
  pub subject_links: i64,
  /// The memories whose labels named the room.
  pub memories: i64,
}

/// The keys one person is known by, to be joined in every brain.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PersonJoin {
  /// Two to 50 keys, none twice; the subject under the first stands where a brain holds one.
  pub keys: Vec<String>,
}

/// What a join of a person's keys changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonJoined {
  pub joined: JoinedRows,
}

/// The rows a join changed, by kind, over every brain.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JoinedRows {
  /// The subjects merged into the one standing for the person.
  pub subjects: i64,
  /// The merged subjects' links.
  pub subject_links: i64,
  /// The further keys recorded for a standing subject.
  pub keys: i64,
}

/// The company an organisation unit's removal names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrgUnitQuery {
  pub company: String,
}

/// One memory a holder declares, standing in every agent's brain until its holder withdraws it
/// (`docs/design.md`, 「What a holder leaves」).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeclaredMemory {
  /// The holder's own identifier for the row, unique among its set.
  pub key: String,
  #[serde(rename = "type")]
  pub kind: String,
  pub text: String,
  /// Who wrote it; the holder's key where none is given.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub actor_name: Option<String>,
  /// The subjects it is about, by type and key, each made where it does not stand yet.
  #[serde(default)]
  pub subjects: Vec<SubjectKey>,
  /// 1 to 10; 5 where none is given.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub importance: Option<i64>,
  /// When it began to hold; now where none is given.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub valid_from: Option<i64>,
  #[serde(default)]
  pub labels: Labels,
  /// The situations that bring it to mind, each in a node's words. A row giving none of `situations`,
  /// `matters` and `always` keeps the ties it has.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub situations: Option<Vec<String>>,
  /// The matters that bring it to mind, each in a node's words.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub matters: Option<Vec<String>>,
  /// True where it is to stand before every turn.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub always: Option<bool>,
}

/// The launch line a piece of prompt text goes into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PromptLine {
  Chat,
  Worker,
}

impl PromptLine {
  pub fn name(self) -> &'static str {
    match self {
      Self::Chat => "chat",
      Self::Worker => "worker",
    }
  }
}

/// A moment a piece is held to: the part a session takes in a live talk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PromptWhen {
  TalkApart,
  TalkWorking,
  TalkBeside,
}

/// One piece of prompt text a holder declares (`docs/design.md`, 「What a holder leaves」).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeclaredPrompt {
  /// The holder's own identifier for the piece, unique among its pieces.
  pub key: String,
  pub line: PromptLine,
  /// The place in the line's prompt the piece stands at, in the composer's words.
  pub part: String,
  /// Where it stands among the pieces of one place, lowest first.
  #[serde(default)]
  pub order: i64,
  /// The moments it is held to; every moment where none is named.
  #[serde(default)]
  pub when: Vec<PromptWhen>,
  /// The roles it is held to; every role where none is named.
  #[serde(default)]
  pub roles: Vec<String>,
  pub text: String,
}

/// A piece that stands, with the holder that declared it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HeldPrompt {
  pub held_by: String,
  pub key: String,
  pub line: PromptLine,
  pub part: String,
  pub order: i64,
  pub when: Vec<PromptWhen>,
  pub roles: Vec<String>,
  pub text: String,
}

/// The pieces of one line, by part, order, holder and key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Prompts {
  pub items: Vec<HeldPrompt>,
}

/// What the pieces are asked by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PromptsQuery {
  pub line: PromptLine,
}

/// A holder's whole standing set, declared in one call: its memories, its pieces of prompt text, or both.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Declaration {
  /// The holder's key, its own word for itself.
  pub held_by: String,
  /// The rows that stand, at most 100.
  #[serde(default)]
  pub memories: Vec<DeclaredMemory>,
  /// The pieces of prompt text that stand, at most 100; a declaration naming `within` carries none.
  #[serde(default)]
  pub prompts: Vec<DeclaredPrompt>,
  /// The brains the set stands in; every agent's brain where none is named.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub within: Option<HolderReach>,
}

/// The brains a holder's set stands in, named by the keys the caller gives (docs/design.md, 「What a holder
/// leaves」): every agent's brain an account owns, or one org brain by its company and unit keys.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HolderReach {
  /// `agent` for the agents' brains of the account, `org` for the one org brain; `agent` where none is given.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub kind: Option<BrainKind>,
  /// The account's key, or the company's for an org brain.
  pub account_key: String,
  /// The unit's key, for an org brain alone.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub agent_key: Option<String>,
}

/// What a declaration came to, and what stands for the holder after it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Declared {
  pub held_by: String,
  /// The brains the set was applied to.
  pub brains: i64,
  /// Its live rows, every brain counted.
  pub memories: i64,
  /// Rows written.
  pub written: i64,
  /// Rows closed, each `holder-replaced` or `holder-withdrawn`.
  pub closed: i64,
  /// Its pieces of prompt text that stand.
  #[serde(default)]
  pub prompts: i64,
}

/// A holder that stands: its key and how many of its rows stand where.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Holder {
  pub held_by: String,
  pub brains: i64,
  pub memories: i64,
}

/// What the holders that stand are asked by.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HoldersQuery {
  /// Words the key holds, in any case.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub q: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub after: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub limit: Option<i64>,
}

/// What a withdrawal would close now, nothing changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WithdrawalCounts {
  pub counts: BrainsHeld,
  /// Its pieces of prompt text.
  #[serde(default)]
  pub prompts: i64,
}

/// What a withdrawal closed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Withdrawn {
  pub closed: BrainsHeld,
  /// The pieces of prompt text taken away.
  #[serde(default)]
  pub prompts: i64,
}
