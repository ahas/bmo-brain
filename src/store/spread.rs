//! Recall's spreading across subject links (docs/design.md, 「Recall」): from the rows a turn's cues reach,
//! across the subjects those rows are about, to rows the turn's words and subjects never name.

use std::collections::{BTreeMap, BTreeSet};

use bmo_brain_client::Memory;
use sqlx::PgConnection;

use super::versions::{MEMORY_COLUMNS, MemoryRow};
use super::{Held, Store};

/// Where a spreading starts and what it may not reach again.
pub(crate) struct Spreading {
  /// The rows spread from, each with its activation, strongest first.
  pub seeds: Vec<(i64, f64)>,
  /// The subjects never crossed: the ones the turn names, whose rows its cues reach already.
  pub crossed: BTreeSet<i64>,
  /// The rows never added: the candidates and the core already standing.
  pub visited: BTreeSet<i64>,
  /// The number of the brain's live memories at the recall.
  pub live: i64,
  /// The types never offered.
  pub unsearched: Vec<String>,
  /// The moment the asking session opened, where it names one: no row written later is reached.
  pub opened_at: Option<i64>,
}

impl Store {
  /// The rows a spreading reaches, each with its activation, step by step up to the rules' number of steps.
  ///
  /// A step crosses each subject a seed is about, one its rules let it cross, and reaches the live rows about
  /// that subject. The subject carries the strongest activation of the seeds about it, times the rules' decay
  /// and the share of the brain its inverse document frequency gives, ln(N / fan) / ln N, so a subject nearly
  /// every row is about carries next to nothing. A row reached takes the sum of what the subjects it is about
  /// carry, the step keeps the rules' number of its strongest, and the next step spreads from those.
  pub(crate) async fn spread(
    &self,
    conn: &mut PgConnection,
    brain_id: i64,
    mut spreading: Spreading,
  ) -> Held<Vec<(Memory, f64)>> {
    let rules = &self.rules;
    let seeds_most = usize::try_from(rules.hop_seeds.max(0)).unwrap_or(0);
    let kept = usize::try_from(rules.hop_candidates.max(0)).unwrap_or(0);
    let live = spreading.live.max(1);
    let most = (live as f64).ln();
    let mut reached: Vec<(Memory, f64)> = Vec::new();
    let mut seeds = spreading.seeds;
    seeds.truncate(seeds_most);
    for _ in 0..rules.hop_steps.max(0) {
      if seeds.is_empty() || most <= 0.0 || kept == 0 {
        break;
      }
      let seed_ids: Vec<i64> = seeds.iter().map(|(id, _)| *id).collect();
      let crossed: Vec<i64> = spreading.crossed.iter().copied().collect();
      let links: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT memory_id, subject_id FROM memory_subjects WHERE memory_id = ANY($1) \
         AND NOT (subject_id = ANY($2))",
      )
      .bind(&seed_ids)
      .bind(&crossed)
      .fetch_all(&mut *conn)
      .await?;
      let activation: BTreeMap<i64, f64> = seeds.iter().copied().collect();
      let mut carried: BTreeMap<i64, f64> = BTreeMap::new();
      for (memory_id, subject_id) in &links {
        let from = activation.get(memory_id).copied().unwrap_or(0.0);
        let held = carried.entry(*subject_id).or_default();
        *held = held.max(from);
      }
      let bridges: Vec<i64> = carried.keys().copied().collect();
      spreading.crossed.extend(bridges.iter().copied());
      let fans: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT ms.subject_id, COUNT(*) FROM memory_subjects ms JOIN memories m ON m.id = ms.memory_id \
         WHERE ms.subject_id = ANY($1) AND m.brain_id = $2 AND m.status IN ('active', 'pending') \
         GROUP BY ms.subject_id",
      )
      .bind(&bridges)
      .bind(brain_id)
      .fetch_all(&mut *conn)
      .await?;
      let mut crossing: BTreeMap<i64, f64> = BTreeMap::new();
      for (subject_id, fan) in fans {
        if fan > rules.hop_fan_most {
          continue;
        }
        let share = (live as f64 / fan.clamp(1, live) as f64).ln() / most;
        let carries = carried.get(&subject_id).copied().unwrap_or(0.0) * rules.hop_decay * share;
        if carries > 0.0 {
          crossing.insert(subject_id, carries);
        }
      }
      if crossing.is_empty() {
        break;
      }
      let across: Vec<i64> = crossing.keys().copied().collect();
      let visited: Vec<i64> = spreading.visited.iter().copied().collect();
      let found: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT ms.memory_id, ms.subject_id, m.importance::bigint FROM memory_subjects ms \
         JOIN memories m ON m.id = ms.memory_id WHERE ms.subject_id = ANY($1) AND m.brain_id = $2 \
         AND m.status = 'active' AND NOT (m.type = ANY($3)) AND ($4::bigint IS NULL OR m.created_at <= $4) \
         AND NOT (m.id = ANY($5))",
      )
      .bind(&across)
      .bind(brain_id)
      .bind(&spreading.unsearched)
      .bind(spreading.opened_at)
      .bind(&visited)
      .fetch_all(&mut *conn)
      .await?;
      let mut summed: BTreeMap<i64, (f64, i64)> = BTreeMap::new();
      for (memory_id, subject_id, importance) in found {
        let entry = summed.entry(memory_id).or_insert((0.0, importance));
        entry.0 += crossing.get(&subject_id).copied().unwrap_or(0.0);
      }
      // The strongest of the step, by activation, then importance, then the id: never by the latest use.
      let mut step: Vec<(i64, f64, i64)> = summed
        .into_iter()
        .map(|(id, (activation, importance))| (id, activation, importance))
        .collect();
      step.sort_by(|a, b| {
        b.1
          .partial_cmp(&a.1)
          .unwrap_or(std::cmp::Ordering::Equal)
          .then(b.2.cmp(&a.2))
          .then(a.0.cmp(&b.0))
      });
      step.truncate(kept);
      if step.is_empty() {
        break;
      }
      let ids: Vec<i64> = step.iter().map(|(id, _, _)| *id).collect();
      let rows: Vec<MemoryRow> =
        sqlx::query_as(&format!("SELECT {MEMORY_COLUMNS} FROM memories WHERE id = ANY($1)"))
          .bind(&ids)
          .fetch_all(&mut *conn)
          .await?;
      let mut members: BTreeMap<i64, Memory> =
        self.members(conn, rows).await?.into_iter().map(|memory| (memory.id, memory)).collect();
      seeds = Vec::new();
      for (id, activation, _) in step {
        spreading.visited.insert(id);
        if let Some(memory) = members.remove(&id) {
          reached.push((memory, activation));
          if seeds.len() < seeds_most {
            seeds.push((id, activation));
          }
        }
      }
    }
    Ok(reached)
  }
}
