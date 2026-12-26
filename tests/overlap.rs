//! Writes and reads of one brain that meet succeed on both sides. Each test holds what one side needs, starts
//! both so that they wait on each other's ground, and lets it go.

use crate::support;

use bmo_brain::store::Store;
use bmo_brain::store::moves::{Proposal, ProposedSame};
use bmo_brain_client::{
  Answer, DuplicatesQuery, Learned, Learning, Memory, MemoryMerge, NewMemory, RecallAsk, Rules, SimilarAsk,
  Source, UnconsolidatedQuery,
};
use sqlx::{PgPool, Postgres, Transaction};
use support::{Served, TOKEN, backends, brain_for, subject, until_backends};
use tokio::task::JoinHandle;

const WAITING: &str = "wait_event_type = 'Lock'";

/// The advisory lock every event is published under.
const EVENT_ORDER: i64 = 0x0062_7261_696e;

async fn row(served: &Served, brain: i64, text: &str) -> i64 {
  let memory = NewMemory {
    kind: "note".to_owned(),
    text: text.to_owned(),
    importance: Some(5),
    actor_name: "writer-a".to_owned(),
    ..Default::default()
  };
  served.client.memory_add(brain, &memory).await.unwrap().id
}

async fn held(pool: &PgPool, id: i64) -> Transaction<'static, Postgres> {
  let mut holder = pool.begin().await.unwrap();
  sqlx::query("SELECT 1 FROM memories WHERE id = $1 FOR UPDATE")
    .bind(id)
    .execute(&mut *holder)
    .await
    .unwrap();
  holder
}

/// A merge of these rows, started and waiting for the held one of them.
async fn merging(served: &Served, brain: i64, ids: &[i64]) -> JoinHandle<Answer<Memory>> {
  let client = served.with_token(TOKEN);
  let merge = MemoryMerge {
    memory_ids: ids.to_vec(),
    kind: "note".to_owned(),
    text: "One note of three.".to_owned(),
    actor_name: "writer-a".to_owned(),
    ..Default::default()
  };
  let merging = tokio::spawn(async move { client.memory_merge(brain, &merge).await });
  until_backends(&served.store.pool, WAITING, |waiting| waiting == 1).await;
  merging
}

async fn unindexed(store: &Store, brain: i64) -> Vec<i64> {
  sqlx::query_scalar("SELECT id FROM memories WHERE brain_id = $1 AND words IS NULL ORDER BY id")
    .bind(brain)
    .fetch_all(&store.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_recall_beside_a_merge_fails_neither_and_counts_its_use() {
  let served = Served::ruled(Rules {
    recall_ms: 30_000,
    ..Rules::default()
  })
  .await;
  let brain = brain_for(&served.client, "agent-a").await;
  let pool = &served.store.pool;
  let first = row(&served, brain, "The ladder is in the loft.").await;
  let middle = row(&served, brain, "The kiln fires at dawn.").await;
  let ask = RecallAsk {
    words: "ladder".to_owned(),
    record: Some(false),
    ..Default::default()
  };
  served.client.recall(brain, &ask).await.unwrap();
  let last = row(&served, brain, "The well is deep.").await;
  assert_eq!(unindexed(&served.store, brain).await, [last]);

  let holder = held(pool, middle).await;
  let merge = merging(&served, brain, &[first, middle, last]).await;
  let recorded = RecallAsk {
    record: None,
    ..ask
  };
  served.client.recall(brain, &recorded).await.unwrap();
  until_backends(pool, WAITING, |waiting| waiting == 2).await;
  holder.commit().await.unwrap();

  let merged = merge.await.unwrap();
  until_backends(pool, "state <> 'idle'", |busy| busy == 0).await;
  let hits: i64 = sqlx::query_scalar("SELECT hits::bigint FROM memories WHERE id = $1")
    .bind(first)
    .fetch_one(pool)
    .await
    .unwrap();
  assert!(merged.is_ok() && hits == 1, "merge: {merged:?}, hits: {hits}");
}

#[derive(Clone, Copy, Debug)]
enum Read {
  Similar,
  Duplicates,
  Unconsolidated,
}

#[tokio::test]
async fn the_reads_that_index_words_beside_a_merge_fail_neither() {
  let served = Served::new().await;
  let pool = &served.store.pool;
  let mut failed = Vec::new();
  for (agent, read) in [
    ("agent-a", Read::Similar),
    ("agent-b", Read::Duplicates),
    ("agent-c", Read::Unconsolidated),
  ] {
    let brain = brain_for(&served.client, agent).await;
    let first = row(&served, brain, "The ladder is in the loft.").await;
    let middle = row(&served, brain, "The kiln fires at dawn.").await;
    let last = row(&served, brain, "The well is deep.").await;
    sqlx::query("UPDATE memories SET words = '{}' WHERE id = $1")
      .bind(middle)
      .execute(pool)
      .await
      .unwrap();
    // The first row is written anew, so a scan of the table meets it after the last.
    for status in ["pending", "active"] {
      sqlx::query("UPDATE memories SET status = $2 WHERE id = $1")
        .bind(first)
        .bind(status)
        .execute(pool)
        .await
        .unwrap();
    }
    assert_eq!(unindexed(&served.store, brain).await, [first, last]);

    let holder = held(pool, middle).await;
    let merge = merging(&served, brain, &[first, middle, last]).await;
    let client = served.with_token(TOKEN);
    let reading = tokio::spawn(async move {
      match read {
        Read::Similar => {
          let ask = SimilarAsk {
            text: "ladder".to_owned(),
            subjects: vec![],
            limit: None,
            as_of: None,
          };
          client.similar(brain, &ask).await.map(drop)
        }
        Read::Duplicates => client.duplicates(brain, &DuplicatesQuery::default()).await.map(drop),
        Read::Unconsolidated => {
          client.unconsolidated(brain, &UnconsolidatedQuery { limit: None }).await.map(drop)
        }
      }
    });
    // The read either waits beside the merge or has answered already.
    let from = std::time::Instant::now();
    while !reading.is_finished() && backends(pool, WAITING).await < 2 {
      assert!(from.elapsed().as_secs() < 60, "{read:?} neither waits nor answers");
      tokio::task::yield_now().await;
    }
    holder.commit().await.unwrap();
    let (merged, answered) = (merge.await.unwrap(), reading.await.unwrap());
    if merged.is_err() || answered.is_err() {
      failed.push(format!("{read:?}: merge: {merged:?}, read: {answered:?}"));
    }
  }
  assert!(failed.is_empty(), "{failed:#?}");
}

/// A learning that names no node, writes no promise and closes nothing unless the test says so.
fn learning(text: &str) -> Learning {
  Learning {
    kind: "note".to_owned(),
    text: text.to_owned(),
    subjects: vec![],
    importance: Some(5),
    source: Source::Own,
    confirms: vec![],
    strengthens: None,
    replaces: vec![],
    grounds: vec![],
    concepts: vec![],
    valid_from: None,
    schedule: None,
    situations: vec![],
    matters: vec![],
    ends: vec![],
    key: None,
    layer_id: None,
    actor_name: "writer-a".to_owned(),
    labels: Default::default(),
    internal_only: None,
    shared: None,
    locked: None,
    standing: None,
    fixed: None,
    session_key: None,
    probe: None,
  }
}

fn learns(served: &Served, brain: i64, body: Learning) -> JoinHandle<Answer<Learned>> {
  let client = served.with_token(TOKEN);
  tokio::spawn(async move { client.learn(brain, &body).await })
}

#[tokio::test]
async fn a_learning_of_a_new_subject_beside_a_merge_that_makes_it_fails_neither() {
  let served = Served::new().await;
  let brain = brain_for(&served.client, "agent-a").await;
  let pool = &served.store.pool;
  let first = row(&served, brain, "The ladder is in the loft.").await;
  let second = row(&served, brain, "The ladder is by the door.").await;

  let mut holder = pool.begin().await.unwrap();
  sqlx::query("SELECT pg_advisory_xact_lock($1)")
    .bind(EVENT_ORDER)
    .execute(&mut *holder)
    .await
    .unwrap();
  let merge = MemoryMerge {
    memory_ids: vec![first, second],
    kind: "note".to_owned(),
    text: "One note of two.".to_owned(),
    subjects: Some(vec![subject("person", "y"), subject("person", "x")]),
    actor_name: "writer-a".to_owned(),
    ..Default::default()
  };
  let client = served.with_token(TOKEN);
  let merging = tokio::spawn(async move { client.memory_merge(brain, &merge).await });
  until_backends(pool, WAITING, |waiting| waiting == 1).await;
  let learnt = learns(
    &served,
    brain,
    Learning {
      subjects: vec![subject("person", "x")],
      ..learning("The well is deep.")
    },
  );
  until_backends(pool, WAITING, |waiting| waiting == 2).await;
  holder.commit().await.unwrap();

  let (merged, learnt) = (merging.await.unwrap(), learnt.await.unwrap());
  assert!(merged.is_ok() && learnt.is_ok(), "merge: {merged:?}, learning: {learnt:?}");
}

/// Three rows one recall hands out, by their numbers, and the recall that records their use.
async fn recalled(served: &Served) -> (i64, [i64; 3], RecallAsk) {
  let brain = brain_for(&served.client, "agent-a").await;
  let mut ids = [0; 3];
  for (id, text) in ids.iter_mut().zip([
    "The ladder is in the loft.",
    "The ladder has nine rungs.",
    "The ladder was painted red.",
  ]) {
    *id = row(served, brain, text).await;
  }
  let ask = RecallAsk {
    words: "ladder".to_owned(),
    record: Some(false),
    ..Default::default()
  };
  let found = served.client.recall(brain, &ask).await.unwrap();
  let mut chosen: Vec<i64> = found.chosen.iter().map(|choice| choice.memory_id).collect();
  chosen.sort_unstable();
  assert_eq!(chosen, ids);
  (
    brain,
    ids,
    RecallAsk {
      record: None,
      ..ask
    },
  )
}

/// The use counts of the rows, once nothing is under way.
async fn hits(pool: &PgPool, ids: [i64; 3]) -> Vec<i64> {
  until_backends(pool, "state <> 'idle'", |busy| busy == 0).await;
  sqlx::query_scalar("SELECT hits::bigint FROM memories WHERE id = ANY($1) ORDER BY id")
    .bind(ids.to_vec())
    .fetch_all(pool)
    .await
    .unwrap()
}

fn long_recalls() -> Rules {
  Rules {
    recall_ms: 30_000,
    ..Rules::default()
  }
}

#[tokio::test]
async fn a_learning_beside_a_recall_fails_neither_and_counts_every_use() {
  let served = Served::ruled(long_recalls()).await;
  let pool = &served.store.pool;
  let (brain, [first, middle, last], ask) = recalled(&served).await;

  let holder = held(pool, middle).await;
  served.client.recall(brain, &ask).await.unwrap();
  until_backends(pool, WAITING, |waiting| waiting == 1).await;
  let learnt = learns(
    &served,
    brain,
    Learning {
      confirms: vec![last],
      strengthens: Some(first),
      ..learning("The ladder is in the loft, behind the trunk.")
    },
  );
  until_backends(pool, WAITING, |waiting| waiting == 2).await;
  holder.commit().await.unwrap();

  let learnt = learnt.await.unwrap();
  let hits = hits(pool, [first, middle, last]).await;
  assert!(learnt.is_ok() && hits == [1, 1, 2], "learning: {learnt:?}, hits: {hits:?}");
}

#[tokio::test]
async fn a_tidying_merge_beside_a_recall_fails_neither_and_counts_every_use() {
  let served = Served::ruled(long_recalls()).await;
  let pool = &served.store.pool;
  let (brain, [first, middle, last], ask) = recalled(&served).await;
  let movable = served.store.movable(brain, None).await.unwrap();
  let memories: Vec<(i64, String)> = [last, first]
    .iter()
    .map(|id| (*id, movable.iter().find(|row| row.id == *id).unwrap().was()))
    .collect();
  let proposal = Proposal {
    same: vec![ProposedSame {
      brain,
      keep: first,
      memories,
    }],
    ..Default::default()
  };

  let holder = held(pool, middle).await;
  served.client.recall(brain, &ask).await.unwrap();
  until_backends(pool, WAITING, |waiting| waiting == 1).await;
  let store = served.store.clone();
  let applying = tokio::spawn(async move { store.apply_moves("run-a", &proposal).await });
  until_backends(pool, WAITING, |waiting| waiting == 2).await;
  holder.commit().await.unwrap();

  let applied = applying.await.unwrap().unwrap();
  let hits = hits(pool, [first, middle, last]).await;
  assert!(
    applied.merged == 2 && applied.failures.is_empty() && hits == [1, 1, 1],
    "applied: {applied:?}, hits: {hits:?}"
  );
}
