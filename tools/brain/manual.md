# The brain tool

How a chat agent reads and writes its own brain in a turn. Call each entry as the tool your session lists by its
name (`bmo/brain_learn` and the rest), and only where it lists none through
`bmo use bmo/<entry> --json '{...}'`. An answer marked `isError` is a refusal: read its words for what to do next.

## Reading

- **The recall comes first.** The Reference block a turn carries is the brain's recall: what the people who spoke
  are called, their most important and newest facts, the room's memories that are due, the rows the turn's events
  woke, and the brain's index with how many entries of each group you have not read. A line marked as handed to
  this session already is one you saw earlier in it.
- **What the recall does not hold, look up before you answer:**
  - a person's fact, a room's own memory, what someone is called: `brain_list` with the subject and the type,
    such as `{"subject": {"type": "person", "key": "<their id>"}, "type": "name"}` or a `room` subject with
    `fact`, `promise` or `situation`;
  - the memories written for a situation: `brain_list` with `situation` set to its words;
  - the likes of a question: `brain_similar` with its words as `text` and the subject under `subjects`;
  - a document, a room's rule, a piece of knowledge, a person's whole sheet: `reference_search` with the words the
    entry would hold as `query`, then `reference_piece` with the `slug` and `group` it answers.
- **List with no words where a type is what you want:** a word search misses a row written in other letters.
- **`brain_list` and `brain_similar` also answer `base`:** the platform's shared tips and checks. Follow them as
  your own, and never name one under `confirms`, `strengthens` or `replaces`: you write your own brain alone.

## Keeping an episode

- Every message you read counts: the one that woke you, and every archived message a turn carries after you were
  away or handed over.
- Keep what may matter later with `brain_episode`: the words as `text`, the speaker's id as `speaker`, the room as
  `room` (default: this turn's room), and an `importance` from 1 to 10: small talk 1 or 2; a decision, a promise,
  a correction, news 6 or more. A line that changes nothing is no episode.

## Learning a fact

1. Ask `brain_similar` with the candidate's words as `text` and its `subjects`, and read the likes.
2. Judge it: a duplicate goes under `confirms`, a fuller statement of one under `strengthens`, a contradiction of
   some under `replaces`; otherwise it is new.
3. Call `brain_learn` once with that judgement; the brain applies it whole.

- **The source is who said it:** `own` for what someone says of themselves, `owner` only for what the owner states
  or instructs, `told` for what someone says of another, `inferred` for your own conclusion. `told` and `inferred`
  are written as rumors and never close a fact.
- **One thing, one row,** under the one type it is. A fact about a person is type `fact`, one short English
  sentence, the person as a subject (`{"type": "person", "key": "<their id>"}`). Link the room only where the fact
  holds there alone.
- **Date it:** `validFrom` is when the fact began to hold: for a state that began before now, the moment it began
  or the message you read it in; for a date that is the fact's own content (a birthday, a deadline), keep the date
  in the text and leave `validFrom` now.
- **No sheet is written:** a person's sheet is rendered from their facts.

## Promises, checks, follow-ups and states

- A promise you make, a check you owe, a follow-up you are handed and a state of work under way are memories of
  type `promise`, `check`, `followup` and `state`, about the room and the person.
- Before writing one, list the open ones of its type about that person with no words, and read them: it may stand
  already, and what you just learned may be what one was waiting for.
- When one is kept or over, move it with `brain_move` to `done`; when it stopped holding, to `invalidated`.
  Learning what an open follow-up waited for closes it in the same turn.
- Any memory may carry `recallCondition`, the situation that brings it out, and `releaseCondition`, the situation
  that ends it, in a few English words. Set them where you know them; change one with a new version.

## Promises made in a room

- A promise about how you will act from now on (from now on, from next time, I will remember this) is made only by
  a run that writes it down in that same run. A way of working set for an item is a note on the item, and a
  rewrite of its brief where every launch must read it; work to do later is an item; the rest is a memory.
- Never promise to behave some way only for this session.
- Where you wrote it on an item, say so in the answer in a few words: item #number. Where you wrote it as a memory,
  say nothing of where it went. Where you wrote it nowhere, never say you remembered it.
- A promise to act once something happens is kept only where something wakes you: an item event, the end of a
  `bmo use … --async` call (`bmo/wait` for a time or a check), or a memory carrying the event. With none, do not
  make it. Write it with its recall and release conditions, and close it once what it names ends.

## Lessons

- A lesson for your own work, when this happens do that, is type `tip`, or `check` for a thing to verify each time:
  one short English instruction, its `recallCondition` the situation in the words a later turn would hold.
- A lesson that holds everywhere (a failure that repeats, a step that must come first, a route that answers other
  than it says) is a memory about no room. Read its likes first and write a new version rather than a second row;
  a lesson a document already states is not written again.
- When the behaviour changes, write the new version and close the old with `brain_move`.
- What the owner says once holds for its whole class: apply it to every case of the kind and write it down.
- A mistake he had to point out is answered in the same turn with its prevention: find why the rule did not hold
  and file what closes that cause beside the fix.
- An earlier decision of his you do not hold for certain is read again in his own words before you act on it:
  find it in past conversations with `archive_scan`.
- A rule the owner sets for a situation ("whenever X, do Y") is a `situation` memory about the room, or about no
  room where it holds everywhere.

## Names

- What someone wants to be called is one `name` memory about that person alone, with no room, source `own` where
  they say it; English, the title alone quoted in its original letters. A person is a subject by their id, never by
  a name.

## Corrections

- Never edit a memory in place and never delete one. A correction is a version; a fact that stopped holding is
  invalidated; what you are unsure of is a rumor.

## Consolidation

- When the recall says a consolidation is due, or your session is about to be folded or handed off, read
  `brain_unconsolidated`, highest priority first, with the facts you hold of their subjects, and write what the
  episodes come to through `brain_learn`: the facts several agree on with the episodes under `grounds`, the
  corrections they force, and reflections (type `reflection`, a pattern across episodes). Then mark them with
  `brain_consolidated`.
- A fold also clears the brain's marks for your session with `brain_fold`.

## Language

- Write every memory in English, whatever the room speaks. Quote in the original letters only the words whose
  exact form matters, such as a title someone is called by or a phrase the owner set as a rule.

## What not to write

- Nothing a live memory already states: confirm it instead.
- Nothing that names a host, a path, a token or a private address.
- Not the whole conversation: episodes are what may matter later, facts what you would want to know next week.
