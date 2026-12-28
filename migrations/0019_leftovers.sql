-- A recall bounded in characters keeps what it left out for the session's next ask, and takes back the marks
-- of an answer that never arrived (docs/design.md, 「Recall」).

-- The key the caller gave the answer that handed the row.
ALTER TABLE public.handouts ADD COLUMN hand_key text;

-- What waits for a session's next ask, in the order it was first kept.
CREATE TABLE public.leftovers (
  brain_id bigint NOT NULL REFERENCES public.brains (id) ON DELETE CASCADE,
  session_key text NOT NULL,
  lineage_id bigint NOT NULL,
  from_char bigint NOT NULL,
  -- The version from_char counts into.
  memory_id bigint NOT NULL,
  -- The keys of the answers that carried the pieces before from_char.
  piece_keys text[] DEFAULT '{}' NOT NULL,
  place bigint GENERATED ALWAYS AS IDENTITY,
  PRIMARY KEY (brain_id, session_key, lineage_id)
);
