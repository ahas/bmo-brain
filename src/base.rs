//! The candidates of the base raised from a source brain (docs/design.md, 「Raising a memory to the base」;
//! docs/boundary-api.md, 「Raising candidates」): the source sifted, each memory left judged by the
//! classifier the configuration names, one chat completion each, and a candidate written as a pending row of the
//! base unless the run is dry. The administrator's command raises one brain; the service passes over every
//! agent's brain at its start and every half hour, and keeps how that pass came out for the review.

use std::path::PathBuf;
use std::sync::MutexGuard;
use std::time::Duration;

use bmo_brain_client::{BaseReview, BaseStopped, HttpClient, Memory, Relation};
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::task::JoinHandle;

use crate::gateway;
use crate::store::base::{PassOver, Verdict};
use crate::store::{Held, Store, now};

/// How often the service passes over the agents' brains.
pub const EVERY: Duration = Duration::from_secs(30 * 60);

/// How long one ask of the classifier is waited for.
const PATIENCE: Duration = Duration::from_secs(120);
/// The asks left unanswered one after another before a run gives the rest up.
const UNANSWERED_MOST: usize = 3;
/// The memories one pass asks about, over every brain together.
const ASKS_A_PASS: usize = 100;
/// The candidates waiting on a decision at which a pass asks no more.
const PENDING_MOST: usize = 50;

/// The chat model the candidates are judged by.
#[derive(Clone, Debug, Deserialize)]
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
  /// The registration's name.
  pub model: String,
  /// The answer's ceiling.
  #[serde(default = "default_max_tokens")]
  pub max_tokens: i64,
  /// How many asks stand at once.
  #[serde(default = "default_concurrency")]
  pub concurrency: usize,
  /// How long no reading asks the model after the first answer that the gateway does not know it.
  #[serde(default = "crate::store::vectors::default_unknown_model_pause_ms")]
  pub unknown_model_pause_ms: u64,
  /// The most that pause grows to.
  #[serde(default = "crate::store::vectors::default_unknown_model_pause_most_ms")]
  pub unknown_model_pause_most_ms: u64,
}

fn default_max_tokens() -> i64 {
  400
}

fn default_concurrency() -> usize {
  4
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
or library is not one. When in doubt, answer no. Begin the answer with the one word yes or no, \
then give one short English sentence why.";

/// What the classifier said of one memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Judgement {
  /// It fits anyone, with the model's sentence.
  Fits(String),
  /// It does not.
  DoesNotFit,
  /// The answer was neither yes nor no.
  Unread(String),
  /// The ask came to no answer.
  Failed(String),
}

#[derive(Serialize)]
struct Message<'a> {
  role: &'static str,
  content: &'a str,
}

#[derive(Serialize)]
struct Kwargs {
  enable_thinking: bool,
}

#[derive(Serialize)]
struct Ask<'a> {
  model: &'a str,
  messages: Vec<Message<'a>>,
  max_tokens: i64,
  chat_template_kwargs: Kwargs,
}

/// The words a memory is asked with: its type, its text and the words of the nodes that call it to mind.
pub fn asked(memory: &Memory) -> String {
  let mut words = format!("Type: {}\nMemory: {}", memory.kind, memory.text.trim());
  for node in memory.nodes.iter().filter(|node| node.relation == Relation::Calls) {
    words.push_str(&format!("\nFiled under the {}: {}", node.kind, node.text.trim()));
  }
  words
}

/// An answer read: its first word yes or no, and the rest as the reason.
pub fn read_answer(answer: &str) -> Judgement {
  let answer = answer.trim();
  let first: String = answer
    .split_whitespace()
    .next()
    .unwrap_or("")
    .chars()
    .filter(|c| c.is_alphabetic())
    .collect();
  let rest = answer.split_once(char::is_whitespace).map_or("", |(_, rest)| rest).trim();
  match first.to_lowercase().as_str() {
    "yes" => Judgement::Fits(rest.to_owned()),
    "no" => Judgement::DoesNotFit,
    _ => Judgement::Unread(format!("the answer begins with neither yes nor no: {first:?}")),
  }
}

/// One memory judged by the classifier.
pub async fn judge(http: &HttpClient, config: &ClassifierConfig, memory: &Memory) -> Judgement {
  let address = gateway::address(&config.address, "/v1/chat/completions");
  let words = asked(memory);
  let ask = Ask {
    model: &config.model,
    messages: vec![
      Message {
        role: "system",
        content: QUESTION,
      },
      Message {
        role: "user",
        content: &words,
      },
    ],
    max_tokens: config.max_tokens,
    chat_template_kwargs: Kwargs {
      enable_thinking: false,
    },
  };
  let unit_key = config.unit_key.as_deref();
  let answer = match gateway::post(http, &address, unit_key, &config.key_file, None, &ask).await {
    Ok(answer) => answer,
    Err(why) => return Judgement::Failed(why),
  };
  let status = answer.status();
  if !status.is_success() {
    let said = answer.text().await.ok().and_then(|body| gateway::sentence(&body));
    return Judgement::Failed(gateway::refusal(&address, status, said.as_deref()));
  }
  let body: Value = match answer.json().await {
    Ok(body) => body,
    Err(why) => return Judgement::Failed(format!("{address}: the answer does not read: {why}")),
  };
  match body["choices"][0]["message"]["content"].as_str() {
    Some(content) => read_answer(content),
    None => Judgement::Failed(format!("{address}: the answer holds no message")),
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
  /// Why the classifier does not answer: the last failure of a run that gave up, or that heard no answer.
  pub unanswered: Option<String>,
}

/// The most a run asks about and writes.
#[derive(Clone, Copy)]
struct Most {
  asks: usize,
  written: usize,
}

/// The run: the source sifted, each memory left judged, and each candidate written into the base and each other
/// verdict kept unless the run is dry; without a classifier nothing is judged.
pub async fn raise(
  store: &Store,
  classifier: Option<&ClassifierConfig>,
  run: &Run,
) -> Result<Came, String> {
  let sifted = store
    .base_sift(run.from, &run.pass_over, run.limit)
    .await
    .map_err(|why| why.to_string())?;
  let mut came = Came::default();
  match classifier {
    None => came.unjudged = sifted.left.len(),
    Some(config) => {
      let all = Most {
        asks: usize::MAX,
        written: usize::MAX,
      };
      ask_each(store, config, &sifted.left, all, run.dry_run, &mut came).await?;
    }
  }
  came.sifted = sifted;
  Ok(came)
}

/// These memories asked about in turn, as many at once as the classifier takes, each answer kept as it comes,
/// until the most asked or written is reached or the classifier stops answering.
async fn ask_each(
  store: &Store,
  config: &ClassifierConfig,
  memories: &[Memory],
  most: Most,
  dry_run: bool,
  came: &mut Came,
) -> Result<(), String> {
  let http = HttpClient::builder()
    .no_proxy()
    .timeout(PATIENCE)
    .build()
    .map_err(|why| format!("no HTTP client: {why}"))?;
  let base = if dry_run {
    None
  } else {
    Some(store.base_made().await.map_err(|why| why.to_string())?)
  };
  let (mut asked, mut unanswered, mut heard) = (0, 0, false);
  let mut last_failure = None;
  loop {
    let at_once = config
      .concurrency
      .max(1)
      .min(UNANSWERED_MOST - unanswered)
      .min(most.written.saturating_sub(came.written))
      .min(most.asks.saturating_sub(asked))
      .min(memories.len() - asked);
    if at_once == 0 {
      break;
    }
    let batch = &memories[asked..asked + at_once];
    asked += at_once;
    let judged = join_all(batch.iter().map(|memory| judge(&http, config, memory))).await;
    for (memory, judgement) in batch.iter().zip(judged) {
      if let Judgement::Failed(why) = judgement {
        unanswered += 1;
        came.unjudged += 1;
        came.failures.push(format!("memory {}: {why}", memory.id));
        last_failure = Some(why);
        continue;
      }
      unanswered = 0;
      heard = true;
      let mut verdict = None;
      match judgement {
        Judgement::Fits(reason) => {
          came.judged += 1;
          came.fits += 1;
          let written = match base {
            None => None,
            Some(base) => match store.base_raise(base, memory, &config.model, &reason).await {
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
        Judgement::Failed(_) => {}
      }
      if let Some(verdict) = verdict.filter(|_| !dry_run)
        && let Err(why) = store.base_verdict(memory.id, verdict, &config.model).await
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
  let Some(config) = store.classifier() else {
    review.stopped = Some(BaseStopped::NoClassifier);
    return Ok(());
  };
  let pending = store.base_pending().await.map_err(|why| why.to_string())?;
  let most = Most {
    asks: ASKS_A_PASS,
    written: PENDING_MOST.saturating_sub(pending),
  };
  let mut came = Came::default();
  ask_each(store, config, &queue, most, false, &mut came).await?;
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
