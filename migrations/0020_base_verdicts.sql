-- What the classifier said of a memory it did not raise into the base (docs/design.md, 「Raising a memory to the
-- base」), so a later run does not ask it again, or asks it last.

CREATE TABLE public.base_verdicts (
  memory_id bigint PRIMARY KEY REFERENCES public.memories (id) ON DELETE CASCADE,
  verdict text NOT NULL CHECK (verdict IN ('no', 'unread')),
  model text NOT NULL,
  at bigint NOT NULL
);
