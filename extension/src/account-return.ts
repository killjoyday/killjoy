// Parses browser-extension same-device sign-in return tabs:
//   https://accounts.killjoy.day/link/{id}/done#link={id}&code={code}
// plus loopback `http://127.0.0.1:<port>` / `http://localhost:<port>` for local
// development and end-to-end tests.

const LINK_ID_RE = /^[a-z2-7]{26}$/;
const CODE_RE = /^[A-Za-z0-9_-]{16,128}$/;

export interface AccountReturnTab {
  id: string;
  code: string;
}

export function isAllowedAccountsReturnOrigin(url: URL): boolean {
  if (url.origin === "https://accounts.killjoy.day") return true;
  if (
    url.protocol === "http:" &&
    (url.hostname === "127.0.0.1" || url.hostname === "localhost") &&
    url.port.length > 0
  ) {
    return true;
  }
  return false;
}

export function parseAccountReturnTab(rawUrl: string | undefined | null): AccountReturnTab | null {
  if (!rawUrl) return null;
  let url: URL;
  try {
    url = new URL(rawUrl);
  } catch {
    return null;
  }
  if (!isAllowedAccountsReturnOrigin(url)) return null;
  const match = url.pathname.match(/^\/link\/([a-z2-7]{26})\/done$/);
  if (!match) return null;
  const pathId = match[1]!;
  if (!url.hash || url.hash.length < 2) return null;
  const params = new URLSearchParams(url.hash.slice(1));
  const link = params.get("link") ?? "";
  const code = params.get("code") ?? "";
  if (!LINK_ID_RE.test(link) || link !== pathId) return null;
  if (!CODE_RE.test(code)) return null;
  return { id: pathId, code };
}
