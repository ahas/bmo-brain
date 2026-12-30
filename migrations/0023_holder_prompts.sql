-- The pieces of prompt text a holder declares (docs/design.md, 「What a holder leaves」): kept by the holder's key
-- outside every brain, so they stand where no brain does, and replaced whole by the holder's next declaration.
CREATE TABLE public.holder_prompts (
    held_by text NOT NULL,
    key text NOT NULL,
    line text NOT NULL,
    part text NOT NULL,
    place bigint NOT NULL,
    moments jsonb NOT NULL,
    roles jsonb NOT NULL,
    words text NOT NULL,
    PRIMARY KEY (held_by, key)
);
