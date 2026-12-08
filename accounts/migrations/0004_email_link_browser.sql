-- An emailed sign-in link works only in the browser that asked for it: the
-- hash of a cookie set when the code was requested. Without it, anyone could
-- send someone a link for their own address and leave that person's browser
-- signed in to an account they don't own.

ALTER TABLE email_codes ADD COLUMN browser_hash TEXT;
