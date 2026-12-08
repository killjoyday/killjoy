// Transactional email delivery through Cloudflare's send_email binding,
// plus a dev/test-only outbox in D1 when DEV_EMAIL_OUTBOX === "1".

import type { AccountsConfig } from "./env";
import { HttpError, escapeHtml } from "./http";

export interface OutboxMessage {
  id: number;
  to_email: string;
  from_email: string;
  subject: string;
  text_body: string;
  html_body: string;
  created_at: number;
}

export function renderCodeEmail(params: {
  purpose: "sign_in" | "change_email";
  code: string;
  linkUrl: string;
}): { subject: string; text: string; html: string } {
  const isChange = params.purpose === "change_email";
  const subject = isChange ? "Confirm your new Killjoy email address" : "Your Killjoy sign-in code";
  const label = isChange ? "Your verification code" : "Your sign-in code";
  const explanation = isChange
    ? "Use this verification code or the link above to confirm your new email address on Killjoy. It expires in 10 minutes."
    : "Use this sign-in code or the link above to sign in to Killjoy. It expires in 10 minutes.";

  const text = `${label}: ${params.code}\n\n${params.linkUrl}\n\n${explanation}\n`;

  const safeLabel = escapeHtml(label);
  const safeCode = escapeHtml(params.code);
  const safeLink = escapeHtml(params.linkUrl);
  const safeExplanation = escapeHtml(explanation);

  const html = `<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"></head>
<body style="margin:0;padding:32px 16px;background:#f3ead3;color:#17102b;font-family:system-ui,-apple-system,'Segoe UI',Roboto,Helvetica,Arial,sans-serif;line-height:1.5;">
<div style="max-width:440px;margin:0 auto;padding:24px 0;">
<p style="margin:0 0 8px 0;font-size:14px;color:#6f6650;">${safeLabel}</p>
<div style="font-family:ui-monospace,'SF Mono',Menlo,Consolas,monospace;font-size:36px;font-weight:600;letter-spacing:0.18em;font-variant-numeric:tabular-nums;color:#17102b;margin:0 0 20px 0;">${safeCode}</div>
<p style="margin:0 0 20px 0;font-size:15px;"><a href="${safeLink}" style="color:#17102b;text-decoration:underline;word-break:break-all;">${isChange ? "Confirm email address" : "Sign in to Killjoy"}</a></p>
<p style="margin:0;font-size:14px;color:#6f6650;">${safeExplanation}</p>
</div>
</body>
</html>`;

  return { subject, text, html };
}

export async function sendEmail(
  env: Env,
  config: AccountsConfig,
  params: { to: string; subject: string; text: string; html: string },
  now = Date.now(),
): Promise<void> {
  if (config.devEmailOutbox) {
    const fromHeader = `${config.emailFromName} <${config.emailFromAddress}>`;
    await env.DB.prepare(
      "INSERT INTO dev_outbox (to_email, from_email, subject, text_body, html_body, created_at) VALUES (?, ?, ?, ?, ?, ?)",
    )
      .bind(params.to, fromHeader, params.subject, params.text, params.html, now)
      .run();
    // Keep only the last 50 dev messages.
    await env.DB.prepare(
      "DELETE FROM dev_outbox WHERE id NOT IN (SELECT id FROM dev_outbox ORDER BY id DESC LIMIT 50)",
    ).run();
    return;
  }

  if (!env.EMAIL) {
    throw new HttpError("server_error", "email sending is not configured");
  }

  await env.EMAIL.send({
    from: { name: config.emailFromName, email: config.emailFromAddress },
    to: params.to,
    subject: params.subject,
    text: params.text,
    html: params.html,
  });
}

export async function listDevOutbox(db: D1Database): Promise<OutboxMessage[]> {
  const res = await db.prepare("SELECT * FROM dev_outbox ORDER BY id DESC LIMIT 50").all<OutboxMessage>();
  return res.results;
}

export async function clearDevOutbox(db: D1Database): Promise<void> {
  await db.prepare("DELETE FROM dev_outbox").run();
}
