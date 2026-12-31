//! The candidates of the base raised from a source brain (docs/design.md, 「Raising a memory to the base」;
//! docs/boundary-api.md, 「Raising candidates」): the source sifted, each memory left judged by the
//! reviewer's agent, several to a chat completion, and a candidate written as a pending row of the
//! base unless the run is dry. The administrator's command raises one brain; the service passes over every
//! agent's brain at its start and every half hour, and keeps how that pass came out for the review.

use std::path::PathBuf;
use std::sync::MutexGuard;
use std::time::Duration;

use bmo_brain_client::{BaseReview, BaseStopped, Memory, Relation};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::classifier::{AskFault, Model, Purpose, number};
use crate::store::base::{PassOver, Verdict};
use crate::store::{Held, Store, now};

/// How often the service passes over the agents' brains.
pub const EVERY: Duration = Duration::from_secs(30 * 60);

/// The answer's ceiling, over its room for each memory asked.
const JUDGEMENT_TOKENS: i64 = 200;
const TOKENS_A_MEMORY: i64 = 120;
/// The memories of one ask.
const AT_A_TIME: usize = 10;
/// How long one ask of the reviewer is waited for.
const PATIENCE: Duration = Duration::from_secs(120);
/// The asks left unanswered one after another before a run gives the rest up.
const UNANSWERED_MOST: usize = 3;
/// The memories one pass asks about, over every brain together.
const ASKS_A_PASS: usize = 100;
/// The candidates waiting on a decision at which a pass asks no more.
const PENDING_MOST: usize = 50;

/// The gateway the reviewer's agent is asked through: the configuration's `[classifier]`, or the embedding's
/// where it names none.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassifierConfig {
  /// The LLM gateway's base address, whose `/v1/chat/completions` is asked.
  pub address: String,
  /// The file holding the gateway's bearer key, read at each ask.
  pub key_file: PathBuf,
  /// Whether the gateway takes a unit's key: the brain's own is asked under first, the file's key where refused.
  /// Unsaid, it is so where `key_file` is the platform gateway's own under the data root.
  #[serde(default)]
  pub keyed: Option<bool>,
  /// The brain's key, read as the configuration is, where the gateway takes one.
  #[serde(skip)]
  pub unit_key: Option<String>,
  // Written by a file from before the reviewer's agent set them; accepted and not used.
  #[serde(default)]
  pub model: Option<IgnoredAny>,
  #[serde(default)]
  pub max_tokens: Option<IgnoredAny>,
  #[serde(default)]
  pub concurrency: Option<IgnoredAny>,
  #[serde(default)]
  pub unknown_model_pause_ms: Option<IgnoredAny>,
  #[serde(default)]
  pub unknown_model_pause_most_ms: Option<IgnoredAny>,
}

impl ClassifierConfig {
  /// The keys the file writes that are not used.
  pub(crate) fn unused(&self) -> Vec<&'static str> {
    [
      ("model", self.model),
      ("max_tokens", self.max_tokens),
      ("concurrency", self.concurrency),
      ("unknown_model_pause_ms", self.unknown_model_pause_ms),
      ("unknown_model_pause_most_ms", self.unknown_model_pause_most_ms),
    ]
    .into_iter()
    .filter_map(|(key, written)| written.map(|_| key))
    .collect()
  }
}

/// The question every memory is asked under.
pub const QUESTION: &str = "You judge whether one memory an agent kept may be handed, unchanged, to every agent \
of every organisation. Answer yes only where all of it holds for anyone doing such work anywhere: how a public \
tool, language, library, protocol or method behaves, a pitfall of one and its remedy, a habit of careful work. \
Answer no where any of it is bound to something of the writer's own: a deployment, a repository or codebase, a \
product or service of theirs, a machine or host, a person by name or by role, a room, a team, an organisation, a \
worker or agent of theirs, an owner's instruction or preference, a plan, a purchase or an errand; and no where it \
makes sense only with private context. The situations and matters the memory is filed under are shown with it and \
would be handed over with it: judge their words by the same standard. Answer no where the memory's words, or a \
situation's or matter's, name or let one recognise a person, a conversation or a company; the name of a public tool \
or library is not one. When in doubt, answer no. Several memories are listed, each under its number: judge \
each one separately, by its own words alone. Answer with JSON alone, one entry for every number, holding the \
one word yes or no and one short English sentence why: \
{\"answers\":[{\"number\":1,\"answer\":\"no\",\"reason\":\"...\"}]}";

/// What the reviewer said of one memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Judgement {
  /// It fits anyone, with the model's sentence.
  Fits(String),
  /// It does not.
  DoesNotFit,
  /// The answer was neither yes nor no.
  Unread(String),
  /// The answer passed this memory by.
  Missing,
  /// The ask came to no answer.
  Failed(String),
}

/// The words a memory is asked with: its type, its text and the words of the nodes that call it to mind.
pub fn asked(memory: &Memory) -> String {
  let mut words = format!("Type: {}\nMemory: {}", memory.kind, memory.text.trim());
  for node in memory.nodes.iter().filter(|node| node.relation == Relation::Calls) {
    words.push_str(&format!("\nFiled under the {}: {}", node.kind, node.text.trim()));
  }
  words
}

#[derive(Deserialize)]
struct Answers {
  answers: Vec<Value>,
}

/// What holds the answer about `count` memories to a yes or a no under each of their numbers.
fn answers_schema(count: usize) -> Value {
  let entry = json!({
    "type": "object",
    "properties": {
      "number": { "type": "integer", "enum": (1..=count).collect::<Vec<_>>() },
      "answer": { "type": "string", "enum": ["yes", "no"] },
      "reason": { "type": "string" },
    },
    "required": ["number", "answer", "reason"],
    "additionalProperties": false,
  });
  json!({
    "type": "object",
    "properties": { "answers": { "type": "array", "items": entry, "maxItems": count } },
    "required": ["answers"],
    "additionalProperties": false,
  })
}

/// What an answer about `count` memories says of the one numbered `at`, from one.
fn judgement(answers: &[Value], at: usize, count: usize) -> Judgement {
  let Some(entry) = answers.iter().find(|entry| number(&entry["number"], count + 1) == Some(at)) else {
    return Judgement::Missing;
  };
  let said = entry["answer"].as_str().unwrap_or_default().trim().to_lowercase();
  match said.as_str() {
    "yes" => Judgement::Fits(entry["reason"].as_str().unwrap_or_default().trim().to_owned()),
    "no" => Judgement::DoesNotFit,
    _ => Judgement::Unread(format!("the answer is neither yes nor no: {said:?}")),
  }
}

// These memories judged by the reviewer's agent in one ask, in their order.
async fn judge(model: &Model, memories: &[Memory]) -> Vec<Judgement> {
  let count = memories.len();
  let words: Vec<String> = memories
    .iter()
    .zip(1..)
    .map(|(memory, at)| format!("{at}.\n{}", asked(memory)))
    .collect();
  let ceiling = JUDGEMENT_TOKENS + TOKENS_A_MEMORY * count as i64;
  let schema = answers_schema(count);
  match model.ask::<Answers>(Some(QUESTION), &words.join("\n\n"), ceiling, Some(&schema)).await {
    Ok(came) => (1..=count).map(|at| judgement(&came.answers, at, count)).collect(),
    Err(AskFault::Unread(why)) => vec![Judgement::Unread(why); count],
    Err(why) => vec![Judgement::Failed(why.to_string()); count],
  }
}

/// What a run of the command was told.
#[derive(Clone, Debug)]
pub struct Run {
  pub from: i64,
  pub pass_over: PassOver,
  pub limit: Option<usize>,
  pub dry_run: bool,
}

/// What a run came to, counted, with each candidate's source and the base row written for it, none in a dry run
/// or where the write failed.
#[derive(Clone, Debug, Default)]
pub struct Came {
  pub sifted: crate::store::base::Sifted,
  pub judged: usize,
  pub fits: usize,
  pub does_not_fit: usize,
  pub unjudged: usize,
  pub written: usize,
  pub candidates: Vec<(i64, Option<i64>)>,
  pub failures: Vec<String>,
  /// Why the reviewer does not answer: the last failure of a run that gave up, or that heard no answer.
  pub unanswered: Option<String>,
}

/// The most a run asks about and writes.
#[derive(Clone, Copy)]
struct Most {
  asks: usize,
  written: usize,
}

/// The run: the source sifted, each memory left judged, and each candidate written into the base and each other
/// verdict kept unless the run is dry; with the review off nothing is judged.
pub async fn raise(store: &Store, run: &Run) -> Result<Came, String> {
  let sifted = store
    .base_sift(run.from, &run.pass_over, run.limit)
    .await
    .map_err(|why| why.to_string())?;
  let mut came = Came::default();
  match store.reviewing(PATIENCE, Purpose::Base)? {
    None => came.unjudged = sifted.left.len(),
    Some(model) => {
      let all = Most {
        asks: usize::MAX,
        written: usize::MAX,
      };
      ask_each(store, &model, &sifted.left, all, run.dry_run, &mut came).await?;
    }
  }
  came.sifted = sifted;
  Ok(came)
}

/// These memories asked about in turn, `AT_A_TIME` of them to an ask, each answer kept as it comes,
/// until the most asked or written is reached or the reviewer stops answering.
async fn ask_each(
  store: &Store,
  model: &Model,
  memories: &[Memory],
  most: Most,
  dry_run: bool,
  came: &mut Came,
) -> Result<(), String> {
  let base = if dry_run {
    None
  } else {
    Some(store.base_made().await.map_err(|why| why.to_string())?)
  };
  let (mut asked, mut unanswered, mut heard) = (0, 0, false);
  let mut last_failure = None;
  loop {
    let taken = AT_A_TIME
      .min(most.written.saturating_sub(came.written))
      .min(most.asks.saturating_sub(asked))
      .min(memories.len() - asked);
    if taken == 0 || unanswered == UNANSWERED_MOST {
      break;
    }
    let batch = &memories[asked..asked + taken];
    asked += taken;
    let judged = judge(model, batch).await;
    if let Some(Judgement::Failed(why)) = judged.first() {
      unanswered += 1;
      came.unjudged += batch.len();
      let ids: Vec<String> = batch.iter().map(|memory| memory.id.to_string()).collect();
      came.failures.push(format!("memories {}: {why}", ids.join(", ")));
      last_failure = Some(why.clone());
      continue;
    }
    for (memory, judgement) in batch.iter().zip(judged) {
      unanswered = 0;
      heard = true;
      let mut verdict = None;
      match judgement {
        Judgement::Fits(reason) => {
          came.judged += 1;
          came.fits += 1;
          let written = match base {
            None => None,
            Some(base) => match store.base_raise(base, memory, &model.agent, &reason).await {
              Ok(row) => row.map(|row| {
                came.written += 1;
                row.id
              }),
              Err(why) => {
                came.failures.push(format!("memory {}: {why}", memory.id));
                None
              }
            },
          };
          came.candidates.push((memory.id, written));
        }
        Judgement::DoesNotFit => {
          came.judged += 1;
          came.does_not_fit += 1;
          verdict = Some(Verdict::No);
        }
        Judgement::Unread(why) => {
          came.unjudged += 1;
          came.failures.push(format!("memory {}: {why}", memory.id));
          verdict = Some(Verdict::Unread);
        }
        Judgement::Missing => {
          came.unjudged += 1;
          came.failures.push(format!("memory {}: the answer passed it by", memory.id));
        }
        Judgement::Failed(_) => {}
      }
      if let Some(verdict) = verdict.filter(|_| !dry_run)
        && let Err(why) = store.base_verdict(memory.id, verdict, &model.agent).await
      {
        came.failures.push(format!("memory {}: {why}", memory.id));
      }
    }
  }
  came.unjudged += memories.len() - asked;
  if unanswered == UNANSWERED_MOST || !heard {
    came.unanswered = last_failure;
  }
  Ok(())
}

/// One pass over every agent's brain: the memories never asked about before those whose answer did not read, at
/// most `ASKS_A_PASS` of them and no candidate past `PENDING_MOST` waiting, and how it came out kept.
pub async fn pass(store: &Store) {
  let _running = Running::begun(store);
  let mut review = BaseReview::default();
  if let Err(why) = reviewed(store, &mut review).await {
    review.error = Some(why);
  }
  if let Some(why) = &review.error {
    eprintln!("bmo-brain: the base's pass failed: {why}");
  }
  review.ended_at = Some(now());
  review.running = true;
  *last(store) = review;
}

async fn reviewed(store: &Store, review: &mut BaseReview) -> Result<(), String> {
  let (mut queue, mut unread) = (Vec::new(), Vec::new());
  for brain in store.base_sources().await.map_err(|why| why.to_string())? {
    match store.base_sift(brain, &PassOver::default(), None).await {
      Ok(mut sifted) => {
        unread.extend(sifted.left.split_off(sifted.left.len() - sifted.unread));
        queue.append(&mut sifted.left);
      }
      Err(why) => review.error = Some(format!("brain {brain}: {why}")),
    }
  }
  queue.append(&mut unread);
  review.waiting = queue.len() as i64;
  let Some(model) = store.reviewing(PATIENCE, Purpose::Base)? else {
    review.stopped = Some(BaseStopped::NoClassifier);
    return Ok(());
  };
  let pending = store.base_pending().await.map_err(|why| why.to_string())?;
  let most = Most {
    asks: ASKS_A_PASS,
    written: PENDING_MOST.saturating_sub(pending),
  };
  let mut came = Came::default();
  ask_each(store, &model, &queue, most, false, &mut came).await?;
  for failure in &came.failures {
    eprintln!("bmo-brain: {failure}");
  }
  review.waiting -= (came.does_not_fit + came.written) as i64;
  if let Some(why) = came.unanswered {
    review.stopped = Some(BaseStopped::NoAnswer);
    review.error = Some(why);
  } else if pending + came.written >= PENDING_MOST {
    review.stopped = Some(BaseStopped::Full);
  }
  Ok(())
}

fn last(store: &Store) -> MutexGuard<'_, BaseReview> {
  store.base_review.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The mark that a pass is going, taken off when it is dropped.
struct Running<'a>(&'a Store);

impl<'a> Running<'a> {
  fn begun(store: &'a Store) -> Self {
    last(store).running = true;
    Self(store)
  }
}

impl Drop for Running<'_> {
  fn drop(&mut self) {
    last(self.0).running = false;
  }
}

/// How the last pass came out, whether one is going, and the candidates waiting now.
pub async fn state(store: &Store) -> Held<BaseReview> {
  let mut review = last(store).clone();
  review.candidates = store.base_pending().await? as i64;
  Ok(review)
}

/// The passes, running until they are aborted.
pub fn stand(store: Store) -> JoinHandle<()> {
  tokio::spawn(async move {
    let mut ticks = tokio::time::interval(EVERY);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
      ticks.tick().await;
      pass(&store).await;
    }
  })
}
