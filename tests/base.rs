//! The base and its candidates (docs/design.md, 「The base」 and 「Raising a memory to the base」;
//! docs/boundary-api.md, 「Raising candidates」 and 「Declaring the chain's kinds」): a source brain sifted, each
//! memory left judged by a stand-in classifier, the candidates written as pending rows of the base once and only
//! once with the words they were judged with, a dry run writing nothing, and the chain's kinds as the deployment
//! declares them.

use std::sync::{Arc, Mutex};

use crate::support;

use axum::Json;
use axum::routing::post;
use bmo_brain::base::{ClassifierConfig, Run, pass, raise};
use bmo_brain::chain::{GLOBAL, ORGANISATION, declaration};
use bmo_brain::store::Store;
use bmo_brain::store::base::{BASE_KEY, PassOver};
use bmo_brain_client::{
  BaseStopped, BrainClient, BrainKind, BrainsQuery, Declaration, DeclaredMemory, Labels, MemoriesQuery,
  Memory, MemoryMerge, MemoryMove, MemoryStatus, MemoryVersion, NewBrain, NewMemory, NewNode, NodeLinking,
  Relation, ReviewerChoice, Standing, SubjectKey,
};
use serde_json::{Value, json};
use support::{Served, subject};

fn tip(kind: &str, text: &str, subjects: Vec<SubjectKey>) -> NewMemory {
  NewMemory {
    kind: kind.to_owned(),
    text: text.to_owned(),
    subjects,
    actor_name: "writer-a".to_owned(),
    ..NewMemory::default()
  }
}

/// The words each ask carried, in the order the stand-in heard them.
type Asked = Arc<Mutex<Vec<String>>>;

/// A classifier standing in for the gateway: of each numbered memory, no where it names the made-up company,
/// neither where it says "unsure", no entry where it says "overlooked", else yes where it holds "anyone" and no
/// otherwise; a refusal where any says "down". It takes the gateway's key alone, so the
/// brain's own is refused and the file's asked under after it.
async fn classifier(folder: &std::path::Path) -> (ClassifierConfig, Asked, tokio::task::JoinHandle<()>) {
  let asked = Asked::default();
  let heard = asked.clone();
  let app = axum::Router::new().route(
    "/v1/chat/completions",
    post(move |headers: axum::http::HeaderMap, Json(ask): Json<Value>| async move {
      if headers.get("authorization").and_then(|value| value.to_str().ok())
        != Some("Bearer the-gateway-key")
      {
        return Err((axum::http::StatusCode::UNAUTHORIZED, Json(Value::Null)));
      }

      let words = ask["messages"][1]["content"].as_str().unwrap_or("").to_owned();
      heard.lock().unwrap().push(words.clone());
      if words.contains("down") {
        let refusal = json!({ "error": { "message": "the model is loading" } });
        return Err((axum::http::StatusCode::SERVICE_UNAVAILABLE, Json(refusal)));
      }
      let answers: Vec<Value> = words
        .split("\n\n")
        .filter(|memory| !memory.contains("overlooked"))
        .map(|memory| {
          let number: i64 = memory.split_once('.').unwrap().0.parse().unwrap();
          let (answer, reason) = if memory.contains("Acme Widgets") {
            ("no", "It names a company.")
          } else if memory.contains("unsure") {
            ("perhaps", "")
          } else if memory.contains("anyone") {
            ("yes", "it holds for anyone.")
          } else {
            ("no", "It is bound.")
          };
          json!({ "number": number, "answer": answer, "reason": reason })
        })
        .collect();
      let said = json!({ "answers": answers }).to_string();
      Ok(Json(json!({ "choices": [{ "message": { "content": said } }] })))
    }),
  );
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = format!("http://{}", listener.local_addr().unwrap());
  let serving = tokio::spawn(async move {
    axum::serve(listener, app).await.unwrap();
  });
  let key_file = folder.join("gateway.key");
  std::fs::write(&key_file, "the-gateway-key\n").unwrap();
  let config = ClassifierConfig {
    address,
    key_file,
    keyed: Some(true),
    unit_key: Some("the-brain-key".to_owned()),
    ..Default::default()
  };
  (config, asked, serving)
}

/// A stand-in classifier and the folder its key stands in, both gone with the guard.
struct Judge {
  config: ClassifierConfig,
  asked: Asked,
  folder: std::path::PathBuf,
  serving: tokio::task::JoinHandle<()>,
}

impl Judge {
  async fn new(name: &str) -> Judge {
    let folder = std::env::temp_dir().join(format!("bmo-brain-base-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (config, asked, serving) = classifier(&folder).await;
    Judge {
      config,
      asked,
      folder,
      serving,
    }
  }
}

impl Drop for Judge {
  fn drop(&mut self) {
    self.serving.abort();
    let _ = std::fs::remove_dir_all(&self.folder);
  }
}

/// The served store asking the reviewer through this stand-in, its seat on.
async fn reviewing(served: &Served, config: &ClassifierConfig) -> Store {
  let store = served.store.clone().classifying(Some(config.clone()));
  store
    .set_reviewer(&ReviewerChoice {
      on: true,
      agent: None,
    })
    .await
    .unwrap();
  store
}

async fn agent_brain(client: &BrainClient, agent: &str) -> i64 {
  let brain = NewBrain {
    account_key: "account-a".to_owned(),
    agent_key: agent.to_owned(),
    ..NewBrain::default()
  };
  client.brain_add(&brain).await.unwrap().id
}

fn all_of(from: i64) -> Run {
  Run {
    from,
    pass_over: PassOver::default(),
    limit: None,
    dry_run: false,
  }
}

fn labelled(text: &str, label: &str, value: &str) -> NewMemory {
  NewMemory {
    labels: Labels::from([(label.to_owned(), value.to_owned())]),
    ..tip("tip", text, vec![])
  }
}

async fn moved(client: &BrainClient, brain: i64, id: i64, status: MemoryStatus, reason: Option<&str>) {
  let body = MemoryMove {
    status,
    at: None,
    actor_name: "writer-a".to_owned(),
    reason: reason.map(str::to_owned),
    text: None,
    standing: Some(Standing::Head),
  };
  client.memory_move(brain, id, &body).await.unwrap();
}

async fn tied(client: &BrainClient, brain: i64, memory: i64, kind: &str, text: &str, relation: Relation) {
  let node = NewNode {
    kind: kind.to_owned(),
    text: text.to_owned(),
    phrasings: vec![],
    actor_name: "writer-a".to_owned(),
    standing: None,
  };
  let node = client.node_add(brain, &node).await.unwrap().id;
  let linking = NodeLinking {
    node_id: node,
    relation,
    standing: None,
  };
  client.node_link(brain, memory, &linking).await.unwrap();
}

#[tokio::test]
async fn what_is_bound_to_its_writer_or_already_answered_is_no_candidate() {
  let served = Served::new().await;
  let client = &served.client;
  let source = agent_brain(client, "agent-a").await;
  let other = agent_brain(client, "agent-b").await;
  let judge = Judge::new("bound").await;
  served.store.base_made().await.unwrap();
  served.store.base_made().await.unwrap();
  let bases = BrainsQuery {
    kind: Some(BrainKind::Org),
    ..BrainsQuery::default()
  };
  assert_eq!(client.brains(&bases).await.unwrap().items.len(), 1);

  client.memory_add(other, &tip("tip", "Said twice; anyone may.", vec![])).await.unwrap();
  let came = raise(&reviewing(&served, &judge.config).await, &all_of(other)).await.unwrap();
  assert_eq!(came.written, 1);

  let held = Declaration {
    prompts: vec![],
    held_by: "holder-a".to_owned(),
    memories: vec![DeclaredMemory {
      key: "line".to_owned(),
      kind: "tip".to_owned(),
      text: "A holder's line; anyone may.".to_owned(),
      ..DeclaredMemory::default()
    }],
    within: None,
  };
  client.declare(&held).await.unwrap();
  for memory in [
    labelled("A room by label; anyone may.", "room", "7"),
    labelled("A chat by label; anyone may.", "chat_id", "7"),
    labelled("A room's file; anyone may.", "path", "rooms/7/notes.md"),
    labelled("A chat's scope; anyone may.", "scope", "[chat:7]"),
    labelled("The owner's word; anyone may.", "source", "owner"),
    labelled("What someone told; anyone may.", "source", "told"),
    tip("tip", "Said twice; anyone may.", vec![]),
  ] {
    client.memory_add(source, &memory).await.unwrap();
  }
  for kind in [
    "repository",
    "project",
    "item",
    "host",
    "machine",
    "space",
    "unit",
    "org",
    "organization",
    "agent",
  ] {
    let text = format!("About one {kind}; anyone may.");
    client.memory_add(source, &tip("tip", &text, vec![subject(kind, "a")])).await.unwrap();
  }
  // A merge that gives no labels keeps the person's words it was made of.
  let told = client
    .memory_add(source, &labelled("Told once; anyone may.", "source", "told"))
    .await
    .unwrap();
  let beside = client.memory_add(source, &tip("tip", "Beside it; anyone may.", vec![])).await.unwrap();
  let merge = MemoryMerge {
    memory_ids: vec![told.id, beside.id],
    kind: "tip".to_owned(),
    text: "Both as one; anyone may.".to_owned(),
    actor_name: "writer-a".to_owned(),
    ..MemoryMerge::default()
  };
  client.memory_merge(source, &merge).await.unwrap();
  judge.asked.lock().unwrap().clear();

  let came = raise(&reviewing(&served, &judge.config).await, &all_of(source)).await.unwrap();

  let sifted = &came.sifted;
  assert_eq!((sifted.considered, sifted.bound, sifted.by_type, sifted.raised), (19, 8, 10, 1));
  assert!(judge.asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_memory_kept_in_its_source_is_not_raised_again_after_a_version_or_a_merge() {
  let served = Served::new().await;
  let client = &served.client;
  let source = agent_brain(client, "agent-a").await;
  let judge = Judge::new("kept").await;
  let kept = client.memory_add(source, &tip("tip", "Kept; anyone may.", vec![])).await.unwrap();
  raise(&reviewing(&served, &judge.config).await, &all_of(source)).await.unwrap();
  let base = served.store.base_id().await.unwrap().unwrap();
  let candidate = client.memories(base, &MemoriesQuery::default()).await.unwrap().items[0].id;
  moved(client, base, candidate, MemoryStatus::Invalidated, Some("kept-in-source")).await;

  let version = MemoryVersion {
    text: Some("Kept and reworded; anyone may.".to_owned()),
    actor_name: "writer-a".to_owned(),
    ..MemoryVersion::default()
  };
  let version = client.memory_version(source, kept.id, &version).await.unwrap();
  let came = raise(&reviewing(&served, &judge.config).await, &all_of(source)).await.unwrap();
  assert_eq!((came.sifted.raised, came.written), (1, 0));

  let other = client.memory_add(source, &tip("fact", "A fact beside it.", vec![])).await.unwrap();
  let merge = MemoryMerge {
    memory_ids: vec![version.id, other.id],
    kind: "tip".to_owned(),
    text: "Kept and merged; anyone may.".to_owned(),
    actor_name: "writer-a".to_owned(),
    ..MemoryMerge::default()
  };
  client.memory_merge(source, &merge).await.unwrap();
  let came = raise(&reviewing(&served, &judge.config).await, &all_of(source)).await.unwrap();
  assert_eq!((came.sifted.raised, came.written), (1, 0));
}

#[tokio::test]
async fn a_verdict_is_kept_so_limited_runs_reach_later_memories() {
  let served = Served::new().await;
  let client = &served.client;
  let source = agent_brain(client, "agent-a").await;
  let judge = Judge::new("verdicts").await;
  for text in ["First, unsure.", "Second, bound.", "Third; anyone may."] {
    client.memory_add(source, &tip("tip", text, vec![])).await.unwrap();
  }
  let one = Run {
    limit: Some(1),
    ..all_of(source)
  };
  let mut written = 0;
  for _ in 0..4 {
    written += raise(&reviewing(&served, &judge.config).await, &one).await.unwrap().written;
  }

  let asked = judge.asked.lock().unwrap().clone();
  let order: Vec<&str> =
    asked.iter().map(|words| words.split("Memory: ").nth(1).unwrap_or_default()).collect();
  assert_eq!(order, vec!["First, unsure.", "Second, bound.", "Third; anyone may.", "First, unsure."]);
  assert_eq!(written, 1);
}

#[tokio::test]
async fn a_candidate_is_judged_and_carried_with_the_words_that_call_it_to_mind() {
  let served = Served::new().await;
  let client = &served.client;
  let source = agent_brain(client, "agent-a").await;
  let judge = Judge::new("ties").await;
  let fits = client
    .memory_add(source, &tip("tip", "Read the log first; anyone may.", vec![]))
    .await
    .unwrap();
  tied(client, source, fits.id, "situation", "a suite fails", Relation::Calls).await;
  tied(client, source, fits.id, "situation", "the suite passes again", Relation::Ends).await;
  let named = client
    .memory_add(source, &tip("tip", "Ask before sending; anyone may.", vec![]))
    .await
    .unwrap();
  tied(client, source, named.id, "matter", "Acme Widgets invoices", Relation::Calls).await;

  let came = raise(&reviewing(&served, &judge.config).await, &all_of(source)).await.unwrap();

  assert_eq!((came.fits, came.does_not_fit, came.written), (1, 1, 1));
  assert!(!judge.asked.lock().unwrap().iter().any(|words| words.contains("passes again")));
  let base = served.store.base_id().await.unwrap().unwrap();
  let candidate = came.candidates[0].1.unwrap();
  let called = |situation: &str| MemoriesQuery {
    situation: Some(situation.to_owned()),
    status: Some("active".to_owned()),
    ..MemoriesQuery::default()
  };
  let ids = |memories: Vec<Memory>| memories.into_iter().map(|memory| memory.id).collect::<Vec<_>>();
  assert!(client.memories(base, &called("suite fails")).await.unwrap().items.is_empty());
  moved(client, base, candidate, MemoryStatus::Active, None).await;
  assert_eq!(ids(client.memories(base, &called("suite fails")).await.unwrap().items), vec![candidate]);
  assert!(client.memories(base, &called("passes again")).await.unwrap().items.is_empty());
}

#[tokio::test]
async fn a_source_is_sifted_by_subject_judged_and_raised_as_pending_rows_of_the_base_once() {
  let served = Served::new().await;
  let client = &served.client;
  let source = client
    .brain_add(&NewBrain {
      account_key: "account-a".to_owned(),
      agent_key: "agent-a".to_owned(),
      ..NewBrain::default()
    })
    .await
    .unwrap()
    .id;
  let fits = client
    .memory_add(
      source,
      &NewMemory {
        ..tip(
          "tip",
          "Run the formatter before the linter; it fits anyone.",
          vec![subject("tool", "formatter")],
        )
      },
    )
    .await
    .unwrap();
  for memory in [
    tip(
      "check",
      "Look at the suite's log of repo-a; anyone may.",
      vec![subject("repository", "repo-a")],
    ),
    tip("tip", "Ask the member first; anyone may.", vec![subject("person", "1")]),
    tip("tip", "The room's own way; anyone may.", vec![subject("room", "7")]),
    tip("knowledge", "The own unit's port; anyone may.", vec![subject("tool", "Own-Console")]),
    tip("tip", "Restart the service on host-a.", vec![]),
    tip("fact", "The suite passed; anyone may read it.", vec![]),
  ] {
    client.memory_add(source, &memory).await.unwrap();
  }
  let folder = std::env::temp_dir().join(format!("bmo-brain-base-{}", std::process::id()));
  std::fs::create_dir_all(&folder).unwrap();
  let (config, _, gateway) = classifier(&folder).await;
  let run = |dry_run: bool| Run {
    from: source,
    pass_over: PassOver {
      types: vec!["repository".to_owned()],
      key_prefixes: vec!["own-".to_owned()],
    },
    limit: None,
    dry_run,
  };

  // With no classifier nothing is judged.
  let unjudged = raise(&served.store, &run(true)).await.unwrap();
  assert_eq!((unjudged.judged, unjudged.unjudged), (0, 2));

  let dry = raise(&reviewing(&served, &config).await, &run(true)).await.unwrap();
  let sifted = &dry.sifted;
  assert_eq!(
    (sifted.considered, sifted.person_or_room, sifted.by_type, sifted.by_key, sifted.raised),
    (6, 2, 1, 1, 0)
  );
  assert_eq!((dry.judged, dry.fits, dry.does_not_fit, dry.unjudged, dry.written), (2, 1, 1, 0, 0));
  assert_eq!(dry.candidates, vec![(fits.id, None)]);
  let bases = BrainsQuery {
    kind: Some(BrainKind::Org),
    account_key: Some(BASE_KEY.to_owned()),
    agent_key: Some(BASE_KEY.to_owned()),
    ..BrainsQuery::default()
  };
  assert!(client.brains(&bases).await.unwrap().items.is_empty(), "a dry run makes no base");

  let came = raise(&reviewing(&served, &config).await, &run(false)).await.unwrap();
  assert_eq!(came.written, 1);
  let base = client.brains(&bases).await.unwrap().items[0].clone();
  assert_eq!((base.kind, base.name.as_str()), (BrainKind::Org, "base"));
  let candidates = client
    .memories(
      base.id,
      &MemoriesQuery {
        status: Some("pending".to_owned()),
        ..MemoriesQuery::default()
      },
    )
    .await
    .unwrap()
    .items;
  assert_eq!(candidates.len(), 1);
  let candidate = &candidates[0];
  assert_eq!(
    (candidate.status, candidate.kind.as_str(), candidate.text.as_str()),
    (MemoryStatus::Pending, "tip", fits.text.as_str())
  );
  assert_eq!((candidate.locked, candidate.internal_only, candidate.shared), (false, false, false));
  assert_eq!(candidate.labels["sourceBrainId"], source.to_string());
  assert_eq!(candidate.labels["sourceMemoryId"], fits.id.to_string());
  assert_eq!(candidate.labels["candidateModel"], "reviewer");
  assert_eq!(candidate.labels["candidateReason"], "it holds for anyone.");
  assert_eq!(candidate.subjects.iter().map(|s| s.kind.as_str()).collect::<Vec<_>>(), vec!["tool"]);
  assert_eq!(client.memory(source, fits.id).await.unwrap().status, MemoryStatus::Active);

  // A memory already raised is passed over, whatever became of its candidate.
  let again = raise(&reviewing(&served, &config).await, &run(false)).await.unwrap();
  assert_eq!((again.sifted.raised, again.written), (1, 0));

  assert_eq!((again.sifted.refused, again.judged), (1, 0));
  gateway.abort();
  let _ = std::fs::remove_dir_all(&folder);
}

#[tokio::test]
async fn a_classifier_that_keeps_refusing_is_asked_three_times_and_leaves_no_verdict() {
  let served = Served::new().await;
  let source = agent_brain(&served.client, "agent-a").await;
  let judge = Judge::new("refusing").await;
  // Three questions of them, and more.
  for number in 0..35 {
    let memory = tip("tip", &format!("Lesson {number} while down; anyone may."), vec![]);
    served.client.memory_add(source, &memory).await.unwrap();
  }

  let came = raise(&reviewing(&served, &judge.config).await, &all_of(source)).await.unwrap();

  assert_eq!((came.judged, came.unjudged, came.failures.len()), (0, 35, 3));
  assert!(came.unanswered.unwrap().ends_with("the model is loading"));
  let again = raise(&served.store, &all_of(source)).await.unwrap();
  assert_eq!((again.sifted.refused, again.sifted.unread, again.unjudged), (0, 0, 35));
}

#[tokio::test]
async fn a_pass_raises_every_agent_s_lessons_up_to_fifty_waiting_and_goes_on_after_a_decision() {
  let served = Served::new().await;
  let client = &served.client;
  let judge = Judge::new("full").await;
  let store = reviewing(&served, &judge.config).await;
  let sources = [agent_brain(client, "agent-a").await, agent_brain(client, "agent-b").await];
  for source in sources {
    for number in 0..30 {
      let memory = tip("tip", &format!("Lesson {number} of {source}; anyone may."), vec![]);
      client.memory_add(source, &memory).await.unwrap();
    }
  }

  pass(&store).await;

  let review = client.base_review().await.unwrap();
  assert_eq!((review.candidates, review.waiting, review.stopped), (50, 10, Some(BaseStopped::Full)));
  assert!(review.ended_at.is_some() && !review.running);
  let base = store.base_id().await.unwrap().unwrap();
  let all = MemoriesQuery {
    status: Some("pending".to_owned()),
    limit: Some(100),
    ..MemoriesQuery::default()
  };
  let raised = client.memories(base, &all).await.unwrap().items;
  for source in sources {
    let from = source.to_string();
    assert!(raised.iter().any(|memory| memory.labels.get("sourceBrainId") == Some(&from)));
  }
  judge.asked.lock().unwrap().clear();
  pass(&store).await;
  assert!(judge.asked.lock().unwrap().is_empty());

  moved(client, base, raised[0].id, MemoryStatus::Invalidated, Some("kept-in-source")).await;
  pass(&store).await;

  let review = client.base_review().await.unwrap();
  assert_eq!((review.candidates, review.waiting), (50, 9));
  assert_eq!(judge.asked.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_review_says_why_no_candidate_comes() {
  let served = Served::new().await;
  let client = &served.client;
  let judge = Judge::new("review").await;
  let store = reviewing(&served, &judge.config).await;
  let first = agent_brain(client, "agent-a").await;
  client.memory_add(first, &tip("tip", "First while down.", vec![])).await.unwrap();

  pass(&served.store).await;

  let review = client.base_review().await.unwrap();
  assert_eq!(
    (review.stopped, review.waiting, review.candidates),
    (Some(BaseStopped::NoClassifier), 1, 0)
  );
  assert_eq!(review.error, None);

  pass(&store).await;

  let review = client.base_review().await.unwrap();
  assert_eq!((review.stopped, review.waiting), (Some(BaseStopped::NoAnswer), 1));
  assert!(review.error.unwrap().ends_with("the model is loading"));

  // Brains' memories are asked together.
  for agent in ["agent-b", "agent-c", "agent-d"] {
    let brain = agent_brain(client, agent).await;
    let memory = tip("tip", &format!("Of {agent} while down."), vec![]);
    client.memory_add(brain, &memory).await.unwrap();
  }
  judge.asked.lock().unwrap().clear();
  pass(&store).await;
  let review = client.base_review().await.unwrap();
  assert_eq!((review.stopped, review.waiting), (Some(BaseStopped::NoAnswer), 4));
  assert_eq!(judge.asked.lock().unwrap().len(), 1);
}

#[test]
fn the_chain_kinds_are_narrowing_flags_read_by_default_at_the_platform_and_units() {
  for key in [GLOBAL, ORGANISATION] {
    let declared = declaration(key, "What it says.");
    assert_eq!(declared["key"], key);
    assert_eq!(declared["declaredBy"], "brain");
    assert_eq!(
      (declared["shape"].as_str(), declared["mode"].as_str()),
      (Some("flag"), Some("narrowing"))
    );
    assert_eq!(declared["default"], json!(true));
    assert_eq!(declared["levels"], json!(["platform", "unit"]));
    assert_eq!(declared["unitPermission"], "manage");
  }
}

#[test]
fn a_keyed_gateway_setting_reads_the_brain_s_key_from_the_data_root() {
  let root = &std::env::temp_dir().join(format!("bmo-brain-keyed-{}", std::process::id()));
  std::fs::create_dir_all(root.join("env/identity")).unwrap();
  std::fs::write(root.join("env/identity/brain.token"), "key-brain\n").unwrap();
  let file = root.join("brain.toml");
  let written = format!(
    "listen = \"127.0.0.1:0\"\ntoken = \"t\"\ndatabase = \"d\"\ndata_root = {root:?}\n\
     [embedding]\naddress = \"http://127.0.0.1:1\"\nkey_file = \"k\"\n\
     [reranker]\naddress = \"http://127.0.0.1:1\"\nkey_file = \"k\"\nkeyed = true\n\
     [classifier]\naddress = \"http://127.0.0.1:1\"\nkey_file = \"k\"\nmodel = \"m\"\nkeyed = true\n"
  );
  std::fs::write(&file, written).unwrap();

  let config = bmo_brain::config::Config::read(&file).unwrap();

  assert_eq!(config.classifier.unwrap().unit_key.as_deref(), Some("key-brain"));
  assert_eq!(config.reranker.unwrap().unit_key.as_deref(), Some("key-brain"));
  assert_eq!(config.embedding.unwrap().unit_key, None, "a setting not keyed holds no key");
  std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_rules_table_naming_an_unknown_setting_is_refused_by_that_name() {
  let file = std::env::temp_dir().join(format!("bmo-brain-rules-{}.toml", std::process::id()));
  let read = |rules: &str| {
    let written = format!("listen = \"127.0.0.1:0\"\ntoken = \"t\"\ndatabase = \"d\"\n{rules}");
    std::fs::write(&file, written).unwrap();
    bmo_brain::config::Config::read(&file)
  };
  let weights = "[rules.score_reranked]\nconstant = 0.0\ncosine = 0.0\nrerank = 0.0\nspeaker = 0.0\n\
                 other_room = 0.0\nrepository = 0.0\nother_repository = 0.0\nimportance = 0.0\nage = 0.0\n\
                 needed = 0.0\npassed = 0.0\n";

  assert_eq!(read("[rules]\nrank_rows = 7\n").unwrap().rules.rank_rows, 7);
  let refused = read("[rules]\nrank_row = 7\n").unwrap_err();
  assert!(refused.contains("unknown field `rank_row`"), "{refused}");
  assert!(read(weights).is_ok());
  let refused = read(&format!("{weights}cosin = 0.0\n")).unwrap_err();
  assert!(refused.contains("unknown field `cosin`"), "{refused}");
  std::fs::remove_file(file).unwrap();
}

#[test]
fn a_setting_written_before_keyed_takes_the_brain_s_key_at_the_platforms_gateway_alone() {
  let root = &std::env::temp_dir().join(format!("bmo-brain-unsaid-keyed-{}", std::process::id()));
  std::fs::create_dir_all(root.join("env/identity")).unwrap();
  std::fs::write(root.join("env/identity/brain.token"), "key-brain\n").unwrap();
  let file = root.join("brain.toml");
  let platform = root.join("env/llm-gateway.key");
  let written = |classifier: &str| {
    format!(
      "listen = \"127.0.0.1:0\"\ntoken = \"t\"\ndatabase = \"d\"\ndata_root = {root:?}\n\
       [embedding]\naddress = \"http://127.0.0.1:1\"\nkey_file = {platform:?}\n\
       [classifier]\naddress = \"http://127.0.0.1:1\"\nmodel = \"m\"\n{classifier}"
    )
  };
  let read = |classifier: &str| {
    std::fs::write(&file, written(classifier)).unwrap();
    bmo_brain::config::Config::read(&file).unwrap()
  };

  let config = read("key_file = \"elsewhere.key\"\n");

  assert_eq!(config.embedding.unwrap().unit_key.as_deref(), Some("key-brain"));
  assert_eq!(
    config.classifier.unwrap().unit_key,
    None,
    "another gateway's key file takes no key of the brain"
  );

  let said_not = read(&format!("key_file = {platform:?}\nkeyed = false\n"));

  assert_eq!(said_not.classifier.unwrap().unit_key, None, "a setting that says no holds no key");
  std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_classifier_written_before_the_reviewer_is_read_and_the_embedding_s_road_stands_where_none_is() {
  let file = std::env::temp_dir().join(format!("bmo-brain-road-{}.toml", std::process::id()));
  let read = |tables: &str| {
    let written = format!(
      "listen = \"127.0.0.1:0\"\ntoken = \"t\"\ndatabase = \"d\"\n\
       [embedding]\naddress = \"http://127.0.0.1:1\"\nkey_file = \"embedding.key\"\n{tables}"
    );
    std::fs::write(&file, written).unwrap();
    bmo_brain::config::Config::read(&file).unwrap()
  };

  let old = read(
    "[classifier]\naddress = \"http://127.0.0.1:2\"\nkey_file = \"k\"\nmodel = \"m\"\nmax_tokens = 9\n\
     concurrency = 2\nunknown_model_pause_ms = 1\nunknown_model_pause_most_ms = 2\n",
  );
  assert_eq!(old.review_road().unwrap().address, "http://127.0.0.1:2");

  let road = read("").review_road().unwrap();
  assert_eq!(
    (road.address.as_str(), road.key_file.to_str()),
    ("http://127.0.0.1:1", Some("embedding.key"))
  );
  std::fs::remove_file(file).unwrap();
}

#[tokio::test]
async fn memories_asked_together_are_each_kept_as_answered_and_one_passed_by_stays_unjudged() {
  let served = Served::new().await;
  let source = agent_brain(&served.client, "agent-a").await;
  let judge = Judge::new("together").await;
  let mut ids = Vec::new();
  for text in [
    "Quote a glob; anyone may.",
    "The shed key hangs by the door.",
    "An overlooked habit; anyone may.",
    "An unsure habit; anyone may.",
    "Close a file once written; anyone may.",
  ] {
    ids.push(served.client.memory_add(source, &tip("tip", text, vec![])).await.unwrap().id);
  }
  let store = reviewing(&served, &judge.config).await;

  let came = raise(&store, &all_of(source)).await.unwrap();

  assert_eq!(judge.asked.lock().unwrap().len(), 1);
  assert_eq!((came.fits, came.does_not_fit, came.unjudged), (2, 1, 2));
  let raised: Vec<i64> = came.candidates.iter().map(|(from, _)| *from).collect();
  assert_eq!(raised, [ids[0], ids[4]]);
  judge.asked.lock().unwrap().clear();
  raise(&store, &all_of(source)).await.unwrap();
  let again = judge.asked.lock().unwrap().concat();
  assert!(again.contains("overlooked") && !again.contains("shed key"), "{again}");
}
