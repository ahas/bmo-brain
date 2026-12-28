//! A stand-in gateway answering the chat route: of the numbered rows of a question it picks those holding one
//! of its words, the last reading of a check answerable otherwise, and it can be held, or made to refuse a
//! question holding a word.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use bmo_brain::base::ClassifierConfig;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::task::JoinHandle;

#[derive(Clone)]
struct Gate {
  needed: Arc<Mutex<Vec<&'static str>>>,
  picked: Arc<Mutex<Option<Vec<&'static str>>>>,
  refused: Arc<Mutex<Option<&'static str>>>,
  /// Whether the model named is out of the stand-in's table.
  unknown: Arc<AtomicBool>,
  /// The ceiling under which an answer comes cut.
  room: Arc<AtomicI64>,
  /// Whether it names a row it was not asked of, where the ask's schema lets it.
  straying: Arc<AtomicBool>,
  open: watch::Sender<bool>,
  asked: Arc<AtomicUsize>,
}

async fn chat(State(gate): State<Gate>, Json(ask): Json<Value>) -> (StatusCode, Json<Value>) {
  gate.asked.fetch_add(1, Ordering::SeqCst);
  let mut open = gate.open.subscribe();
  open.wait_for(|open| *open).await.ok();
  let system = (ask["messages"][0]["role"] == "system")
    .then(|| ask["messages"][0]["content"].as_str().unwrap_or_default());
  let words = ask["messages"][usize::from(system.is_some())]["content"].as_str().unwrap_or_default();
  if gate.unknown.load(Ordering::SeqCst) {
    let said = format!("Invalid model name passed in model={}", ask["model"].as_str().unwrap_or_default());
    return (StatusCode::BAD_REQUEST, Json(json!({ "error": { "message": said } })));
  }
  if gate.refused.lock().unwrap().is_some_and(|word| words.contains(word)) {
    return (StatusCode::BAD_REQUEST, Json(json!({ "error": "refused" })));
  }
  let mut said = match system {
    Some(system) if system.contains("Sort every pair") && words.contains("garbled") => json!({}),
    Some(system) if system.contains("Sort every pair") => sorted(words),
    Some(system)
      if system.contains("situations those notes happen in")
        || system.contains("candidate situation frames") =>
    {
      json!({ "frames": [] })
    }
    Some(_) => tied(words),
    None => {
      let needed = gate.needed.lock().unwrap().clone();
      let last = words.contains("do the words above themselves show");
      match gate.picked.lock().unwrap().clone().filter(|_| last) {
        // Named in the order of the words, whatever order the rows are listed in.
        Some(picked) => {
          json!({ "needed": picked.iter().flat_map(|word| holding(words, &[word])).collect::<Vec<_>>() })
        }
        None => json!({ "needed": holding(words, &needed) }),
      }
    }
  };
  if gate.straying.load(Ordering::SeqCst)
    && let Some(needed) = said["needed"].as_array_mut()
  {
    needed.push(json!(99));
  }
  held_to(&mut said, &ask["response_format"]["json_schema"]["schema"]);
  let cut = ask["max_tokens"].as_i64().unwrap_or_default() < gate.room.load(Ordering::SeqCst);
  let finish = if cut { "length" } else { "stop" };
  (
    StatusCode::OK,
    Json(json!({ "choices": [{ "message": { "content": said.to_string() }, "finish_reason": finish }] })),
  )
}

/// The answer as a model held to the ask's schema writes it: each listed field's numbers among those it allows,
/// and no more than it takes. An ask with no schema leaves the answer as it is.
fn held_to(said: &mut Value, schema: &Value) {
  let Some(fields) = schema["properties"].as_object() else {
    return;
  };
  for (field, list) in fields {
    if let (Some(numbers), Some(allowed)) = (said[field].as_array_mut(), list["items"]["enum"].as_array()) {
      numbers.retain(|number| allowed.contains(number));
      numbers.truncate(list["maxItems"].as_u64().unwrap_or_default() as usize);
    }
  }
}

/// The numbers of the listed rows holding one of these words.
fn holding(question: &str, words: &[&str]) -> Vec<usize> {
  question
    .lines()
    .filter(|line| words.iter().any(|word| line.contains(word)))
    .filter_map(|line| line.split_once(". (").and_then(|(number, _)| number.parse().ok()))
    .collect()
}

/// Each pair sorted by its words: one saying `newer` is left open, one saying `another` apart, the rest the
/// same.
fn sorted(words: &str) -> Value {
  let lines: Vec<&str> = words.lines().collect();
  let (mut same, mut open) = (Vec::new(), Vec::new());
  for pair in lines.chunks(3) {
    let [number, first, second] = pair else {
      continue;
    };
    let number: usize = number.parse().unwrap();
    let says = |word: &str| first.contains(word) || second.contains(word);
    if says("newer") {
      open.push(number);
    } else if !says("another") {
      same.push(number);
    }
  }
  json!({ "same": same, "open": open })
}

/// Every memory offered tied to one matter, but one saying `nowhere` to none, and one saying `numbered` to the
/// first standing matter offered, named by its number without the mark.
fn tied(words: &str) -> Value {
  let standing = words
    .lines()
    .find_map(|line| line.strip_prefix('#')?.split_once(':').map(|(number, _)| number));
  let rows: Vec<Value> = words
    .lines()
    .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    .map(|row| {
      let said = row["memory"].as_str().unwrap_or_default();
      let matters = match standing {
        _ if said.contains("nowhere") => Vec::new(),
        Some(number) if said.contains("numbered") => vec![number],
        _ => vec!["m1"],
      };
      json!({ "id": row["id"], "matters": matters })
    })
    .collect();
  json!({ "new_matters": [{ "id": "m1", "text": "Fence painting" }], "rows": rows })
}

/// The stand-in answering on a port of its own until the guard goes.
pub struct Chat {
  gate: Gate,
  base: String,
  key_file: PathBuf,
  serving: JoinHandle<()>,
}

impl Chat {
  /// The stand-in picking the rows that hold one of these words.
  pub async fn needing(needed: &[&'static str]) -> Chat {
    static FILES: AtomicUsize = AtomicUsize::new(0);
    let key_file = std::env::temp_dir().join(format!(
      "bmo-brain-chat-key-{}-{}",
      std::process::id(),
      FILES.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&key_file, "stand-in-key\n").unwrap();
    let gate = Gate {
      needed: Arc::new(Mutex::new(needed.to_vec())),
      picked: Arc::default(),
      refused: Arc::default(),
      unknown: Arc::default(),
      room: Arc::default(),
      straying: Arc::default(),
      open: watch::Sender::new(true),
      asked: Arc::default(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = axum::Router::new().route("/v1/chat/completions", post(chat)).with_state(gate.clone());
    let serving = tokio::spawn(async move {
      axum::serve(listener, router).await.unwrap();
    });
    Chat {
      gate,
      base,
      key_file,
      serving,
    }
  }

  pub fn config(&self) -> ClassifierConfig {
    ClassifierConfig {
      address: self.base.clone(),
      key_file: self.key_file.clone(),
      keyed: Some(false),
      unit_key: None,
      model: "classifier".to_owned(),
      max_tokens: 400,
      concurrency: 4,
      unknown_model_pause_ms: 60_000,
      unknown_model_pause_most_ms: 3_600_000,
    }
  }

  /// The last reading of a check answered with the rows holding these words, in the words' order.
  pub fn picking(&self, words: &[&'static str]) {
    *self.gate.picked.lock().unwrap() = Some(words.to_vec());
  }

  /// Every answer to an ask of fewer tokens than this comes cut.
  pub fn cut_under(&self, tokens: i64) {
    self.gate.room.store(tokens, Ordering::SeqCst);
  }

  /// A row it was not asked of named beside the picks, wherever the ask's schema does not keep it out.
  pub fn stray(&self) {
    self.gate.straying.store(true, Ordering::SeqCst);
  }

  /// No question answered until `release`.
  pub fn hold(&self) {
    self.gate.open.send_replace(false);
  }

  pub fn release(&self) {
    self.gate.open.send_replace(true);
  }

  /// Every question holding this word refused.
  pub fn refuse(&self, word: &'static str) {
    *self.gate.refused.lock().unwrap() = Some(word);
  }

  /// Whether every question is answered as one naming a model the gateway does not hold.
  pub fn unknown_model(&self, unknown: bool) {
    self.gate.unknown.store(unknown, Ordering::SeqCst);
  }

  /// How many questions arrived.
  pub fn asked(&self) -> usize {
    self.gate.asked.load(Ordering::SeqCst)
  }
}

impl Drop for Chat {
  fn drop(&mut self) {
    self.serving.abort();
    let _ = std::fs::remove_file(&self.key_file);
  }
}
