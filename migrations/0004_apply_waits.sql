-- "Apply when the server is empty." An admin says now, the change goes on later, when the
-- last player has gone and nobody's round is cut short.
--
-- The wait is bounded on purpose: an unbounded one is a change that silently never happens
-- while everyone believes it is coming. On expiry the row is deleted, the request stays
-- `staged`, and the person who asked is told.

CREATE TABLE apply_waits (
  request_id   INTEGER PRIMARY KEY REFERENCES requests(id),
  requested_by INTEGER REFERENCES users(id),
  created_at   TEXT NOT NULL,
  expires_at   TEXT NOT NULL
);
