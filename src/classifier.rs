//! The reviewer's agent, asked over the gateway's chat route as the model `agent:<name>`, as background work.

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use bmo_brain_client::HttpClient;
use reqwest::header::{HeaderMap, HeaderValue};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::{Mutex, MutexGuard};
use tokio::time::Instant;

use crate::base::ClassifierConfig;
use crate::gateway;

/// How many asks of one run stand in line at once.
pub(crate) const AT_ONCE: usize = 4;
/// The window the asks are counted over.
const HOUR: Duration = Duration::from_secs(60 * 60);
/// The header telling the gateway that an ask is not urgent.
const BACKGROUND_HEADER: &str = "x-bmo-background";

/// Why an ask came to no answer.
#[derive(Debug)]
pub(crate) enum AskFault {
  /// The gateway refused the ask or was not reached, under the code of which.
  Refused { code: String, why: String },
  /// No answer came in time.
  Failed(String),
  /// An answer came and is of no use.
  Unread(String),
  /// Not sent: the hour's asks are spent.
  Spent,
}

impl std::fmt::Display for AskFault {
  fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Refused { why, .. } | Self::Failed(why) | Self::Unread(why) => out.write_str(why),
      Self::Spent => out.write_str("the hour's asks are spent"),
    }
  }
}

impl From<AskFault> for String {
  fn from(fault: AskFault) -> Self {
    fault.to_string()
  }
}

/// The client the agent is asked by, each ask waited for at most `patience`.
pub(crate) fn client(patience: Duration) -> Result<HttpClient, String> {
  let background = HeaderMap::from_iter([(
    reqwest::header::HeaderName::from_static(BACKGROUND_HEADER),
    HeaderValue::from_static("1"),
  )]);
  HttpClient::builder()
    .no_proxy()
    .timeout(patience)
    .default_headers(background)
    .build()
    .map_err(|why| format!("no HTTP client: {why}"))
}

/// The one ask of the process at a time, and when each of the last hour's was sent.
#[derive(Debug, Default)]
pub(crate) struct Pace {
  slot: Mutex<()>,
  sent: std::sync::Mutex<VecDeque<Instant>>,
}

impl Pace {
  // The slot, the ask counted, once the hour has room for one of at most `most`; none where it has none and the
  // ask does not wait for it.
  async fn turn(&self, most: i64, waits: bool) -> Option<MutexGuard<'_, ()>> {
    let most = usize::try_from(most).unwrap_or(0).max(1);
    loop {
      let slot = self.slot.lock().await;
      let room_at = {
        let mut sent = self.sent.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        while sent.front().is_some_and(|at| now - *at >= HOUR) {
          sent.pop_front();
        }
        if sent.len() < most {
          sent.push_back(now);
          return Some(slot);
        }
        sent[sent.len() - most] + HOUR
      };
      if !waits {
        return None;
      }
      drop(slot);
      tokio::time::sleep_until(room_at).await;
    }
  }
}

/// The agent asked and the road to it.
#[derive(Clone, Debug)]
pub(crate) struct Model {
  http: HttpClient,
  road: ClassifierConfig,
  pub(crate) agent: String,
  pace: Arc<Pace>,
  /// The asks an hour takes, and whether one past them waits for room.
  most: i64,
  waits: bool,
  /// How long one ask sent is waited for.
  patience: Duration,
}

// The code of a gateway's refusal where it names one in words, `refused` otherwise.
fn refusal_code(body: &str) -> String {
  let read: Value = serde_json::from_str(body).unwrap_or_default();
  read["error"]["code"]
    .as_str()
    .filter(|code| code.starts_with(|first: char| first.is_ascii_lowercase()))
    .unwrap_or("refused")
    .to_owned()
}

/// How many times its ceiling a cut answer is given when it is asked once more.
const WIDER: i64 = 4;

/// An answer's JSON, out of a code fence where it stands in one.
fn unfenced(content: &str) -> &str {
  let content = content.trim();
  match (content.find('{'), content.rfind('}')) {
    (Some(start), Some(end)) if start < end => &content[start..=end],
    _ => content,
  }
}

impl Model {
  /// Asking at most `most` times an hour of `pace`, an ask past them waiting for room.
  pub(crate) fn new(
    http: HttpClient,
    road: ClassifierConfig,
    agent: &str,
    pace: Arc<Pace>,
    most: i64,
    patience: Duration,
  ) -> Self {
    Self {
      http,
      road,
      agent: agent.to_owned(),
      pace,
      most,
      waits: true,
      patience,
    }
  }

  /// The same, an ask past the hour's given up.
  pub(crate) fn unwaiting(mut self) -> Self {
    self.waits = false;
    self
  }

  /// The same, each ask sent waited for at most `patience`.
  pub(crate) fn within(mut self, patience: Duration) -> Self {
    self.patience = patience;
    self
  }

  // The body posted once the process's slot and the hour's room are had, which the patience does not count.
  async fn send(&self, ask: Value) -> Result<Value, AskFault> {
    let _slot = self.pace.turn(self.most, self.waits).await.ok_or(AskFault::Spent)?;
    tokio::time::timeout(self.patience, self.posted(ask))
      .await
      .map_err(|_| AskFault::Failed("no answer in time".to_owned()))?
  }

  // The body posted to the chat route under the agent's name, and the answer's body.
  async fn posted(&self, mut ask: Value) -> Result<Value, AskFault> {
    let road = &self.road;
    let address = gateway::address(&road.address, "/v1/chat/completions");
    ask["model"] = format!("agent:{}", self.agent).into();
    ask["chat_template_kwargs"] = json!({ "enable_thinking": false });
    let unreached = |why| AskFault::Refused {
      code: "unreachable".to_owned(),
      why,
    };
    let answer = gateway::post(&self.http, &address, road.unit_key.as_deref(), &road.key_file, None, &ask)
      .await
      .map_err(unreached)?;
    let status = answer.status();
    if !status.is_success() {
      let body = answer.text().await.unwrap_or_default();
      return Err(AskFault::Refused {
        code: refusal_code(&body),
        why: gateway::refusal(&address, status, gateway::sentence(&body).as_deref()),
      });
    }
    answer
      .json()
      .await
      .map_err(|why| AskFault::Unread(format!("{address}: the answer does not read: {why}")))
  }

  /// One ask of the words, under the system message where one is given, the answer held to `schema` where one is
  /// given and to any JSON object otherwise. The answer is at most `ceiling` tokens; one cut there is asked once
  /// more with four times the room.
  pub(crate) async fn ask<T: DeserializeOwned>(
    &self,
    system: Option<&str>,
    words: &str,
    ceiling: i64,
    schema: Option<&Value>,
  ) -> Result<T, AskFault> {
    let system = system.map(|content| json!({ "role": "system", "content": content }));
    let messages: Vec<Value> =
      system.into_iter().chain([json!({ "role": "user", "content": words })]).collect();
    let format = match schema {
      Some(schema) => json!({
        "type": "json_schema",
        "json_schema": { "name": "answer", "strict": true, "schema": schema },
      }),
      None => json!({ "type": "json_object" }),
    };
    let mut body = Value::Null;
    for ceiling in [ceiling, ceiling.saturating_mul(WIDER)] {
      body = self
        .send(json!({
          "messages": messages,
          "max_tokens": ceiling,
          "temperature": 0,
          "response_format": format,
        }))
        .await?;
      if body["choices"][0]["finish_reason"] != "length" {
        break;
      }
    }
    if body["choices"][0]["finish_reason"] == "length" {
      return Err(AskFault::Unread("the answer was cut at its ceiling".to_owned()));
    }
    let content = body["choices"][0]["message"]["content"]
      .as_str()
      .ok_or_else(|| AskFault::Unread("the answer holds no message".to_owned()))?;
    // Read as a value first, where a field a model wrote twice keeps its last instead of failing the answer.
    serde_json::from_str::<Value>(unfenced(content))
      .and_then(serde_json::from_value)
      .map_err(|why| AskFault::Unread(format!("the answer is not the JSON asked: {why}")))
  }
}

/// The schema of an answer holding under each of these fields a list of at most `most` of the `allowed` numbers,
/// which leaves a model no place to write anything else.
pub(crate) fn numbers_schema(
  fields: &[&str],
  allowed: impl IntoIterator<Item = i64>,
  most: usize,
) -> Value {
  let allowed: Vec<i64> = allowed.into_iter().collect();
  let list = json!({ "type": "array", "items": { "type": "integer", "enum": allowed }, "maxItems": most });
  let properties: serde_json::Map<String, Value> =
    fields.iter().map(|field| ((*field).to_owned(), list.clone())).collect();
  json!({ "type": "object", "properties": properties, "required": fields, "additionalProperties": false })
}

/// The numbers a listed answer names, of items numbered below `count`, each given as a number or its digits.
/// None where any of them is something else, so a mistaken answer is not read as naming nothing.
pub(crate) fn numbers(listed: &[Value], count: usize) -> Option<BTreeSet<usize>> {
  listed.iter().map(|one| number(one, count)).collect()
}

/// One number of a listed answer, below `count`, given as a number or its digits.
pub(crate) fn number(one: &Value, count: usize) -> Option<usize> {
  let number = one.as_u64().or_else(|| one.as_str()?.trim().parse().ok())?;
  usize::try_from(number).ok().filter(|number| *number < count)
}
