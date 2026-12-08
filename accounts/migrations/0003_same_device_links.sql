-- Same-device link return codes and server-held attach key for instant return.
-- `return_to` already exists on `links` (from 0002_agent_links_and_connections.sql)
-- and is reused for same-device links (App Link, loopback, web app, or "tab").

ALTER TABLE links ADD COLUMN code_hash TEXT;
ALTER TABLE links ADD COLUMN code_used_at INTEGER;
ALTER TABLE links ADD COLUMN attach_key_enc TEXT;
