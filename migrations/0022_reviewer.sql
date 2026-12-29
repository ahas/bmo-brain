-- Which agent reviews (docs/design.md, 「The reviewer」): one row, made at the service's first start.

CREATE TABLE public.reviewer (
  on_ boolean NOT NULL,
  agent text
);
CREATE UNIQUE INDEX reviewer_one ON public.reviewer ((true));
