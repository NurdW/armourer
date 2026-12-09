-- armourer's own database. Everything the web app knows lives here; the game server's state
-- lives on disk and is read from, never rewritten to fit this schema.
--
-- Timestamps are RFC3339 in UTC. Money, sizes and counts are integers. Nothing here is a
-- secret in plaintext: passwords are argon2 hashes, invite codes and session tokens are
-- stored as SHA-256 digests so a stolen database cannot be replayed.

CREATE TABLE users (
  id            INTEGER PRIMARY KEY,
  username      TEXT UNIQUE NOT NULL,
  display_name  TEXT NOT NULL,
  steamid       TEXT,
  role          TEXT NOT NULL CHECK (role IN ('admin','player')),
  password_hash TEXT NOT NULL,
  disabled      INTEGER NOT NULL DEFAULT 0,
  created_at    TEXT NOT NULL,
  last_login_at TEXT
);

CREATE TABLE invites (
  code_hash  TEXT PRIMARY KEY,
  created_by INTEGER NOT NULL REFERENCES users(id),
  created_at TEXT NOT NULL,
  expires_at TEXT NOT NULL,
  used_by    INTEGER REFERENCES users(id),
  used_at    TEXT
);

CREATE TABLE sessions (
  token_hash TEXT PRIMARY KEY,
  user_id    INTEGER NOT NULL REFERENCES users(id),
  csrf       TEXT NOT NULL,
  created_at TEXT NOT NULL,
  expires_at TEXT NOT NULL,
  ip         TEXT
);

CREATE TABLE requests (
  id           INTEGER PRIMARY KEY,
  kind         TEXT NOT NULL CHECK (kind IN
                 ('map-workshop','map-zip','map-upload','plugin','extension','other')),
  title        TEXT NOT NULL,
  why          TEXT NOT NULL,
  source_url   TEXT,
  workshop_id  TEXT,
  requested_by INTEGER NOT NULL REFERENCES users(id),
  status       TEXT NOT NULL CHECK (status IN
                 ('pending','approved','staged','applied','rejected','failed','rolled_back','withdrawn')),
  created_at   TEXT NOT NULL,
  decided_by   INTEGER REFERENCES users(id),
  decided_at   TEXT,
  decision_note TEXT
);

CREATE TABLE votes (
  request_id INTEGER NOT NULL REFERENCES requests(id),
  user_id    INTEGER NOT NULL REFERENCES users(id),
  value      INTEGER NOT NULL CHECK (value IN (-1,1)),
  created_at TEXT NOT NULL,
  PRIMARY KEY (request_id, user_id)
);

CREATE TABLE comments (
  id         INTEGER PRIMARY KEY,
  request_id INTEGER NOT NULL REFERENCES requests(id),
  user_id    INTEGER NOT NULL REFERENCES users(id),
  body       TEXT NOT NULL,
  created_at TEXT NOT NULL
);

-- One file that staging has downloaded and validated, waiting for an apply.
CREATE TABLE changes (
  id            INTEGER PRIMARY KEY,
  request_id    INTEGER NOT NULL REFERENCES requests(id),
  kind          TEXT NOT NULL,
  staged_path   TEXT NOT NULL,
  target_relpath TEXT NOT NULL,
  sha256        TEXT NOT NULL,
  size_bytes    INTEGER NOT NULL,
  state         TEXT NOT NULL CHECK (state IN ('staged','applied','failed','rolled_back')),
  staged_at     TEXT NOT NULL,
  applied_at    TEXT,
  applied_by    INTEGER REFERENCES users(id),
  error         TEXT
);

-- The audit log: who did what. Also the seam the Discord notifier hangs off.
CREATE TABLE actions (
  id         INTEGER PRIMARY KEY,
  actor      INTEGER REFERENCES users(id),
  action     TEXT NOT NULL,
  detail     TEXT NOT NULL,
  created_at TEXT NOT NULL
);

CREATE TABLE backups (
  id         INTEGER PRIMARY KEY,
  label      TEXT NOT NULL,
  path       TEXT NOT NULL,
  kind       TEXT NOT NULL,
  size_bytes INTEGER NOT NULL,
  created_at TEXT NOT NULL,
  created_by INTEGER REFERENCES users(id)
);

CREATE TABLE notes (
  id         INTEGER PRIMARY KEY,
  author     INTEGER NOT NULL REFERENCES users(id),
  body       TEXT NOT NULL,
  pinned     INTEGER NOT NULL DEFAULT 0,
  visible_to TEXT NOT NULL DEFAULT 'all' CHECK (visible_to IN ('all','admins')),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

-- Everyone the server has ever reported, so "who was on last night" is answerable.
CREATE TABLE seen_players (
  steamid    TEXT PRIMARY KEY,
  name       TEXT NOT NULL,
  first_seen TEXT NOT NULL,
  last_seen  TEXT NOT NULL
);

-- The runner creates this table before the first migration runs (it has to, to record which
-- migrations have run), so this is IF NOT EXISTS on purpose.
CREATE TABLE IF NOT EXISTS meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE INDEX idx_requests_status ON requests(status);
CREATE INDEX idx_changes_state   ON changes(state);
CREATE INDEX idx_actions_created ON actions(created_at DESC);
CREATE INDEX idx_comments_request ON comments(request_id);
