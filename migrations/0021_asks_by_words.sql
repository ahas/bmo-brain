-- A reading looks for the last ask of the same words: it is found without reading every ask of the brain.
CREATE INDEX asks_by_words ON public.asks USING hash (words);
