//! The reviewer's seat (docs/design.md, 「The reviewer」): whether anything is reviewed, by which agent, and the
//! pause the readings take after the agent's ask is refused. The seat is kept in the database and held in the
//! process, so a change reaches the next ask.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bmo_brain_client::{HttpClient, Reviewer, ReviewerChoice};
use sqlx::PgPool;
use tokio::time::Instant;

use super::base::BASE_KEY;
use super::{Fault, Held, Store, now};
use crate::base::ClassifierConfig;
use crate::classifier::{self, Model, Pace, Purpose};

/// The agent asked where none is chosen.
const DEFAULT_AGENT: &str = "reviewer";
/// The most characters of an agent's name.
const NAME_MOST: usize = 200;
/// How long no reading asks after the first refusal.
const PAUSE: Duration = Duration::from_secs(60);
/// The most that pause grows to.
const PAUSE_MOST: Duration = Duration::from_secs(60 * 60);
/// How long after a reading given up for the hour's asks is told the next one is told.
const SPENT_TOLD: Duration = Duration::from_secs(60 * 60);
/// The window the asks kept are read back over, in milliseconds.
const HOUR_MS: i64 = 60 * 60 * 1_000;
/// The longest a reading's client waits for any answer, past what a rule makes a reading wait.
const PATIENCE: Duration = Duration::from_secs(24 * 60 * 60);

/// The gateway the agent is asked through, where one is configured, and the seat.
#[derive(Debug)]
pub(super) struct Seat {
  road: Option<(ClassifierConfig, HttpClient)>,
  state: Mutex<State>,
  pace: Arc<Pace>,
}

#[derive(Debug, Default)]
struct State {
  on: bool,
  agent: Option<String>,
  /// Counts the choices, so an answer to an ask of an earlier one changes nothing.
  choice: u64,
  rest: Option<Rest>,
  /// When a reading given up for the hour's asks was last told.
  spent_told: Option<Instant>,
}

impl State {
  fn agent(&self) -> &str {
    self.agent.as_deref().unwrap_or(DEFAULT_AGENT)
  }
}

/// A refusal, standing until the agent answers or another is chosen.
#[derive(Debug)]
struct Rest {
  code: String,
  pause: Duration,
  /// Until when no question is sent; the one sent after it looks whether the agent answers.
  again_at: Instant,
}

/// Leave to send one question; where it looks past a rest, the time it put the next look off to.
#[derive(Debug, Clone, Copy)]
pub(super) struct Leave {
  choice: u64,
  look: Option<Instant>,
}

impl Seat {
  pub(super) fn new(road: Option<ClassifierConfig>, pool: PgPool) -> Self {
    let road = road.and_then(|road| {
      let http = classifier::client(PATIENCE).map_err(|why| eprintln!("bmo-brain: no ask is read: {why}"));
      Some((road, http.ok()?))
    });
    Self {
      road,
      state: Mutex::default(),
      pace: Arc::new(Pace::new(pool)),
    }
  }

  fn state(&self) -> MutexGuard<'_, State> {
    self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
  }

  fn choose(&self, on: bool, agent: Option<String>) {
    let mut state = self.state();
    *state = State {
      on,
      agent,
      choice: state.choice + 1,
      rest: None,
      spent_told: None,
    };
  }

  /// Whether a reading given up for the hour's asks is told: one an hour.
  pub(super) fn tells_spent(&self) -> bool {
    let mut state = self.state();
    let now = Instant::now();
    let tells = state.spent_told.is_none_or(|told| now - told >= SPENT_TOLD);
    if tells {
      state.spent_told = Some(now);
    }
    tells
  }

  pub(super) fn resting(&self) -> bool {
    self.state().rest.as_ref().is_some_and(|rest| Instant::now() < rest.again_at)
  }

  /// Leave to send a question now and the model it goes to, which gives up past `most` asks an hour: any while
  /// nothing rests, one alone once a pause is over.
  pub(super) fn leave(&self, most: i64) -> Option<(Leave, Model)> {
    let (road, http) = self.road.as_ref()?;
    let mut state = self.state();
    if !state.on {
      return None;
    }
    let now = Instant::now();
    let look = match state.rest.as_mut() {
      None => None,
      Some(rest) if now < rest.again_at => return None,
      Some(rest) => {
        rest.again_at = now + rest.pause;
        Some(rest.again_at)
      }
    };
    let leave = Leave {
      choice: state.choice,
      look,
    };
    let (pace, purpose) = (self.pace.clone(), Purpose::Reading);
    let model = Model::new(http.clone(), road.clone(), state.agent(), pace, purpose, most, PATIENCE);
    Some((leave, model))
  }

  /// The ask was refused. The first refusal begins the pause; only the refusal of the latest look doubles it.
  pub(super) fn refused(&self, leave: Leave, code: &str, why: &str) {
    let mut state = self.state();
    if state.choice != leave.choice {
      return;
    }
    let now = Instant::now();
    match state.rest.as_mut() {
      None => {
        eprintln!("bmo-brain: no ask is read: the agent {} does not answer: {why}", state.agent());
        state.rest = Some(Rest {
          code: code.to_owned(),
          pause: PAUSE,
          again_at: now + PAUSE,
        });
      }
      Some(rest) if leave.look == Some(rest.again_at) => {
        rest.code = code.to_owned();
        rest.pause = rest.pause.saturating_mul(2).min(PAUSE_MOST);
        rest.again_at = now + rest.pause;
      }
      Some(_) => {}
    }
  }

  /// The ask was answered: a rest ends where this was the look past it.
  pub(super) fn answered(&self, leave: Leave) {
    let mut state = self.state();
    let looked = state.choice == leave.choice
      && state.rest.as_ref().is_some_and(|rest| leave.look == Some(rest.again_at));
    if looked {
      state.rest = None;
      eprintln!("bmo-brain: asks are read again: the agent {} answers", state.agent());
    }
  }

  fn view(&self) -> Reviewer {
    let state = self.state();
    let resting = match &state.rest {
      _ if !state.on => None,
      _ if self.road.is_none() => Some("no-gateway".to_owned()),
      rest => rest.as_ref().map(|rest| rest.code.clone()),
    };
    Reviewer {
      on: state.on,
      agent: state.agent.clone(),
      resting,
    }
  }
}

impl Store {
  /// The seat and how it stands.
  pub fn reviewer(&self) -> Reviewer {
    self.seat.view()
  }

  /// Whether anything is reviewed: the seat is on and a gateway is configured.
  pub(crate) fn reviews(&self) -> bool {
    self.seat.road.is_some() && self.seat.state().on
  }

  /// How many asks of the reviewer's agent stand in line for the one out.
  pub fn asks_waiting(&self) -> usize {
    self.seat.pace.waiting()
  }

  /// The model the seat's agent is asked as for work behind a conversation, each ask waited for at most
  /// `patience`; none where nothing is reviewed.
  pub(crate) fn reviewing(&self, patience: Duration, purpose: Purpose) -> Result<Option<Model>, String> {
    let Some((road, _)) = &self.seat.road else {
      return Ok(None);
    };
    let agent = {
      let state = self.seat.state();
      if !state.on {
        return Ok(None);
      }
      state.agent().to_owned()
    };
    let (pace, most) = (self.seat.pace.clone(), self.rules.asks_an_hour);
    let http = classifier::client(patience)?;
    Ok(Some(Model::new(http, road.clone(), &agent, pace, purpose, most, patience)))
  }

  /// The seat read in, made first where none stands: on where the configuration names a `[classifier]` or the
  /// store holds no brain yet but the base the service makes itself, else off.
  pub async fn seat_reviewer(&self, classifier_named: bool) -> Held<()> {
    sqlx::query(
      "INSERT INTO reviewer (on_) SELECT $1 OR NOT EXISTS (SELECT 1 FROM brains WHERE (account_key, agent_key) <> ($2, $2)) \
       ON CONFLICT DO NOTHING",
    )
    .bind(classifier_named)
    .bind(BASE_KEY)
    .execute(&self.pool)
    .await?;
    self.load_reviewer().await
  }

  /// The seat read in, off where none was made, and the last hour's asks.
  pub async fn load_reviewer(&self) -> Held<()> {
    let row: Option<(bool, Option<String>)> =
      sqlx::query_as("SELECT on_, agent FROM reviewer").fetch_optional(&self.pool).await?;
    let (on, agent) = row.unwrap_or_default();
    self.seat.choose(on, agent);
    let at = now();
    let sent: Vec<(i64, String)> =
      sqlx::query_as("SELECT at, purpose FROM review_asks WHERE sent AND at > $1 ORDER BY at")
        .bind(at.saturating_sub(HOUR_MS))
        .fetch_all(&self.pool)
        .await?;
    self.seat.pace.counted(sent.into_iter().map(|(sent_at, purpose)| {
      let age = Duration::from_millis(u64::try_from(at.saturating_sub(sent_at)).unwrap_or(0));
      (age, Purpose::named(&purpose))
    }));
    Ok(())
  }

  /// The seat chosen anew, any rest ended.
  pub async fn set_reviewer(&self, choice: &ReviewerChoice) -> Held<Reviewer> {
    let agent = choice.agent.as_deref().map(str::trim);
    if let Some(agent) = agent
      && (agent.is_empty() || agent.chars().count() > NAME_MOST || agent.chars().any(char::is_control))
    {
      return Err(Fault::BadRequest(format!(
        "An agent's name is 1 to {NAME_MOST} characters with no control character."
      )));
    }
    sqlx::query(
      "INSERT INTO reviewer (on_, agent) VALUES ($1, $2) ON CONFLICT ((true)) DO UPDATE SET on_ = $1, agent = $2",
    )
    .bind(choice.on)
    .bind(agent)
    .execute(&self.pool)
    .await?;
    self.seat.choose(choice.on, agent.map(str::to_owned));
    Ok(self.reviewer())
  }
}
