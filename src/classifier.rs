//! The reviewer's agent, asked over the gateway's chat route as the model `agent:<name>`, as background work.

use std::collections::BTreeSet;
use std::time::Duration;

use bmo_brain_client::HttpClient;
use reqwest::header::{HeaderMap, HeaderValue};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::base::ClassifierConfig;
use crate::gateway;

/// How many asks of one run stand at once.
pub(crate) const AT_ONCE: usize = 4;
/// The header telling the gateway that an ask is not urgent.
const BACKGROUND_HEADER: &str = "x-bmo-background";

/// Why an ask came to no answer.
#[derive(Debug)]
pub(crate) enum AskFault {
  /// The gateway refused the ask or was not reached, under the code of which.
  Refused { code: String, why: String },
  /// An answer came and is of no use.
  Failed(String),
}

impl std::fmt::Display for AskFault {
  fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Refused { why, .. } | Self::Failed(why) => out.write_str(why),
    }
  }
}

impl From<String> for AskFault {
  fn from(why: String) -> Self {
    Self::Failed(why)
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

/// The agent asked and the road to it.
#[derive(Clone, Debug)]
pub(crate) struct Model {
  http: HttpClient,
  road: ClassifierConfig,
  pub(crate) agent: String,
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
  pub(crate) fn new(http: HttpClient, road: ClassifierConfig, agent: &str) -> Self {
    Self {
      http,
      road,
      agent: agent.to_owned(),
    }
  }

  // The body posted to the chat route under the agent's name, and the answer's body.
  async fn send(&self, mut ask: Value) -> Result<Value, AskFault> {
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
      .map_err(|why| AskFault::Failed(format!("{address}: the answer does not read: {why}")))
  }

  /// One ask of the words under the system message, answered in words of at most `ceiling` tokens.
  pub(crate) async fn say(&self, system: &str, words: &str, ceiling: i64) -> Result<String, AskFault> {
    let body = self
      .send(json!({
        "messages": [{ "role": "system", "content": system }, { "role": "user", "content": words }],
        "max_tokens": ceiling,
      }))
      .await?;
    body["choices"][0]["message"]["content"]
      .as_str()
      .map(str::to_owned)
      .ok_or_else(|| AskFault::Failed("the answer holds no message".to_owned()))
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
      return Err(AskFault::Failed("the answer was cut at its ceiling".to_owned()));
    }
    let content = body["choices"][0]["message"]["content"]
      .as_str()
      .ok_or_else(|| AskFault::Failed("the answer holds no message".to_owned()))?;
    // Read as a value first, where a field a model wrote twice keeps its last instead of failing the answer.
    serde_json::from_str::<Value>(unfenced(content))
      .and_then(serde_json::from_value)
      .map_err(|why| AskFault::Failed(format!("the answer is not the JSON asked: {why}")))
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
