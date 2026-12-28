//! The chat model the configuration names, asked over the gateway's chat route for an answer in JSON.

use std::collections::BTreeSet;
use std::time::Duration;

use bmo_brain_client::HttpClient;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::base::ClassifierConfig;
use crate::gateway;
use crate::store::vectors::says_the_model_is_unknown;

/// Why an ask came to no answer.
#[derive(Debug)]
pub(crate) enum AskFault {
  /// The gateway answered that it does not know the model the ask names.
  UnknownModel(String),
  Failed(String),
}

impl std::fmt::Display for AskFault {
  fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::UnknownModel(why) | Self::Failed(why) => out.write_str(why),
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

/// The model and the client that asks it.
#[derive(Debug)]
pub(crate) struct Model {
  http: HttpClient,
  pub(crate) config: ClassifierConfig,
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
  /// The model asked, each ask waited for at most `patience`.
  pub(crate) fn new(config: ClassifierConfig, patience: Duration) -> Result<Self, String> {
    let http = HttpClient::builder()
      .no_proxy()
      .timeout(patience)
      .build()
      .map_err(|why| format!("no HTTP client: {why}"))?;
    Ok(Self { http, config })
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
    let config = &self.config;
    let address = gateway::address(&config.address, "/v1/chat/completions");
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
      let ask = json!({
        "model": config.model,
        "messages": messages,
        "max_tokens": ceiling,
        "temperature": 0,
        "response_format": format,
        "chat_template_kwargs": { "enable_thinking": false },
      });
      let answer =
        gateway::post(&self.http, &address, config.unit_key.as_deref(), &config.key_file, None, &ask)
          .await?;
      let status = answer.status();
      if !status.is_success() {
        let said = answer.text().await.unwrap_or_default();
        let said = gateway::sentence(&said);
        let why = gateway::refusal(&address, status, said.as_deref());
        return Err(if status.as_u16() == 400 && said.as_deref().is_some_and(says_the_model_is_unknown) {
          AskFault::UnknownModel(why)
        } else {
          AskFault::Failed(why)
        });
      }
      body = answer
        .json()
        .await
        .map_err(|why| format!("{address}: the answer does not read: {why}"))?;
      if body["choices"][0]["finish_reason"] != "length" {
        break;
      }
    }
    if body["choices"][0]["finish_reason"] == "length" {
      return Err(AskFault::Failed("the answer was cut at its ceiling".to_owned()));
    }
    let content = body["choices"][0]["message"]["content"]
      .as_str()
      .ok_or_else(|| format!("{address}: the answer holds no message"))?;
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
