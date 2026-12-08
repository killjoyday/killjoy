// Where the relay-backed tests find their relay. The values are compiled in
// by vitest.shared.ts, so the same tests run in Node and in a browser.

declare const __KILLJOY_TEST_RELAY__: string;
declare const __KILLJOY_TEST_SIGNUP_TOKEN__: string;

export const RELAY = __KILLJOY_TEST_RELAY__;
export const SIGNUP_TOKEN = __KILLJOY_TEST_SIGNUP_TOKEN__;

/** Waits until `check` returns something, polling. */
export async function until<T>(check: () => T | undefined | false | Promise<T | undefined | false>, what: string, ms = 10_000): Promise<T> {
  const deadline = Date.now() + ms;
  for (;;) {
    const value = await check();
    if (value !== undefined && value !== false) return value;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
}
