-- Each ask of the reviewer's agent sent, or given up because the hour's were spent (docs/design.md, 「The
-- reviewer」).

CREATE TABLE public.review_asks (
  at bigint NOT NULL,
  purpose text NOT NULL,
  sent boolean NOT NULL
);
CREATE INDEX review_asks_by_time ON public.review_asks USING btree (at);
