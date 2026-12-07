//! Recall beyond one hop (docs/design.md, 「Recall」): a row the turn's words never name is reached across the
//! subjects of the rows they do, up to the rules' number of steps and never across a subject nearly every row
//! is about; the cap on candidates cuts by the cues and never by disuse; and a search that finds nothing is
//! widened once before it is kept as a miss.

use crate::support;

use bmo_brain_client::{
  BrainClient, MissesQuery, NewBrain, NewMemory, Recall, RecallAsk, RecallPart, Rules, SimilarAsk,
  SubjectKey,
};
use support::{Served, labels};

/// A row about the minutes, its noun carrying a particle, and a turn asking for them with another.
const MINUTES: &str =
  "\u{d68c}\u{c758}\u{b85d}\u{c740} \u{acf5}\u{c720} \u{d3f4}\u{b354}\u{c5d0} \u{c788}\u{b2e4}.";
const ASKED: &str = "\u{d68c}\u{c758}\u{b85d}\u{c5d0}\u{c11c} \u{cc3e}\u{c544}\u{c918}";

fn subject(kind: &str, key: &str) -> SubjectKey {
  SubjectKey {
    kind: kind.to_owned(),
    key: key.to_owned(),
  }
}

fn memory(text: &str, subjects: &[SubjectKey]) -> NewMemory {
  NewMemory {
    key: None,
    kind: "note".to_owned(),
    text: text.to_owned(),
    layer_id: None,
    position: None,
    subject_ids: vec![],
    subjects: subjects.to_vec(),
    importance: Some(5),
    valid_from: None,
    recall_condition: None,
    release_condition: None,
    status: None,
    actor_name: "writer-a".to_owned(),
    labels: labels(&[]),
    internal_only: None,
    shared: None,
    locked: None,
    standing: None,
  }
}

async fn brain_of(client: &BrainClient) -> i64 {
  client
    .brain_add(&NewBrain {
      account_key: "account-a".to_owned(),
      agent_key: "agent-a".to_owned(),
      name: None,
      kind: None,
    })
    .await
    .unwrap()
    .id
}

fn ask(words: &str, record: bool) -> RecallAsk {
  RecallAsk {
    room: None,
    speakers: vec![],
    words: words.to_owned(),
    session_key: None,
    session_opened_at: None,
    budget_tokens: None,
    record: Some(record),
  }
}

fn searched(recall: &Recall) -> Vec<i64> {
  recall
    .chosen
    .iter()
    .filter(|c| c.part == RecallPart::Searched)
    .map(|c| c.memory_id)
    .collect()
}

fn score(recall: &Recall, id: i64) -> f64 {
  recall.chosen.iter().find(|c| c.memory_id == id).unwrap().score
}

#[tokio::test]
async fn a_row_two_subject_links_from_the_turns_words_is_recalled_and_one_three_links_away_is_not() {
  let served = Served::new().await;
  let client = &served.client;
  let brain = brain_of(client).await;
  let (project, person, place) = (
    subject("project", "project:a"),
    subject("person", "person:b"),
    subject("place", "place:c"),
  );
  let named = client
    .memory_add(brain, &memory("The launch review moves to Friday.", std::slice::from_ref(&project)))
    .await
    .unwrap();
  let one = client
    .memory_add(brain, &memory("Writer-b owns it.", &[project.clone(), person.clone()]))
    .await
    .unwrap();
  let two = client
    .memory_add(brain, &memory("Writer-b keeps the keys.", &[person.clone(), place.clone()]))
    .await
    .unwrap();
  let three = client
    .memory_add(brain, &memory("The cellar opens at nine.", std::slice::from_ref(&place)))
    .await
    .unwrap();
  let recall = client.recall(brain, &ask("launch review", false)).await.unwrap();
  assert_eq!(searched(&recall), [named.id, one.id, two.id], "{:?}", recall.chosen);
  assert!(!searched(&recall).contains(&three.id));
  // Each link a subject two of the four rows are about: it carries the decay times ln(4 / 2) / ln 4, a half.
  let rules = Rules::default();
  let step = rules.hop_decay * 0.5;
  let first = score(&recall, named.id);
  assert!((score(&recall, one.id) - first * step).abs() < 1e-9, "{:?}", recall.chosen);
  assert!((score(&recall, two.id) - first * step * step).abs() < 1e-9, "{:?}", recall.chosen);
}

#[tokio::test]
async fn a_subject_more_rows_are_about_than_the_rules_let_cross_is_not_crossed() {
  let served = Served::new().await;
  let client = &served.client;
  let brain = brain_of(client).await;
  let room = subject("room", "room:a");
  let named = client
    .memory_add(brain, &memory("The launch review moves to Friday.", std::slice::from_ref(&room)))
    .await
    .unwrap();
  for n in 0..Rules::default().hop_fan_most {
    client
      .memory_add(brain, &memory(&format!("Filler line {n}."), std::slice::from_ref(&room)))
      .await
      .unwrap();
  }
  let recall = client.recall(brain, &ask("launch review", false)).await.unwrap();
  assert_eq!(searched(&recall), [named.id], "{:?}", recall.chosen);
}

#[tokio::test]
async fn a_row_long_unused_is_not_the_one_the_cap_on_candidates_cuts() {
  let served = Served::new().await;
  let client = &served.client;
  let brain = brain_of(client).await;
  let unused = client.memory_add(brain, &memory("The attic home holds old maps.", &[])).await.unwrap();
  // Six hundred rows holding the common stem alone, every one of them used lately.
  sqlx::query(
    "INSERT INTO memories (brain_id, type, text, status, lineage_id, valid_from, importance, actor_name, \
     labels, created_at, hits, last_hit_at) SELECT $1, 'note', 'Home note filler words.', 'active', 0, 1, 5, \
     'writer-a', '{}', 1, 1, 5000 FROM generate_series(1, 600)",
  )
  .bind(brain)
  .execute(&served.store.pool)
  .await
  .unwrap();
  let recall = client.recall(brain, &ask("home attic", false)).await.unwrap();
  assert_eq!(searched(&recall).first(), Some(&unused.id), "{:?}", recall.chosen);
}

#[tokio::test]
async fn a_search_that_finds_nothing_is_widened_once_and_kept_as_a_miss_only_where_that_finds_nothing() {
  let served = Served::new().await;
  let client = &served.client;
  let brain = brain_of(client).await;
  let minutes = client.memory_add(brain, &memory(MINUTES, &[])).await.unwrap();
  client.memory_add(brain, &memory("The kiln fires at dawn.", &[])).await.unwrap();
  let recall = client.recall(brain, &ask(ASKED, true)).await.unwrap();
  assert_eq!(searched(&recall), [minutes.id], "{:?}", recall.chosen);
  let alike = client
    .similar(
      brain,
      &SimilarAsk {
        text: ASKED.to_owned(),
        subjects: vec![],
        limit: None,
        as_of: None,
      },
    )
    .await
    .unwrap();
  assert_eq!(alike.iter().map(|memory| memory.id).collect::<Vec<_>>(), [minutes.id]);
  // Words sharing no beginning with any row's are widened to nothing, and the ask is kept as a miss.
  let nothing = client.recall(brain, &ask("Where are the garden tomatoes?", true)).await.unwrap();
  assert!(searched(&nothing).is_empty(), "{:?}", nothing.chosen);
  let misses = client.misses(brain, &MissesQuery::default()).await.unwrap();
  let kept: Vec<(&str, &str)> =
    misses.items.iter().map(|miss| (miss.route.as_str(), miss.words.as_str())).collect();
  assert_eq!(kept, [("recall", "Where are the garden tomatoes?")]);
  let health = client.health().await.unwrap();
  let counted: Vec<(i64, i64)> = health
    .searches
    .iter()
    .filter(|count| count.brain_id == brain)
    .map(|count| (count.asks, count.misses))
    .collect();
  assert_eq!(counted, [(3, 1)]);
}
