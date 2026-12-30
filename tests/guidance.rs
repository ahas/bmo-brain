//! The words this service's lines open on stand in the pieces it declares for the agents' prompts.

const RECALL: &str = include_str!("../deploy/guidance/chat-tags-recall.md");
const CONSOLIDATE: &str = include_str!("../deploy/guidance/chat-tags-consolidate.md");

#[test]
fn the_recall_notice_is_told() {
  for said in ["[recall]", "`memory recall`"] {
    assert!(RECALL.contains(said), "{said} is not told");
  }
}

#[test]
fn the_consolidation_line_is_told() {
  for said in ["[session]", "`consolidate`"] {
    assert!(CONSOLIDATE.contains(said), "{said} is not told");
  }
}
