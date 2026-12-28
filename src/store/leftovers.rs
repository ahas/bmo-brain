//! What a bounded recall keeps for a session's next ask (docs/design.md, 「Recall」): the rows the bound left
//! out, how far a row longer than it was sent, and the rows of an answer that never arrived.

use sqlx::PgConnection;

use super::Held;
use super::versions::{MEMORY_COLUMNS, MemoryRow};

/// A row kept for a session: how many characters of its words were sent, of which version.
#[derive(sqlx::FromRow)]
pub(super) struct Leftover {
  pub(super) lineage_id: i64,
  pub(super) from_char: i64,
  pub(super) memory_id: i64,
}

/// The marks of the answers that never arrived taken back, their rows kept, and a row sent in pieces one of
/// which was among them begun again, whether or not its last piece has gone since.
pub(super) async fn take_back(
  conn: &mut PgConnection,
  brain_id: i64,
  session: &str,
  unreached: &[String],
) -> Held<()> {
  if unreached.is_empty() {
    return Ok(());
  }
  sqlx::query(
    "WITH taken AS (DELETE FROM handouts WHERE brain_id = $1 AND session_key = $2 AND (hand_key = ANY($3) \
     OR memory_id IN (SELECT memory_id FROM leftovers WHERE brain_id = $1 AND session_key = $2 \
     AND piece_keys && $3)) RETURNING memory_id) \
     INSERT INTO leftovers (brain_id, session_key, lineage_id, from_char, memory_id) \
     SELECT DISTINCT ON (m.lineage_id) $1, $2, m.lineage_id, 0, m.id FROM memories m \
     JOIN taken t ON t.memory_id = m.id ORDER BY m.lineage_id, m.id DESC \
     ON CONFLICT (brain_id, session_key, lineage_id) DO UPDATE \
     SET from_char = 0, piece_keys = '{}', memory_id = EXCLUDED.memory_id",
  )
  .bind(brain_id)
  .bind(session)
  .bind(unreached)
  .execute(&mut *conn)
  .await?;
  sqlx::query(
    "UPDATE leftovers SET from_char = 0, piece_keys = '{}' \
     WHERE brain_id = $1 AND session_key = $2 AND piece_keys && $3",
  )
  .bind(brain_id)
  .bind(session)
  .bind(unreached)
  .execute(&mut *conn)
  .await?;
  Ok(())
}

/// The rows of the brain `of` kept for the session whose marks stand under `brain_id`, the longest kept first,
/// held to this transaction.
pub(super) async fn kept(
  conn: &mut PgConnection,
  brain_id: i64,
  session: &str,
  of: i64,
) -> Held<Vec<Leftover>> {
  Ok(
    sqlx::query_as(
      "SELECT lineage_id, from_char, memory_id FROM leftovers WHERE brain_id = $1 AND session_key = $2 \
       AND lineage_id IN (SELECT lineage_id FROM memories WHERE brain_id = $3) ORDER BY place FOR UPDATE",
    )
    .bind(brain_id)
    .bind(session)
    .bind(of)
    .fetch_all(conn)
    .await?,
  )
}

/// The live row of each of these lineages that has one, in the lineages' order: active, or left by a holder
/// and pending, which every turn is given as well.
pub(super) async fn live(conn: &mut PgConnection, brain_id: i64, lineages: &[i64]) -> Held<Vec<MemoryRow>> {
  Ok(
    sqlx::query_as(&format!(
      "SELECT {MEMORY_COLUMNS} FROM memories WHERE brain_id = $1 AND lineage_id = ANY($2) \
       AND (status = 'active' OR status = 'pending' AND held_by IS NOT NULL) \
       ORDER BY array_position($2, lineage_id), id"
    ))
    .bind(brain_id)
    .bind(lineages)
    .fetch_all(conn)
    .await?,
  )
}

/// These lineages wait no longer. A live row sent in pieces stays until the session's fold, for a piece of it
/// may yet be found never to have arrived.
pub(super) async fn settled(
  conn: &mut PgConnection,
  brain_id: i64,
  session: &str,
  lineages: &[i64],
) -> Held<()> {
  sqlx::query(
    "DELETE FROM leftovers l WHERE brain_id = $1 AND session_key = $2 AND lineage_id = ANY($3) \
     AND (piece_keys = '{}' OR NOT EXISTS (SELECT 1 FROM memories m WHERE m.lineage_id = l.lineage_id \
     AND m.status IN ('active', 'pending')))",
  )
  .bind(brain_id)
  .bind(session)
  .bind(lineages)
  .execute(conn)
  .await?;
  Ok(())
}

/// Rows the bound left out, kept in their order; one kept already keeps its place and how far it was sent.
pub(super) async fn keep(
  conn: &mut PgConnection,
  brain_id: i64,
  session: &str,
  rows: &[(i64, i64)],
) -> Held<()> {
  let (lineages, ids): (Vec<i64>, Vec<i64>) = rows.iter().copied().unzip();
  sqlx::query(
    "INSERT INTO leftovers (brain_id, session_key, lineage_id, from_char, memory_id) \
     SELECT $1, $2, lineage, 0, id FROM UNNEST($3::bigint[], $4::bigint[]) WITH ORDINALITY AS u (lineage, id, n) \
     ORDER BY n ON CONFLICT DO NOTHING",
  )
  .bind(brain_id)
  .bind(session)
  .bind(lineages)
  .bind(ids)
  .execute(conn)
  .await?;
  Ok(())
}

/// A row sent in part: how far it has been sent, and the key of the answer that carried this piece.
pub(super) async fn sent_to(
  conn: &mut PgConnection,
  brain_id: i64,
  session: &str,
  (lineage_id, memory_id, from_char): (i64, i64, i64),
  hand_key: Option<&str>,
) -> Held<()> {
  sqlx::query(
    "INSERT INTO leftovers (brain_id, session_key, lineage_id, from_char, memory_id, piece_keys) \
     VALUES ($1, $2, $3, $4, $5, ARRAY_REMOVE(ARRAY[$6::text], NULL)) \
     ON CONFLICT (brain_id, session_key, lineage_id) DO UPDATE SET from_char = EXCLUDED.from_char, \
     memory_id = EXCLUDED.memory_id, piece_keys = leftovers.piece_keys || EXCLUDED.piece_keys",
  )
  .bind(brain_id)
  .bind(session)
  .bind(lineage_id)
  .bind(from_char)
  .bind(memory_id)
  .bind(hand_key)
  .execute(conn)
  .await?;
  Ok(())
}
