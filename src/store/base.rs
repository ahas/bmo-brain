//! The base (docs/design.md, 「The base」 and 「Raising a memory to the base」): the org brain keyed by the
//! platform, found or made, and the candidates of it read from a source brain, sifted and written into it as
//! pending rows the administrator decides.

use std::collections::{BTreeMap, BTreeSet};

use bmo_brain_client::{
  BrainKind, Labels, Memory, MemoryStatus, NewBrain, NewMemory, NodeLink, Relation, Standing, SubjectKey,
};
use sqlx::PgConnection;

use super::brains::brain_of;
use super::nodes::{ALWAYS_KEY, Embedded, Link, hold_each_brain, standing_node};
use super::rows::keyed_row;
use super::shared;
use super::versions::{MEMORY_COLUMNS, MemoryRow};
use super::{Fault, Held, Store, now};

/// The account key and the agent key the base is filed under.
pub const BASE_KEY: &str = "platform";

/// The name the base is made with.
pub const BASE_NAME: &str = "base";

/// The types a candidate is drawn from.
pub const CANDIDATE_TYPES: [&str; 3] = ["tip", "check", "knowledge"];

/// Who writes a candidate.
pub const REVIEWER: &str = "base-review";

/// The labels a candidate carries: its source's brain, memory and lineage, and the model that judged it with the
/// words it gave.
pub const SOURCE_BRAIN_LABEL: &str = "sourceBrainId";
pub const SOURCE_MEMORY_LABEL: &str = "sourceMemoryId";
pub const SOURCE_LINEAGE_LABEL: &str = "sourceLineageId";
pub const MODEL_LABEL: &str = "candidateModel";
pub const REASON_LABEL: &str = "candidateReason";

/// The subject types of whom or where a memory was learned with, which no candidate is about.
const NEVER_ABOUT: [&str; 2] = ["person", "room"];

/// The subject types that bind a memory to something of its writer's, which no candidate is about either.
const BOUND_ABOUT: [&str; 10] = [
  "repository",
  "project",
  "item",
  "host",
  "machine",
  "space",
  "unit",
  "org",
  "organization",
  "agent",
];

/// The `source` labels of a person's own words, which stay with the agent that heard them.
const PERSONS_SOURCES: [&str; 2] = ["owner", "told"];

/// What the classifier said of a memory that made no candidate of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
  /// It does not fit anyone; it is not asked again.
  No,
  /// Its answer read as neither yes nor no; it is asked again after the memories never asked.
  Unread,
}

impl Verdict {
  fn name(self) -> &'static str {
    match self {
      Verdict::No => "no",
      Verdict::Unread => "unread",
    }
  }
}

/// The subject type of a learning's grounds, which a candidate does not carry into the base.
const EPISODE: &str = "episode";

/// What a sifting is told to pass over beside what it always does: the subject types, and the beginnings of
/// subject keys, case set aside.
#[derive(Clone, Debug, Default)]
pub struct PassOver {
  pub types: Vec<String>,
  pub key_prefixes: Vec<String>,
}

/// Why a memory was passed over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Passed {
  PersonOrRoom,
  Type,
  Key,
  Bound,
  Raised,
  Refused,
}

/// What a sifting of a source brain came to: how many memories it read, how many it passed over and why, the
/// subject types that passed them over, and the memories left for judgement, those never asked first and then
/// the oldest first, each tied to the nodes a candidate of it would carry.
#[derive(Clone, Debug, Default)]
pub struct Sifted {
  pub considered: usize,
  pub person_or_room: usize,
  pub by_type: usize,
  pub by_key: usize,
  /// A holder's, a person's own words, or a room's by a label.
  pub bound: usize,
  pub raised: usize,
  /// Judged before as fitting no one else.
  pub refused: usize,
  pub passed_over: BTreeMap<String, usize>,
  pub left: Vec<Memory>,
  /// How many at the end of `left` were asked before and gave an answer that did not read.
  pub unread: usize,
}

impl PassOver {
  /// Why a memory about these subjects is passed over, and the subject type that passed it, or none.
  fn passes(&self, memory: &Memory) -> Option<(Passed, String)> {
    let prefixes: Vec<String> = self.key_prefixes.iter().map(|prefix| prefix.to_lowercase()).collect();
    for subject in &memory.subjects {
      if NEVER_ABOUT.contains(&subject.kind.as_str()) {
        return Some((Passed::PersonOrRoom, subject.kind.clone()));
      }
    }
    for subject in &memory.subjects {
      if BOUND_ABOUT.contains(&subject.kind.as_str()) || self.types.contains(&subject.kind) {
        return Some((Passed::Type, subject.kind.clone()));
      }
    }
    for subject in &memory.subjects {
      let key = subject.key.to_lowercase();
      if prefixes.iter().any(|prefix| key.starts_with(prefix.as_str())) {
        return Some((Passed::Key, subject.kind.clone()));
      }
    }
    None
  }
}

impl Store {
  /// The base's id, where it stands.
  pub async fn base_id(&self) -> Held<Option<i64>> {
    let mut conn = self.connection().await?;
    Ok(
      sqlx::query_scalar("SELECT id FROM brains WHERE kind = $1 AND account_key = $2 AND agent_key = $2")
        .bind(BrainKind::Org.name())
        .bind(BASE_KEY)
        .fetch_optional(&mut *conn)
        .await?,
    )
  }

  /// The base's id, the base made where none stands.
  pub async fn base_made(&self) -> Held<i64> {
    if let Some(id) = self.base_id().await? {
      return Ok(id);
    }
    let made = self
      .brain_add(&NewBrain {
        account_key: BASE_KEY.to_owned(),
        agent_key: BASE_KEY.to_owned(),
        kind: Some(BrainKind::Org),
        name: Some(BASE_NAME.to_owned()),
        listed: None,
      })
      .await?;
    Ok(made.id)
  }

  /// The brains candidates are raised from: every agent's.
  pub async fn base_sources(&self) -> Held<Vec<i64>> {
    let mut conn = self.connection().await?;
    Ok(
      sqlx::query_scalar("SELECT id FROM brains WHERE kind = $1 ORDER BY id")
        .bind(BrainKind::Agent.name())
        .fetch_all(&mut *conn)
        .await?,
    )
  }

  /// The raised candidates waiting on the administrator's decision.
  pub async fn base_pending(&self) -> Held<usize> {
    let Some(base) = self.base_id().await? else {
      return Ok(0);
    };
    let mut conn = self.connection().await?;
    let pending: i64 = sqlx::query_scalar(
      "SELECT count(*) FROM memories WHERE brain_id = $1 AND status = 'pending' AND NOT node \
       AND labels->>$2 IS NOT NULL",
    )
    .bind(base)
    .bind(SOURCE_BRAIN_LABEL)
    .fetch_one(&mut *conn)
    .await?;
    Ok(pending as usize)
  }

  /// The source brain's live candidate memories, each passed over where it says so, and the rest left for
  /// judgement, at most `limit` of them.
  pub async fn base_sift(&self, from: i64, pass_over: &PassOver, limit: Option<usize>) -> Held<Sifted> {
    let mut conn = self.connection().await?;
    let source = brain_of(&mut conn, from).await?;
    if source.kind != BrainKind::Agent {
      return Err(Fault::BadRequest(format!(
        "Brain {from} is no agent's brain; the base is raised from one."
      )));
    }
    let rows: Vec<MemoryRow> = sqlx::query_as(&format!(
      "SELECT {MEMORY_COLUMNS} FROM memories WHERE brain_id = $1 AND status = 'active' AND NOT node AND type = ANY($2) \
       ORDER BY id"
    ))
    .bind(from)
    .bind(CANDIDATE_TYPES.map(str::to_owned).to_vec())
    .fetch_all(&mut *conn)
    .await?;
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let bound = bound_among(&mut conn, &ids).await?;
    let raised = raised_among(&mut conn, from, &ids).await?;
    let verdicts: BTreeMap<i64, String> =
      sqlx::query_as("SELECT memory_id, verdict FROM base_verdicts WHERE memory_id = ANY($1)")
        .bind(&ids)
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .collect();
    let always = keyed_row(&mut conn, from, ALWAYS_KEY, false).await?.map(|row| row.id);
    let memories = self.members(&mut conn, rows).await?;
    let mut sifted = Sifted {
      considered: memories.len(),
      ..Sifted::default()
    };
    for mut memory in memories {
      let passed = pass_over.passes(&memory).or_else(|| {
        let why = if bound.contains(&memory.id) {
          Passed::Bound
        } else if raised.contains(&memory.id) {
          Passed::Raised
        } else if verdicts.get(&memory.id).is_some_and(|verdict| verdict == Verdict::No.name()) {
          Passed::Refused
        } else {
          return None;
        };
        Some((why, String::new()))
      });
      let Some((why, kind)) = passed else {
        carried(&mut memory.nodes, always);
        sifted.left.push(memory);
        continue;
      };
      match why {
        Passed::PersonOrRoom => sifted.person_or_room += 1,
        Passed::Type => sifted.by_type += 1,
        Passed::Key => sifted.by_key += 1,
        Passed::Bound => sifted.bound += 1,
        Passed::Raised => sifted.raised += 1,
        Passed::Refused => sifted.refused += 1,
      }
      if !kind.is_empty() {
        *sifted.passed_over.entry(kind).or_default() += 1;
      }
    }
    // Every verdict left is `unread`; the sort is stable, so each half stays oldest first.
    sifted.left.sort_by_key(|memory| verdicts.contains_key(&memory.id));
    if let Some(most) = limit {
      sifted.left.truncate(most);
    }
    sifted.unread = sifted.left.iter().filter(|memory| verdicts.contains_key(&memory.id)).count();
    Ok(sifted)
  }

  /// What the classifier said of a memory that made no candidate, kept for the runs after.
  pub async fn base_verdict(&self, memory_id: i64, verdict: Verdict, model: &str) -> Held<()> {
    let mut conn = self.connection().await?;
    sqlx::query(
      "INSERT INTO base_verdicts (memory_id, verdict, model, at) VALUES ($1, $2, $3, $4) \
       ON CONFLICT (memory_id) DO UPDATE SET verdict = $2, model = $3, at = $4",
    )
    .bind(memory_id)
    .bind(verdict.name())
    .bind(model)
    .bind(now())
    .execute(&mut *conn)
    .await?;
    Ok(())
  }

  /// One candidate written into the base as a pending row: its source's type, words, importance, subjects but
  /// its grounds and the words of the nodes it was judged with, labelled with its source and its judgement, as
  /// the administrator's word. None where the source is no longer live or already stands in the base.
  pub async fn base_raise(
    &self,
    base: i64,
    source: &Memory,
    model: &str,
    reason: &str,
  ) -> Held<Option<Memory>> {
    let mut labels = Labels::new();
    labels.insert(SOURCE_BRAIN_LABEL.to_owned(), source.brain_id.to_string());
    labels.insert(SOURCE_MEMORY_LABEL.to_owned(), source.id.to_string());
    labels.insert(SOURCE_LINEAGE_LABEL.to_owned(), source.lineage_id.to_string());
    labels.insert(MODEL_LABEL.to_owned(), model.to_owned());
    if !reason.trim().is_empty() {
      labels.insert(REASON_LABEL.to_owned(), reason.trim().to_owned());
    }
    let subjects: Vec<SubjectKey> = source
      .subjects
      .iter()
      .filter(|subject| subject.kind != EPISODE)
      .map(|subject| SubjectKey {
        kind: subject.kind.clone(),
        key: subject.key.clone(),
      })
      .collect();
    let mut tx = self.begin().await?;
    hold_each_brain(&mut tx, [base, source.brain_id]).await?;
    let live: bool = sqlx::query_scalar(
      "SELECT EXISTS (SELECT 1 FROM memories WHERE brain_id = $1 AND id = $2 AND status = 'active')",
    )
    .bind(source.brain_id)
    .bind(source.id)
    .fetch_one(&mut *tx)
    .await?;
    if !live || !raised_among(&mut tx, source.brain_id, &[source.id]).await?.is_empty() {
      return Ok(None);
    }
    let at = now();
    let always = keyed_row(&mut tx, source.brain_id, ALWAYS_KEY, false).await?.map(|row| row.id);
    let mut nodes = source.nodes.clone();
    carried(&mut nodes, always);
    let brain = brain_of(&mut tx, base).await?;
    let mut links = Vec::with_capacity(nodes.len());
    for node in &nodes {
      let id = match standing_node(&mut tx, base, &node.kind, &[&node.text]).await? {
        Some(id) => id,
        None => {
          self
            .place_node(&mut tx, &brain, &node.kind, &node.text, &[], &Embedded::new(), REVIEWER, None, at)
            .await?
        }
      };
      links.push(Link {
        node: id,
        relation: Relation::Calls,
        declared: None,
        moved: false,
      });
    }
    let memory = self
      .write_in(
        &mut tx,
        base,
        &NewMemory {
          key: None,
          kind: source.kind.clone(),
          text: source.text.clone(),
          layer_id: None,
          position: None,
          subject_ids: vec![],
          subjects,
          importance: Some(source.importance),
          valid_from: Some(source.valid_from),
          schedule: None,
          status: Some(MemoryStatus::Pending),
          actor_name: REVIEWER.to_owned(),
          labels,
          locked: Some(false),
          internal_only: Some(false),
          shared: Some(false),
          standing: Some(Standing::Head),
          fixed: None,
        },
        at,
        None,
        None,
        &links,
      )
      .await?;
    self.commit(tx).await?;
    Ok(Some(memory))
  }
}

/// The ties a candidate carries: what calls its source to mind, the node of every turn aside.
fn carried(nodes: &mut Vec<NodeLink>, always: Option<i64>) {
  nodes.retain(|node| node.relation == Relation::Calls && Some(node.id) != always);
}

/// Each of these rows beside itself and every row it replaced, as `line (root, id)`.
const LINE: &str = "WITH RECURSIVE line (root, id) AS (SELECT id, id FROM memories WHERE id = ANY($1) \
   UNION SELECT line.root, memories.id FROM memories JOIN line ON memories.superseded_by = line.id)";

/// Those of these rows that are bound to their writer: in the row or one it replaced, a holder's mark, a
/// person's own words or a room's name.
async fn bound_among(conn: &mut PgConnection, ids: &[i64]) -> Held<BTreeSet<i64>> {
  let bound: Vec<i64> = sqlx::query_scalar(&format!(
    "{LINE} SELECT line.root FROM line JOIN memories ON memories.id = line.id \
     WHERE memories.held_by IS NOT NULL OR memories.labels->>'source' = ANY($2) OR {} IS NOT TRUE",
    shared::no_other_room("$3")
  ))
  .bind(ids)
  .bind(PERSONS_SOURCES.map(str::to_owned).to_vec())
  .bind("")
  .fetch_all(&mut *conn)
  .await?;
  Ok(bound.into_iter().collect())
}

/// Those of these rows of a source that the base already answers, under any status: by the lineage of the row or
/// of one it replaced, or by the same words from anywhere.
async fn raised_among(conn: &mut PgConnection, from: i64, ids: &[i64]) -> Held<BTreeSet<i64>> {
  let raised: Vec<i64> = sqlx::query_scalar(&format!(
    "{LINE}, base AS (SELECT m.text, m.labels FROM memories m JOIN brains b ON b.id = m.brain_id \
       WHERE b.kind = $2 AND b.account_key = $3 AND b.agent_key = $3 AND NOT m.node) \
     SELECT line.root FROM line JOIN memories m ON m.id = line.id \
       JOIN base ON base.labels->>$4 = $6 AND base.labels->>$5 = m.lineage_id::text \
     UNION SELECT m.id FROM memories m JOIN base ON base.text = m.text WHERE m.id = ANY($1)"
  ))
  .bind(ids)
  .bind(BrainKind::Org.name())
  .bind(BASE_KEY)
  .bind(SOURCE_BRAIN_LABEL)
  .bind(SOURCE_LINEAGE_LABEL)
  .bind(from.to_string())
  .fetch_all(&mut *conn)
  .await?;
  Ok(raised.into_iter().collect())
}
