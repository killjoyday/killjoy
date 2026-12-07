-- Add agent link metadata to links (allowing kind = 'agent') and add the
-- connections table for AI apps connected through sign-in (docs/connector.md).

CREATE TABLE links_new (
  id TEXT PRIMARY KEY,
  device_key TEXT NOT NULL,
  name TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('device', 'app', 'agent')),
  purpose TEXT NOT NULL CHECK (purpose IN ('join', 'attach')),
  user_id TEXT REFERENCES users(id) ON DELETE CASCADE,
  answer_box TEXT,
  bundle_box TEXT,
  client_id TEXT,
  sign_key TEXT,
  enc_key TEXT,
  app_host TEXT,
  return_to TEXT,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL
);

INSERT INTO links_new (id, device_key, name, kind, purpose, user_id, answer_box, bundle_box, created_at, expires_at)
SELECT id, device_key, name, kind, purpose, user_id, answer_box, bundle_box, created_at, expires_at FROM links;

DROP TABLE links;
ALTER TABLE links_new RENAME TO links;
CREATE INDEX links_by_expires ON links (expires_at);

CREATE TABLE connections (
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  client_id TEXT NOT NULL,
  app_name TEXT NOT NULL,
  app_host TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (user_id, client_id)
);
CREATE INDEX connections_by_user ON connections (user_id, created_at);
