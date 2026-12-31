//! The reading that follows an answer (docs/design.md, 「Recall」), over stand-in gateways that embed and chat:
//! the answer waits for none of it, a session is handed what it picked once, and what it could not judge counts
//! neither way.

use bmo_brain_client::{
  BrainClient, Fold, Learning, Moment, NewMemory, Only, Recall, RecallAsk, ReviewerChoice, Rules, Source,
  SubjectKey,
};

use bmo_brain::store::now;

use crate::support::{Chat, Reranking, Served, brain_for, brain_of, later, refused, subject, until};
use crate::tending::ended;
use crate::vectors::Gateway;

/// Rules under which answers hand no found row, so a row printed is one a reading picked.
fn rules(read_batch: i64) -> Rules {
  Rules {
    recall_floor: 1_000.0,
    recall_ms: 60_000,
    read_retry_ms: 0,
    read_batch,
    // Every ask is read, however close the last one of its session.
    reads_an_hour: 1_000,
    read_session_ms: 0,
    ..Rules::default()
  }
}

async fn served(gateway: &Gateway, chat: &Chat, read_batch: i64) -> Served {
  Served::reading(gateway.config("stand-in"), chat.config(), rules(read_batch)).await
}

fn memory(kind: &str, text: &str, subjects: &[SubjectKey]) -> NewMemory {
  NewMemory {
    kind: kind.to_owned(),
    text: text.to_owned(),
    subjects: subjects.to_vec(),
    actor_name: "writer-a".to_owned(),
    ..Default::default()
  }
}

async fn added(served: &Served, brain: i64, kind: &str, text: &str) -> i64 {
  let id = served.client.memory_add(brain, &memory(kind, text, &[])).await.unwrap().id;
  served.store.embed_backlog().await.unwrap();
  id
}

fn turn(session: &str, words: &str) -> RecallAsk {
  RecallAsk {
    words: words.to_owned(),
    session_key: Some(session.to_owned()),
    ..RecallAsk::default()
  }
}

/// The rows of an answer a reading picked.
fn picked(recall: &Recall) -> Vec<i64> {
  recall
    .chosen
    .iter()
    .filter(|choice| choice.read)
    .map(|choice| choice.memory_id)
    .collect()
}

async fn recalled(client: &BrainClient, brain: i64, ask: &RecallAsk) -> Recall {
  client.recall(brain, ask).await.unwrap()
}

/// Waits until this many asks have been read or given up on.
async fn readings_ended(served: &Served, count: i64) {
  until(|| {
    let health = served.store.recall_health();
    health.read + health.unread == count
  })
  .await;
}

#[tokio::test]
async fn an_answer_waits_for_no_reading_and_the_session_alone_is_handed_the_picks_once() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let served = served(&gateway, &chat, 10).await;
  let client = &served.client;
  let brain = brain_of(client).await;
  let shed = added(&served, brain, "fact", "The car is in the shed.").await;
  added(&served, brain, "fact", "The car is red.").await;

  chat.hold();
  let first = recalled(client, brain, &turn("session-a", "where is the car")).await;
  assert!(first.chosen.is_empty(), "{:?}", first.chosen);
  chat.release();
  readings_ended(&served, 1).await;

  let other = recalled(client, brain, &turn("session-b", "the paint")).await;
  assert_eq!(picked(&other), Vec::<i64>::new());
  let step = RecallAsk {
    step: Some(true),
    ..turn("session-a", "the paint")
  };
  // A turn and a step of the session at once take the row once between them.
  let next = turn("session-a", "the paint");
  let (one, two) = tokio::join!(recalled(client, brain, &next), recalled(client, brain, &step));
  assert_eq!([picked(&one), picked(&two)].concat(), [shed]);
  assert_eq!(picked(&recalled(client, brain, &step).await), Vec::<i64>::new());
}

#[tokio::test]
async fn the_rows_of_a_question_that_fails_are_neither_needed_nor_passed() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let served = served(&gateway, &chat, 1).await;
  let brain = brain_of(&served.client).await;
  let shed = added(&served, brain, "fact", "The car is in the shed.").await;
  let red = added(&served, brain, "fact", "The car is red.").await;
  added(&served, brain, "fact", "The car is in the barn.").await;
  chat.garble("barn");

  recalled(&served.client, brain, &turn("session-a", "where is the car")).await;
  readings_ended(&served, 1).await;

  let kept: (Vec<i64>, Vec<i64>, bool) = sqlx::query_as("SELECT needed, passed, complete FROM asks")
    .fetch_one(&served.store.pool)
    .await
    .unwrap();
  assert_eq!(kept, (vec![shed], vec![red], false));
  assert_eq!(served.store.recall_health().read, 1);

  chat.garble("car");
  recalled(&served.client, brain, &turn("session-b", "where is the car")).await;
  readings_ended(&served, 2).await;
  assert_eq!(served.store.recall_health().unread, 1);
}

#[tokio::test]
async fn a_fold_leaves_nothing_waiting_even_of_a_reading_under_way() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let served = served(&gateway, &chat, 10).await;
  let client = &served.client;
  let brain = brain_of(client).await;
  added(&served, brain, "fact", "The car is in the shed.").await;

  chat.hold();
  recalled(client, brain, &turn("session-a", "where is the car")).await;
  until(|| chat.asked() == 1).await;
  let fold = Fold {
    session_key: "session-a".to_owned(),
  };
  client.fold(brain, &fold).await.unwrap();
  chat.release();
  readings_ended(&served, 1).await;

  let next = recalled(client, brain, &turn("session-a", "the paint")).await;
  assert_eq!(picked(&next), Vec::<i64>::new());
}

#[tokio::test]
async fn a_pick_waits_for_an_ask_that_takes_it_and_goes_out_in_its_live_version() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed", "briefly"]).await);
  let served = served(&gateway, &chat, 10).await;
  let client = &served.client;
  let brain = brain_of(client).await;
  let shed = added(&served, brain, "fact", "The car is in the shed.").await;
  let rule = added(&served, brain, "rule", "Speak of the car briefly.").await;
  recalled(client, brain, &turn("session-a", "where is the car")).await;
  readings_ended(&served, 1).await;
  let fuller = Learning {
    kind: "fact".to_owned(),
    text: "The car is in the shed behind the house.".to_owned(),
    source: Source::Own,
    strengthens: Some(shed),
    actor_name: "writer-a".to_owned(),
    subjects: vec![subject("concept", "car")],
    importance: None,
    confirms: Vec::new(),
    replaces: Vec::new(),
    grounds: Vec::new(),
    concepts: Vec::new(),
    valid_from: None,
    schedule: None,
    situations: Vec::new(),
    matters: Vec::new(),
    ends: Vec::new(),
    session_key: None,
    probe: None,
    key: None,
    layer_id: None,
    labels: Default::default(),
    locked: None,
    internal_only: None,
    shared: None,
    standing: None,
    fixed: None,
  };
  let newer = client.learn(brain, &fuller).await.unwrap().written.unwrap().id;

  let rules_only = RecallAsk {
    only: Some(Only::Instructions),
    ..turn("session-a", "the paint")
  };
  assert_eq!(picked(&recalled(client, brain, &rules_only).await), [rule]);
  let rest = recalled(client, brain, &turn("session-a", "the garden")).await;
  assert_eq!(picked(&rest), [newer]);
  assert!(rest.block.contains("behind the house"), "{}", rest.block);
}

#[tokio::test]
async fn an_explained_ask_answers_with_its_own_reading_and_keeps_nothing() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let served = served(&gateway, &chat, 10).await;
  let brain = brain_of(&served.client).await;
  let shed = added(&served, brain, "fact", "The car is in the shed.").await;
  let ask = RecallAsk {
    words: "where is the car".to_owned(),
    record: Some(false),
    explain: Some(true),
    ..RecallAsk::default()
  };

  let recall = recalled(&served.client, brain, &ask).await;

  assert_eq!(picked(&recall), [shed]);
  assert_eq!(recall.explain.unwrap().chosen.len(), 1);
  let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM asks")
    .fetch_one(&served.store.pool)
    .await
    .unwrap();
  assert_eq!(kept, 0);
}

#[tokio::test]
async fn a_row_the_answer_did_not_rank_is_ranked_for_the_reading_and_comes_to_the_front() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["barn"]).await);
  let reranking = Reranking::new().await;
  reranking.score(&[("barn", 3.0), ("car", -11.0)]);
  // The answer asks the reranker about no row.
  let rules = Rules {
    recall_floor: -1_000.0,
    recall_ms: 60_000,
    rank_rows: 0,
    read_rows_quiet: 1,
    ..Rules::default()
  };
  let embedding = gateway.config("stand-in");
  let served = Served::ranking_and_reading(embedding, reranking.config(), chat.config(), rules).await;
  let brain = brain_of(&served.client).await;
  added(&served, brain, "fact", "The car is in the shed.").await;
  added(&served, brain, "fact", "The car is red.").await;
  let barn = added(&served, brain, "fact", "A barn owl nests by the far field.").await;

  let answer = recalled(&served.client, brain, &turn("session-a", "where is the car")).await;
  readings_ended(&served, 1).await;

  let last = answer.chosen.last().unwrap();
  assert_eq!((last.memory_id, last.rerank_score), (barn, None), "{:?}", answer.chosen);
  let needed: Vec<i64> = sqlx::query_scalar("SELECT unnest(needed) FROM asks")
    .fetch_all(&served.store.pool)
    .await
    .unwrap();
  assert_eq!(needed, [barn]);
}

#[tokio::test]
async fn a_verified_row_takes_the_reading_place_of_one_that_scores_above_it() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["car", "barn"]).await);
  let rules = Rules {
    recall_floor: -1_000.0,
    recall_ms: 60_000,
    read_rows_quiet: 1,
    ..Rules::default()
  };
  let served = Served::reading(gateway.config("stand-in"), chat.config(), rules).await;
  let brain = brain_of(&served.client).await;
  added(&served, brain, "fact", "The car is in the shed.").await;
  let barn = added(&served, brain, "fact", "A barn owl nests by the far field.").await;
  recalled(&served.client, brain, &turn("session-a", "where is the car")).await;
  readings_ended(&served, 1).await;
  // As a check of that ask leaves it.
  sqlx::query("UPDATE asks SET needed = '{}', verified = ARRAY[$1::bigint]")
    .bind(barn)
    .execute(&served.store.pool)
    .await
    .unwrap();
  served.store.load_vectors().await.unwrap();

  // Other words, so the ask takes no earlier reading's result.
  let answer = recalled(&served.client, brain, &turn("session-b", "where is the car now")).await;
  readings_ended(&served, 2).await;

  assert_eq!(answer.chosen.last().unwrap().memory_id, barn, "{:?}", answer.chosen);
  let needed: Vec<i64> =
    sqlx::query_scalar("SELECT unnest(needed) FROM asks WHERE session_key = 'session-b'")
      .fetch_all(&served.store.pool)
      .await
      .unwrap();
  assert_eq!(needed, [barn]);
}

#[tokio::test]
async fn an_agent_that_refuses_is_not_asked_again_until_its_pause_is_over() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let served = served(&gateway, &chat, 10).await;
  let brain = brain_of(&served.client).await;
  let shed = added(&served, brain, "fact", "The car is in the shed.").await;
  chat.refuse(Some((404, "unknown-agent")));

  recalled(&served.client, brain, &turn("a", "one car")).await;
  readings_ended(&served, 1).await;
  recalled(&served.client, brain, &turn("b", "two cars")).await;
  readings_ended(&served, 2).await;
  assert_eq!((chat.asked(), readings(&served)), (1, (0, 2)));

  chat.refuse(None);
  later(61).await;
  recalled(&served.client, brain, &turn("c", "red car")).await;
  readings_ended(&served, 3).await;

  assert_eq!((chat.asked(), readings(&served)), (2, (1, 2)));
  assert_eq!(picked(&recalled(&served.client, brain, &turn("c", "old car")).await), [shed]);
}

#[tokio::test]
async fn one_question_alone_looks_past_a_refusal_and_each_look_doubles_the_pause() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let served = served(&gateway, &chat, 1).await;
  let brain = brain_of(&served.client).await;
  for text in ["The car is in the shed.", "The car is red.", "The car is old."] {
    added(&served, brain, "fact", text).await;
  }
  chat.refuse(Some((503, "road-closed")));
  // The seconds passed before an ask, and the questions that have arrived once it is done with: the first of
  // three alone, then one look past the first pause, none past as long again, and one past the doubled pause.
  let asks = [(0, "one car", 1), (61, "two cars", 2), (60, "red car", 2), (61, "old car", 3)];

  for (at, (seconds, words, asked)) in (1..).zip(asks) {
    later(seconds).await;
    recalled(&served.client, brain, &turn(words, words)).await;
    readings_ended(&served, at).await;
    assert_eq!(chat.asked(), asked, "{words}");
  }
}

#[tokio::test]
async fn every_refusal_rests_the_reading_alone_and_another_choice_ends_the_rest_at_once() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let served = served(&gateway, &chat, 10).await;
  let client = &served.client;
  let brain = brain_of(client).await;
  let shed = added(&served, brain, "fact", "The car is in the shed.").await;
  let choice = |on, agent: Option<&str>| ReviewerChoice {
    on,
    agent: agent.map(str::to_owned),
  };

  let refusals = [(404, "unknown-agent"), (409, "agent-off"), (503, "road-closed")];
  for (ended, (status, code)) in (1..).zip(refusals) {
    client.set_reviewer(&choice(true, Some("writer-a"))).await.unwrap();
    chat.refuse(Some((status, code)));
    recalled(client, brain, &turn(code, "one car")).await;
    readings_ended(&served, ended).await;
    assert_eq!(client.reviewer().await.unwrap().resting.as_deref(), Some(code));
  }
  assert_eq!(chat.asked(), 3);

  chat.refuse(None);
  let chosen = client.set_reviewer(&choice(true, Some("writer-b"))).await.unwrap();
  assert_eq!((chosen.agent.as_deref(), chosen.resting), (Some("writer-b"), None));
  recalled(client, brain, &turn("after", "red car")).await;
  readings_ended(&served, 4).await;
  assert_eq!(chat.heard(), ("agent:writer-b".to_owned(), "1".to_owned()));
  assert_eq!(picked(&recalled(client, brain, &turn("after", "old car")).await), [shed]);

  let off = client.set_reviewer(&choice(false, None)).await.unwrap();
  assert_eq!((off.on, off.agent, off.resting), (false, None, None));
  let asked = chat.asked();
  recalled(client, brain, &turn("off", "new car")).await;
  assert_eq!(chat.asked(), asked);
  assert_eq!(refused(client.set_reviewer(&choice(true, Some(" "))).await).0, 400);

  // What was chosen is read in again from the store.
  served.store.load_reviewer().await.unwrap();
  assert!(!served.store.reviewer().on);
  client.set_reviewer(&choice(true, None)).await.unwrap();
  recalled(client, brain, &turn("default", "big car")).await;
  until(|| chat.heard().0 == "agent:reviewer").await;
}

#[tokio::test]
async fn recall_answers_while_the_agent_refuses_or_the_gateway_is_not_reached() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  chat.refuse(Some((409, "no-road")));
  let mut unreached = chat.config();
  unreached.address = "http://127.0.0.1:1".to_owned();

  for (road, code) in [(chat.config(), "no-road"), (unreached, "unreachable")] {
    let rules = Rules {
      recall_ms: 60_000,
      read_retry_ms: 0,
      ..Rules::default()
    };
    let served = Served::reading(gateway.config("stand-in"), road, rules).await;
    let brain = brain_of(&served.client).await;
    added(&served, brain, "fact", "The car is in the shed.").await;

    let answer = recalled(&served.client, brain, &turn("a", "where is the car")).await;
    readings_ended(&served, 1).await;

    assert!(answer.block.contains("The car is in the shed."), "{code}: {}", answer.block);
    assert_eq!(served.store.reviewer().resting.as_deref(), Some(code));
  }
}

/// How many asks each reading came to: read, and given up.
fn readings(served: &Served) -> (i64, i64) {
  let health = served.store.recall_health();
  (health.read, health.unread)
}

#[tokio::test]
async fn the_asks_past_those_read_at_once_wait_and_are_all_read() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let rules = Rules {
    reads_at_once: 2,
    ..rules(10)
  };
  let served = Served::reading(gateway.config("stand-in"), chat.config(), rules).await;
  let brain = brain_of(&served.client).await;
  added(&served, brain, "fact", "The car is in the shed.").await;

  chat.hold();
  for (session, words) in [("a", "one car"), ("b", "two cars"), ("c", "red car"), ("d", "old car")] {
    recalled(&served.client, brain, &turn(session, words)).await;
  }
  until(|| chat.asked() == 1).await;
  // Far past what an explained ask is waited for.
  later(60).await;
  chat.release();
  readings_ended(&served, 4).await;

  assert_eq!(readings(&served), (4, 0));
  assert_eq!(chat.asked(), 4);
}

/// A service reading one ask at a time, holding the car's row, its chat model answering nothing yet.
async fn one_at_a_time(gateway: &Gateway, chat: &Chat, rules: Rules) -> (Served, i64) {
  let rules = Rules {
    reads_at_once: 1,
    ..rules
  };
  let served = Served::reading(gateway.config("stand-in"), chat.config(), rules).await;
  let brain = brain_of(&served.client).await;
  added(&served, brain, "fact", "The car is in the shed.").await;
  chat.hold();
  recalled(&served.client, brain, &turn("a", "one car")).await;
  until(|| chat.asked() == 1).await;
  (served, brain)
}

#[tokio::test]
async fn the_oldest_ask_past_the_line_is_given_up() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let rules = Rules {
    reads_waiting: 1,
    ..rules(10)
  };
  let (served, brain) = one_at_a_time(&gateway, &chat, rules).await;
  recalled(&served.client, brain, &turn("b", "two cars")).await;
  recalled(&served.client, brain, &turn("c", "red car")).await;
  assert_eq!(readings(&served), (0, 1));
  chat.release();
  readings_ended(&served, 3).await;

  assert_eq!(readings(&served), (2, 1));
  assert_eq!(chat.asked(), 2);
  let unread: Vec<String> = sqlx::query_scalar("SELECT words FROM asks WHERE waiting IS NULL")
    .fetch_all(&served.store.pool)
    .await
    .unwrap();
  assert_eq!(unread, ["two cars"]);
}

#[tokio::test]
async fn an_ask_that_waited_too_long_in_line_is_given_up() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let rules = Rules {
    read_keep_ms: 60_000,
    ..rules(10)
  };
  let (served, brain) = one_at_a_time(&gateway, &chat, rules).await;
  recalled(&served.client, brain, &turn("b", "two cars")).await;
  later(61).await;
  chat.release();
  readings_ended(&served, 2).await;

  assert_eq!(readings(&served), (1, 1));
  assert_eq!(chat.asked(), 1);
}

#[tokio::test]
async fn a_reading_judges_fewer_rows_while_another_ask_waits_in_line() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let rules = Rules {
    reads_at_once: 1,
    read_rows_quiet: 2,
    read_rows_busy: 1,
    ..rules(10)
  };
  let served = Served::reading(gateway.config("stand-in"), chat.config(), rules).await;
  let brain = brain_of(&served.client).await;
  added(&served, brain, "fact", "The car is in the shed.").await;
  added(&served, brain, "fact", "The car is red.").await;

  chat.hold();
  recalled(&served.client, brain, &turn("a", "one car")).await;
  until(|| chat.asked() == 1).await;
  recalled(&served.client, brain, &turn("b", "two cars")).await;
  recalled(&served.client, brain, &turn("c", "red car")).await;
  chat.release();
  readings_ended(&served, 3).await;

  // The newest in line is read first: "red car" while "two cars" waits, which then empties the line.
  let judged: Vec<(String, i32)> =
    sqlx::query_as("SELECT words, cardinality(needed) + cardinality(passed) FROM asks ORDER BY id")
      .fetch_all(&served.store.pool)
      .await
      .unwrap();
  let expected = [("one car", 2), ("two cars", 2), ("red car", 1)];
  assert_eq!(judged, expected.map(|(words, rows)| (words.to_owned(), rows)));
}

#[tokio::test]
async fn an_ask_past_the_hour_s_is_not_sent_until_the_hour_has_room() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let rules = Rules {
    asks_an_hour: 2,
    ..rules(10)
  };
  let served = Served::reading(gateway.config("stand-in"), chat.config(), rules).await;
  let brain = brain_of(&served.client).await;
  added(&served, brain, "fact", "The car is in the shed.").await;

  for (at, words) in (1..).zip(["one car", "two cars", "red car"]) {
    recalled(&served.client, brain, &turn(words, words)).await;
    readings_ended(&served, at).await;
  }
  assert_eq!((chat.asked(), readings(&served)), (2, (2, 1)));
  assert_eq!(served.store.reviewer().resting, None);

  later(60 * 60).await;
  recalled(&served.client, brain, &turn("d", "old car")).await;
  until(|| chat.asked() == 3).await;
}

/// A brain of this agent holding two rows a tending finds close.
async fn tendable(served: &Served, agent: &str) -> i64 {
  let brain = brain_for(&served.client, agent).await;
  added(served, brain, "fact", "The car is in the shed.").await;
  added(served, brain, "fact", "The car is in the shed now.").await;
  brain
}

/// The purpose of each ask of the reviewer and whether it was sent, in the order kept.
async fn kept_asks(served: &Served) -> Vec<(String, bool)> {
  sqlx::query_as("SELECT purpose, sent FROM review_asks ORDER BY ctid")
    .fetch_all(&served.store.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_tending_waiting_for_the_hour_leaves_readings_their_half_and_ends_after_it() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let rules = Rules {
    asks_an_hour: 2,
    ..rules(10)
  };
  let served = Served::reading(gateway.config("stand-in"), chat.config(), rules).await;
  let brain = tendable(&served, "agent-a").await;

  served.client.tend(brain).await.unwrap();
  until(|| chat.asked() == 1).await;
  for (at, words) in (1..).zip(["one car", "two cars"]) {
    recalled(&served.client, brain, &turn(words, words)).await;
    readings_ended(&served, at).await;
  }
  assert_eq!((chat.asked(), readings(&served)), (2, (1, 1)));
  let asks = kept_asks(&served).await;
  let of = |purpose: &str, sent| asks.iter().filter(|one| **one == (purpose.to_owned(), sent)).count();
  assert_eq!((of("tending", true), of("reading", true), of("reading", false)), (1, 1, 1));
  assert!(served.client.tending(brain).await.unwrap().running);

  later(60 * 60).await;
  let tending = ended(&served.client, brain).await;
  assert_eq!((tending.error, chat.asked()), (None, 3));
}

#[tokio::test]
async fn a_reading_goes_next_past_the_tendings_in_line() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let served = served(&gateway, &chat, 10).await;
  let mut brains = Vec::new();
  for agent in ["agent-a", "agent-b", "agent-c"] {
    brains.push(tendable(&served, agent).await);
  }

  chat.hold();
  served.client.tend(brains[0]).await.unwrap();
  until(|| chat.asked() == 1).await;
  served.client.tend(brains[1]).await.unwrap();
  served.client.tend(brains[2]).await.unwrap();
  until(|| served.store.asks_waiting() == 2).await;
  recalled(&served.client, brains[0], &turn("a", "one car")).await;
  until(|| served.store.asks_waiting() == 3).await;
  chat.release();
  until(|| chat.asked() >= 2).await;

  let next: Vec<String> =
    kept_asks(&served).await.into_iter().take(2).map(|(purpose, _)| purpose).collect();
  assert_eq!(next, ["tending", "reading"]);
}

#[tokio::test]
async fn the_asks_of_the_hour_before_a_start_still_count() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let rules = Rules {
    asks_an_hour: 2,
    ..rules(10)
  };
  let served = Served::reading(gateway.config("stand-in"), chat.config(), rules).await;
  let brain = brain_of(&served.client).await;
  added(&served, brain, "fact", "The car is in the shed.").await;
  for ago in [60_000, 60_000] {
    sqlx::query("INSERT INTO review_asks (at, purpose, sent) VALUES ($1, 'reading', true)")
      .bind(now() - ago)
      .execute(&served.store.pool)
      .await
      .unwrap();
  }

  served.store.load_reviewer().await.unwrap();
  recalled(&served.client, brain, &turn("a", "one car")).await;
  readings_ended(&served, 1).await;

  assert_eq!((chat.asked(), readings(&served)), (0, (0, 1)));
}

#[tokio::test]
async fn an_hour_reads_every_message_first_and_a_session_s_step_once() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let rules = Rules {
    reads_an_hour: 4,
    read_session_ms: 60 * 60 * 1_000,
    ..rules(10)
  };
  let served = Served::reading(gateway.config("stand-in"), chat.config(), rules).await;
  let brain = brain_of(&served.client).await;
  added(&served, brain, "fact", "The car is in the shed.").await;

  let message = |session: &str, words: &str| RecallAsk {
    moment: Some(Moment::Message),
    ..turn(session, words)
  };
  let asks = [
    turn("a", "car step one"),
    turn("a", "car step again"),
    message("a", "car message one"),
    turn("b", "car step at the half"),
    message("a", "car message two"),
    message("a", "car message three"),
    message("a", "car message past the hour"),
  ];
  for ask in &asks {
    recalled(&served.client, brain, ask).await;
  }
  readings_ended(&served, 4).await;

  let kept: Vec<String> = sqlx::query_scalar("SELECT words FROM asks ORDER BY id")
    .fetch_all(&served.store.pool)
    .await
    .unwrap();
  assert_eq!(kept, ["car step one", "car message one", "car message two", "car message three"]);
}

#[tokio::test]
async fn the_rows_of_an_ask_go_in_one_question() {
  let (gateway, chat) = (Gateway::new().await, Chat::needing(&["shed"]).await);
  let rules = Rules {
    recall_floor: 1_000.0,
    recall_ms: 60_000,
    ..Rules::default()
  };
  let served = Served::reading(gateway.config("stand-in"), chat.config(), rules).await;
  let brain = brain_of(&served.client).await;
  for number in 0..24 {
    added(&served, brain, "fact", &format!("The car has part {number}.")).await;
  }

  recalled(&served.client, brain, &turn("a", "the car")).await;
  readings_ended(&served, 1).await;

  let judged: i32 = sqlx::query_scalar("SELECT cardinality(needed) + cardinality(passed) FROM asks")
    .fetch_one(&served.store.pool)
    .await
    .unwrap();
  assert_eq!((chat.asked(), judged), (1, 24));
}
