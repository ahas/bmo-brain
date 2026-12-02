//! A room whose number changed, moved in every brain in one transaction (docs/boundary-api.md, 「Moving a room」):
//! its subject renamed, or merged into the one standing for the new number, and the labels that name the room,
//! its path or one of its messages.

use std::collections::HashSet;

use bmo_brain_client::{RoomMove, RoomRows, Subject};
use sqlx::PgConnection;

use super::brains::{SUBJECT_COLUMNS, SubjectRow, event_scope};
use super::{Fault, Held, Store, publish};

/// The rooms' numbers as a subject's key and a label write them, and the messages' old numbers, each with its new
/// one at the same place.
struct Move {
  from: String,
  to: String,
  messages_from: Vec<i64>,
  messages_to: Vec<i64>,
}

impl Move {
  fn of(body: &RoomMove) -> Held<Self> {
    if body.from_room_id == body.to_room_id {
      return Err(Fault::BadRequest("fromRoomId and toRoomId are one room.".to_owned()));
    }
    let mut seen = HashSet::new();
    if let Some(twice) = body.messages.iter().find(|message| !seen.insert(message.from)) {
      return Err(Fault::BadRequest(format!("messages gives message {} twice.", twice.from)));
    }
    Ok(Self {
      from: body.from_room_id.to_string(),
      to: body.to_room_id.to_string(),
      messages_from: body.messages.iter().map(|message| message.from).collect(),
      messages_to: body.messages.iter().map(|message| message.to).collect(),
    })
  }

  /// The old room's subject merged into the new room's, in each brain holding both: the standing subjects, how
  /// many subjects went, and how many links they had.
  async fn merge(&self, conn: &mut PgConnection) -> Held<(Vec<i64>, i64, i64)> {
    let pairs: Vec<(i64, i64)> = sqlx::query_as(
      "SELECT gone.id, standing.id FROM subjects gone \
       JOIN subjects standing ON standing.brain_id = gone.brain_id AND standing.type = gone.type \
         AND standing.key = $2 \
       WHERE gone.type = 'room' AND gone.key = $1 ORDER BY gone.id FOR UPDATE",
    )
    .bind(&self.from)
    .bind(&self.to)
    .fetch_all(&mut *conn)
    .await?;
    let (gone, standing): (Vec<i64>, Vec<i64>) = pairs.into_iter().unzip();
    sqlx::query(
      "INSERT INTO memory_subjects (memory_id, subject_id) \
       SELECT link.memory_id, pair.standing FROM memory_subjects link \
       JOIN unnest($1::bigint[], $2::bigint[]) AS pair(gone, standing) ON pair.gone = link.subject_id \
       ON CONFLICT DO NOTHING",
    )
    .bind(&gone)
    .bind(&standing)
    .execute(&mut *conn)
    .await?;
    let links = sqlx::query("DELETE FROM memory_subjects WHERE subject_id = ANY($1)")
      .bind(&gone)
      .execute(&mut *conn)
      .await?;
    sqlx::query(
      "UPDATE subjects standing SET description = gone.description \
       FROM unnest($1::bigint[], $2::bigint[]) AS pair(gone, standing) JOIN subjects gone ON gone.id = pair.gone \
       WHERE standing.id = pair.standing AND standing.description = '' AND gone.description <> ''",
    )
    .bind(&gone)
    .bind(&standing)
    .execute(&mut *conn)
    .await?;
    let subjects = sqlx::query("DELETE FROM subjects WHERE id = ANY($1)")
      .bind(&gone)
      .execute(&mut *conn)
      .await?;
    Ok((standing, count(&subjects), count(&links)))
  }

  /// The old room's subjects left keyed by the new number.
  async fn rename(&self, conn: &mut PgConnection) -> Held<Vec<i64>> {
    Ok(
      sqlx::query_scalar("UPDATE subjects SET key = $2 WHERE type = 'room' AND key = $1 RETURNING id")
        .bind(&self.from)
        .bind(&self.to)
        .fetch_all(conn)
        .await?,
    )
  }

  /// The labels naming the room, in one statement over the labels as they stood, so a message's old number is
  /// never read off another's new one. A number a label holds as a string stays a string.
  async fn relabel(&self, conn: &mut PgConnection) -> Held<i64> {
    let renamed = |label: &str| {
      format!("'{label}', CASE WHEN m.labels->>'{label}' = $1 THEN {} END", written(label, "$2::text"))
    };
    let memories = sqlx::query(&format!(
      "UPDATE memories SET labels = memories.labels || moved.labels FROM ( \
         SELECT m.id, jsonb_strip_nulls(jsonb_build_object( \
           {}, {}, \
           'path', CASE WHEN starts_with(m.labels->>'path', 'rooms/' || $1 || '/') \
             THEN 'rooms/' || $2 || substr(m.labels->>'path', length('rooms/' || $1) + 1) END, \
           'scope', CASE WHEN m.labels->>'scope' = '[chat:' || $1 || ']' THEN '[chat:' || $2 || ']' END, \
           'message_id', CASE WHEN message.becomes IS NOT NULL THEN {} END \
         )) AS labels \
         FROM memories m LEFT JOIN unnest($3::bigint[], $4::bigint[]) AS message(was, becomes) \
           ON m.labels->>'chat_id' = $1 AND m.labels->>'message_id' = message.was::text \
         WHERE m.labels->>'room' = $1 OR m.labels->>'chat_id' = $1 \
           OR starts_with(m.labels->>'path', 'rooms/' || $1 || '/') \
           OR m.labels->>'scope' = '[chat:' || $1 || ']' \
       ) moved WHERE memories.id = moved.id",
      renamed("room"),
      renamed("chat_id"),
      written("message_id", "message.becomes::text"),
    ))
    .bind(&self.from)
    .bind(&self.to)
    .bind(&self.messages_from)
    .bind(&self.messages_to)
    .execute(conn)
    .await?;
    Ok(count(&memories))
  }
}

/// The SQL writing a number, given as text, in the JSON type the label holds.
fn written(label: &str, number: &str) -> String {
  format!(
    "CASE jsonb_typeof(m.labels->'{label}') WHEN 'number' THEN ({number})::jsonb ELSE to_jsonb({number}) END"
  )
}

fn count(done: &sqlx::postgres::PgQueryResult) -> i64 {
  i64::try_from(done.rows_affected()).unwrap_or(i64::MAX)
}

impl Store {
  /// A room moved to its new number wherever a brain names it, each brain whose subject moved told; zeros where
  /// nothing names the old number.
  pub async fn room_move(&self, body: &RoomMove) -> Held<RoomRows> {
    let moving = Move::of(body)?;
    let mut tx = self.begin().await?;
    let (mut standing, merged, subject_links) = moving.merge(&mut tx).await?;
    let renamed = moving.rename(&mut tx).await?;
    let subjects = merged + i64::try_from(renamed.len()).unwrap_or(i64::MAX);
    let memories = moving.relabel(&mut tx).await?;
    standing.extend(renamed);
    let rows: Vec<SubjectRow> =
      sqlx::query_as(&format!("SELECT {SUBJECT_COLUMNS} FROM subjects WHERE id = ANY($1) ORDER BY id"))
        .bind(&standing)
        .fetch_all(&mut *tx)
        .await?;
    for subject in rows.into_iter().map(Subject::from) {
      publish(&mut tx, "subject.changed", Some(&event_scope(subject.brain_id)), &subject).await?;
    }
    self.commit(tx).await?;
    Ok(RoomRows {
      subjects,
      subject_links,
      memories,
    })
  }
}
