//! The pieces of prompt text holders declare (docs/design.md, 「What a holder leaves」): kept by the holder's key,
//! outside every brain, and handed to whoever composes a line's prompt.

use std::collections::{BTreeMap, BTreeSet};

use bmo_brain_client::{DeclaredPrompt, HeldPrompt, PromptLine, PromptWhen, Prompts};
use sqlx::PgConnection;
use sqlx::types::Json;

use super::{Fault, Held, Store, TEXT_MOST};
use super::{key as key_rule, text as text_rule};

/// The most bytes of pieces one line's prompt takes, every holder's counted.
const LINE_BYTES_MOST: i64 = 32_000;

// One declaration or withdrawal at a time, so two cannot each pass the line's bound and break it together.
const PROMPT_ORDER: i64 = 0x0000_7072_6f6d_7074;

/// The shape every declared piece answers: keyed once each, its words within what a row takes.
pub(super) fn declared_rule(prompts: &[DeclaredPrompt]) -> Held<()> {
  let mut named = BTreeSet::new();
  for prompt in prompts {
    key_rule("prompts.key", &prompt.key)?;
    if !named.insert(prompt.key.as_str()) {
      return Err(Fault::BadRequest(format!("prompts names the key {:?} twice.", prompt.key)));
    }
    key_rule("prompts.part", &prompt.part)?;
    for role in &prompt.roles {
      key_rule("prompts.roles", role)?;
    }
    text_rule("prompts.text", &prompt.text, TEXT_MOST)?;
  }
  Ok(())
}

/// The holder held against every other declaration and withdrawal until the transaction ends.
pub(super) async fn hold_prompts(tx: &mut PgConnection) -> Held<()> {
  sqlx::query("SELECT pg_advisory_xact_lock($1)")
    .bind(PROMPT_ORDER)
    .execute(&mut *tx)
    .await?;
  Ok(())
}

// A holder's piece as it is compared with a declared one: all of it but its key.
type Stood = (String, String, i64, Vec<PromptWhen>, Vec<String>, String);

#[derive(sqlx::FromRow)]
struct PromptRow {
  held_by: String,
  key: String,
  line: String,
  part: String,
  place: i64,
  moments: Json<Vec<PromptWhen>>,
  roles: Json<Vec<String>>,
  words: String,
}

/// The holder's pieces made to be `prompts`, and whether that changed any; refused where a line they go into
/// would then hold more than it takes.
pub(super) async fn stand_prompts(
  tx: &mut PgConnection,
  holder: &str,
  prompts: &[DeclaredPrompt],
) -> Held<bool> {
  let rows: Vec<PromptRow> = sqlx::query_as(
    "SELECT held_by, key, line, part, place, moments, roles, words FROM holder_prompts WHERE held_by = $1",
  )
  .bind(holder)
  .fetch_all(&mut *tx)
  .await?;
  let standing: BTreeMap<String, Stood> = rows
    .into_iter()
    .map(|row| (row.key, (row.line, row.part, row.place, row.moments.0, row.roles.0, row.words)))
    .collect();
  let asked: BTreeMap<String, Stood> = prompts
    .iter()
    .map(|prompt| {
      let stood = (
        prompt.line.name().to_owned(),
        prompt.part.clone(),
        prompt.order,
        prompt.when.clone(),
        prompt.roles.clone(),
        prompt.text.clone(),
      );
      (prompt.key.clone(), stood)
    })
    .collect();
  if standing == asked {
    return Ok(false);
  }

  withdraw_prompts(tx, holder).await?;
  for prompt in prompts {
    sqlx::query(
      "INSERT INTO holder_prompts (held_by, key, line, part, place, moments, roles, words) \
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(holder)
    .bind(&prompt.key)
    .bind(prompt.line.name())
    .bind(&prompt.part)
    .bind(prompt.order)
    .bind(Json(&prompt.when))
    .bind(Json(&prompt.roles))
    .bind(&prompt.text)
    .execute(&mut *tx)
    .await?;
  }
  for line in [PromptLine::Chat, PromptLine::Worker] {
    if prompts.iter().any(|prompt| prompt.line == line) {
      within_bound(tx, line).await?;
    }
  }
  Ok(true)
}

async fn within_bound(tx: &mut PgConnection, line: PromptLine) -> Held<()> {
  let sizes: Vec<(String, i64)> = sqlx::query_as(
    "SELECT held_by, SUM(OCTET_LENGTH(words))::BIGINT FROM holder_prompts WHERE line = $1 \
     GROUP BY held_by ORDER BY held_by",
  )
  .bind(line.name())
  .fetch_all(&mut *tx)
  .await?;
  let total: i64 = sizes.iter().map(|(_, size)| size).sum();
  if total <= LINE_BYTES_MOST {
    return Ok(());
  }
  let by_holder: Vec<String> = sizes.iter().map(|(holder, size)| format!("{holder} {size}")).collect();
  Err(Fault::BadRequest(format!(
    "The pieces of the {} line would come to {total} bytes; a line takes {LINE_BYTES_MOST}. By holder: {}.",
    line.name(),
    by_holder.join(", ")
  )))
}

/// Every piece of the holder taken away, and how many there were.
pub(super) async fn withdraw_prompts(tx: &mut PgConnection, holder: &str) -> Held<i64> {
  let taken = sqlx::query("DELETE FROM holder_prompts WHERE held_by = $1")
    .bind(holder)
    .execute(&mut *tx)
    .await?;
  Ok(taken.rows_affected() as i64)
}

impl Store {
  /// The pieces of one line, in an order that stays the same while the pieces do, whatever the database's
  /// locale.
  pub async fn prompts(&self, line: PromptLine) -> Held<Prompts> {
    let rows: Vec<PromptRow> = sqlx::query_as(
      "SELECT held_by, key, line, part, place, moments, roles, words FROM holder_prompts WHERE line = $1 \
       ORDER BY part COLLATE \"C\", place, held_by COLLATE \"C\", key COLLATE \"C\"",
    )
    .bind(line.name())
    .fetch_all(&mut *self.connection().await?)
    .await?;
    let items = rows
      .into_iter()
      .map(|row| HeldPrompt {
        held_by: row.held_by,
        key: row.key,
        line,
        part: row.part,
        order: row.place,
        when: row.moments.0,
        roles: row.roles.0,
        text: row.words,
      })
      .collect();
    Ok(Prompts { items })
  }
}
