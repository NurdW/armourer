-- Notes grew a title. The first schema kept them as a bare line of text, which is fine for a
-- pinned reminder and useless for "restart every night at 3am" next to five other notes.
--
-- Existing rows get an empty title; the page shows the body on its own when there is none, so
-- nothing has to be invented for them.

ALTER TABLE notes ADD COLUMN title TEXT NOT NULL DEFAULT '';

CREATE INDEX IF NOT EXISTS notes_visible ON notes(visible_to, pinned DESC, updated_at DESC);
