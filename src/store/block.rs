//! The lines a turn is handed (docs/design.md, 「Recall」): each row's line with what it replaced, and the block
//! composed of them under the budget.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use bmo_brain_client::{Memory, MemoryStatus, RecallChoice, RecallPart};
use sqlx::PgConnection;

use super::matching::instruction;
use super::ranking::{Offered, Weighed, diverse};
use super::rules::{Rules, tokens};
use super::{Held, Store};

/// A date as the block and a sheet write it.
pub(crate) fn day(ms: i64) -> String {
  chrono::DateTime::from_timestamp_millis(ms)
    .map(|at| at.format("%Y-%m-%d").to_string())
    .unwrap_or_else(|| ms.to_string())
}

/// A value a row replaced.
pub(super) struct Previous {
  text: String,
  until: i64,
  status: String,
}

/// A turn's block: its lines, the rows they are, and the tokens they cost.
pub(super) struct Block {
  pub(super) lines: Vec<String>,
  pub(super) chosen: Vec<RecallChoice>,
  pub(super) spent: i64,
  /// The places, in the rows offered, of those the budget left out: by part, then place.
  pub(super) left_out: Vec<(usize, usize)>,
}

/// The block: the core first, then what is owed to a named subject, then what an earlier bounded ask left
/// over, under no budget, then what an earlier ask's reading picked,
/// which takes its tokens of the searched part's budget first, then the rest of the searched part. Rows
/// that were scored go in their order under a budget of their own, the whole of it. The others go by Maximal
/// Marginal Relevance over their order, under what is left of the budget or its `searched_share`, whichever is
/// more, a row's relevance there being the reranker's score where it was ranked again and its activation where
/// not.
pub(super) fn compose(
  rules: &Rules,
  budget: i64,
  [core, must, waiting, standing, leftovers]: [&[Weighed]; 5],
  marked: &BTreeSet<i64>,
  before: &BTreeMap<i64, Previous>,
  ending: &BTreeSet<i64>,
) -> Block {
  let printed = |weighed: &Weighed| {
    let id = weighed.memory.id;
    let mut line = line(&weighed.memory, marked.contains(&id), before.get(&id));
    if ending.contains(&id) {
      line.push_str(" (may have ended: check, then close it)");
    }
    let cost = tokens(&line);
    (line, cost)
  };
  let mut lines: Vec<String> = Vec::new();
  let mut chosen: Vec<RecallChoice> = Vec::new();
  let mut spent = 0;
  let mut chosen_stems: Vec<&BTreeSet<String>> = Vec::new();
  let mut left_out = Vec::new();
  for (place, weighed) in core.iter().enumerate() {
    let (line, cost) = printed(weighed);
    if spent + cost > budget {
      left_out.push((0, place));
      continue;
    }
    spent += cost;
    lines.push(line);
    chosen.push(choice(weighed, RecallPart::Core, false, marked.contains(&weighed.memory.id), cost));
    chosen_stems.push(&weighed.stems);
  }
  let owed = must.iter().map(|weighed| (weighed, true));
  for (weighed, must) in owed.chain(leftovers.iter().map(|weighed| (weighed, false))) {
    let (line, cost) = printed(weighed);
    spent += cost;
    lines.push(line);
    chosen.push(choice(weighed, RecallPart::Searched, must, marked.contains(&weighed.memory.id), cost));
    chosen_stems.push(&weighed.stems);
  }
  let mut searched: Vec<(String, i64)> = standing.iter().map(printed).collect();
  let room = (budget - spent).max((budget as f64 * rules.searched_share) as i64);
  let mut used = 0;
  for (place, weighed) in waiting.iter().enumerate() {
    let (line, cost) = printed(weighed);
    if used + cost > budget {
      left_out.push((2, place));
      continue;
    }
    used += cost;
    spent += cost;
    lines.push(line);
    let marked = marked.contains(&weighed.memory.id);
    chosen.push(RecallChoice {
      read: true,
      ..choice(weighed, RecallPart::Searched, false, marked, cost)
    });
    chosen_stems.push(&weighed.stems);
  }
  // Rows that were scored stand in their order already, under a budget the rules' rows take nothing of.
  let scored = standing.iter().any(|weighed| weighed.score.is_some());
  if scored {
    for (place, (weighed, (line, cost))) in standing.iter().zip(&mut searched).enumerate() {
      if used + *cost > budget {
        left_out.push((3, place));
        continue;
      }
      used += *cost;
      spent += *cost;
      lines.push(std::mem::take(line));
      chosen.push(choice(weighed, RecallPart::Searched, false, marked.contains(&weighed.memory.id), *cost));
    }
  }
  // Each group of the order is selected for difference apart, so none passes a group before it.
  let mut start = 0;
  let grouped = if scored { &[][..] } else { standing };
  for group in grouped.chunk_by(|a, b| a.group() == b.group()) {
    let offered: Vec<Offered<'_>> = group
      .iter()
      .zip(&searched[start..])
      .map(|(weighed, (_, cost))| Offered {
        relevance: weighed.rerank.or(weighed.activation),
        stems: &weighed.stems,
        cost: *cost,
      })
      .collect();
    let picked = diverse(&offered, &chosen_stems, rules.mmr_lambda, room - used);
    let passed: BTreeSet<usize> = (0..group.len()).filter(|at| !picked.contains(at)).collect();
    left_out.extend(passed.into_iter().map(|at| (3, start + at)));
    for at in picked {
      let (weighed, (line, cost)) = (&group[at], std::mem::take(&mut searched[start + at]));
      used += cost;
      spent += cost;
      lines.push(line);
      chosen.push(choice(weighed, RecallPart::Searched, false, marked.contains(&weighed.memory.id), cost));
      chosen_stems.push(&weighed.stems);
    }
    start += group.len();
  }
  Block {
    lines,
    chosen,
    spent,
    left_out,
  }
}

/// What a block bounded in characters is packed by.
pub(super) struct Bound<'a> {
  pub(super) max: usize,
  /// Of `max`, what only the rules of a named room may take.
  pub(super) spare: usize,
  /// The share of `max` the rows of the turn's words have at least.
  pub(super) share: f64,
  /// The persons and rooms the turn names.
  pub(super) named: &'a BTreeSet<i64>,
  /// Of each row sent in part, by memory id: the characters of its words sent already.
  pub(super) sent: &'a BTreeMap<i64, usize>,
  /// Each row's cosine with the turn's words, where it has one.
  pub(super) cosine: &'a HashMap<i64, f64>,
}

/// What the bound did not let out whole.
#[derive(Default)]
pub(super) struct Cut {
  /// The rows sent in part, each with the characters of its words sent so far.
  pub(super) unfinished: Vec<(i64, usize)>,
  /// The rows left out, in the order they were tried.
  pub(super) left: Vec<i64>,
  /// Of those left out, the ones no later ask offers again by itself.
  pub(super) keep: Vec<i64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
  /// A rule of a named room.
  Room,
  /// What the turn's words brought.
  Turn,
  /// What is owed to who and what the turn names.
  Theirs,
}

/// A text's length as the bound counts it.
pub(super) fn units(text: &str) -> usize {
  text.encode_utf16().count()
}

/// Lines packed whole under a bound, the newlines between them counted.
#[derive(Default)]
struct Packing {
  lines: Vec<String>,
  chosen: Vec<RecallChoice>,
  used: usize,
}

impl Packing {
  /// What is left under `cap` for one more line.
  fn room(&self, cap: usize) -> usize {
    cap.saturating_sub(self.used + usize::from(!self.lines.is_empty()))
  }

  fn push(&mut self, line: String, choice: RecallChoice) {
    self.used += units(&line) + usize::from(!self.lines.is_empty());
    self.lines.push(line);
    self.chosen.push(choice);
  }
}

/// A block's line in the parts a piece of it is cut from: its head, and its words not sent yet.
fn parted(line: &str, sent: usize) -> (String, &str) {
  let (head, words) = line.split_once("] ").unwrap_or(("", line));
  let from = words.char_indices().nth(sent).map_or(0, |(at, _)| at);
  let continued = if from > 0 { "(continued) " } else { "" };
  (format!("{head}] {continued}"), &words[from..])
}

const MORE: &str = " (to be continued)";

/// As many of the words' first characters as `room` holds.
fn fitting(words: &str, room: usize) -> &str {
  let mut used = 0;
  let end = words.char_indices().find(|(_, c)| {
    used += c.len_utf16();
    used > room
  });
  &words[..end.map_or(words.len(), |(at, _)| at)]
}

impl Block {
  /// The block packed under a bound in characters, a line a row and each row whole: the named rooms' rules, then
  /// what the turn's words brought up to its share, then what is owed by nearness to the words, then the rest of
  /// what the words brought. A row longer than the bound goes in pieces. Rows handed already are not said.
  pub(super) fn pack(&mut self, bound: &Bound<'_>, offered: &[&[Weighed]; 5]) -> Cut {
    let [_, must, waiting, ..] = offered;
    let found = |id: i64| {
      offered.iter().enumerate().find_map(|(part, rows)| {
        rows
          .iter()
          .find(|weighed| weighed.memory.id == id)
          .map(|weighed| (part, &weighed.memory))
      })
    };
    let names = |memory: &Memory, kind: &str| {
      memory
        .subjects
        .iter()
        .any(|subject| subject.kind == kind && bound.named.contains(&subject.id))
    };
    let lines = std::mem::take(&mut self.lines);
    let rows: Vec<(String, RecallChoice, Class)> = lines
      .into_iter()
      .zip(std::mem::take(&mut self.chosen))
      .filter(|(_, choice)| !choice.marked)
      .map(|(line, choice)| {
        let class = match found(choice.memory_id) {
          Some((_, memory))
            if matches!(memory.kind.as_str(), "rule" | "situation") && names(memory, "room") =>
          {
            Class::Room
          }
          Some((1, _)) => Class::Theirs,
          Some((0, memory)) if !instruction(memory) => Class::Theirs,
          _ => Class::Turn,
        };
        (line, choice, class)
      })
      .collect();
    let others = bound.max.saturating_sub(bound.spare);
    let whole = |class: Class| if class == Class::Room { bound.max } else { others };
    let mut packing = Packing::default();
    let mut cut = Cut::default();
    let mut taken = vec![false; rows.len()];
    let mut take = |packing: &mut Packing, cut: &mut Cut, at: usize, cap: usize| {
      let (line, choice, class) = &rows[at];
      if taken[at] {
        return;
      }
      let id = choice.memory_id;
      let sent = bound.sent.get(&id).copied().unwrap_or(0);
      let (head, words) = parted(line, sent);
      let room = packing.room(cap);
      if units(&head) + units(words) <= room {
        taken[at] = true;
        packing.push(format!("{head}{words}"), choice.clone());
        return;
      }
      let most = whole(*class);
      if units(&head) + units(words) <= most || room < most / 4 && !packing.lines.is_empty() {
        return;
      }
      let piece = fitting(words, room.saturating_sub(units(&head) + units(MORE)));
      if !piece.is_empty() {
        taken[at] = true;
        cut.unfinished.push((id, sent + piece.chars().count()));
        let line = format!("{head}{piece}{MORE}");
        let token_count = tokens(&line);
        packing.push(
          line,
          RecallChoice {
            token_count,
            ..choice.clone()
          },
        );
      }
    };
    let of = |class: Class| (0..rows.len()).filter(|at| rows[*at].2 == class).collect::<Vec<usize>>();
    for at in of(Class::Room) {
      take(&mut packing, &mut cut, at, bound.max);
    }
    let owed: usize = of(Class::Theirs).into_iter().map(|at| units(&rows[at].0) + 1).sum();
    let free = others.saturating_sub(packing.used);
    let share = (bound.max as f64 * bound.share) as usize;
    let turn_cap = packing.used + free.saturating_sub(owed).max(share).min(free);
    for at in of(Class::Turn) {
      take(&mut packing, &mut cut, at, turn_cap);
    }
    let near = |at: usize| bound.cosine.get(&rows[at].1.memory_id).copied().unwrap_or(f64::NEG_INFINITY);
    let mut theirs = of(Class::Theirs);
    theirs.sort_by(|a, b| near(*b).total_cmp(&near(*a)));
    for at in theirs.into_iter().chain(of(Class::Turn)) {
      take(&mut packing, &mut cut, at, others);
    }
    for (at, (_, choice, _)) in rows.iter().enumerate() {
      if taken[at] {
        continue;
      }
      let id = choice.memory_id;
      cut.left.push(id);
      // A rule of who the turn names is owed again wherever they are named; a waiting row goes on waiting.
      let recurs = must.iter().any(|weighed| weighed.memory.id == id)
        && found(id).is_some_and(|(_, memory)| {
          memory.kind == "rule" && (names(memory, "room") || names(memory, "person"))
        });
      if !recurs && !waiting.iter().any(|weighed| weighed.memory.id == id) {
        cut.keep.push(id);
      }
    }
    self.spent = packing.chosen.iter().map(|choice| choice.token_count).sum();
    self.lines = packing.lines;
    self.chosen = packing.chosen;
    cut
  }

  /// The rows a reading picked added past the budget, those the block holds already aside: what an explained
  /// ask answers beside the block it would be handed.
  pub(super) fn append(
    &mut self,
    picked: &[Weighed],
    marked: &BTreeSet<i64>,
    before: &BTreeMap<i64, Previous>,
  ) {
    for weighed in picked {
      let id = weighed.memory.id;
      if self.chosen.iter().any(|choice| choice.memory_id == id) {
        continue;
      }
      let line = line(&weighed.memory, marked.contains(&id), before.get(&id));
      let cost = tokens(&line);
      self.spent += cost;
      self.lines.push(line);
      self.chosen.push(RecallChoice {
        read: true,
        ..choice(weighed, RecallPart::Searched, false, marked.contains(&id), cost)
      });
    }
  }
}

/// One memory as a line of the block: its id, its type, since when it holds, its words, and what it replaced
/// lately; a marked one carries its mark and no words.
fn line(memory: &Memory, marked: bool, previous: Option<&Previous>) -> String {
  let until = memory.valid_to.map(|to| format!(" until {}", day(to))).unwrap_or_default();
  let head = format!("- [#{} {} since {}{until}]", memory.id, memory.kind, day(memory.valid_from));
  if marked {
    return format!("{head} (handed to this session already)");
  }
  let heard = if memory.kind == "rumor" { "heard: " } else { "" };
  let mut line = format!("{head} {heard}{}", memory.text.trim());
  match previous {
    Some(previous) if previous.status == MemoryStatus::Retracted.name() => {
      line.push_str(&format!(" (before, retracted: {})", previous.text.trim()));
    }
    Some(previous) => {
      line.push_str(&format!(" (before, until {}: {})", day(previous.until), previous.text.trim()));
    }
    None => {}
  }
  line
}

/// A row as the answer names it.
fn choice(weighed: &Weighed, part: RecallPart, must: bool, marked: bool, token_count: i64) -> RecallChoice {
  RecallChoice {
    memory_id: weighed.memory.id,
    kind: weighed.memory.kind.clone(),
    part,
    score: weighed.score.unwrap_or(weighed.relevance),
    vector_similarity: weighed.vector,
    activation: weighed.activation,
    rerank_score: weighed.rerank,
    must,
    marked,
    read: false,
    token_count,
  }
}

impl Store {
  /// What each of these rows replaced lately: of the rows it superseded or retracted within the rules' window,
  /// the latest.
  pub(super) async fn previous_values(
    &self,
    conn: &mut PgConnection,
    ids: &[i64],
    at: i64,
  ) -> Held<BTreeMap<i64, Previous>> {
    if ids.is_empty() {
      return Ok(BTreeMap::new());
    }
    let window = at - self.rules.previous_value_days * 86_400_000;
    let found: Vec<(i64, String, i64, String)> = sqlx::query_as(
      "SELECT DISTINCT ON (superseded_by) superseded_by, text, valid_to, status FROM memories \
       WHERE superseded_by = ANY($1) AND valid_to >= $2 AND status IN ('superseded', 'retracted') \
       ORDER BY superseded_by, id DESC",
    )
    .bind(ids)
    .bind(window)
    .fetch_all(&mut *conn)
    .await?;
    Ok(
      found
        .into_iter()
        .map(|(by, text, until, status)| {
          (
            by,
            Previous {
              text,
              until,
              status,
            },
          )
        })
        .collect(),
    )
  }
}
