import { describe, expect, it } from "vitest";
import { parseAccountReturnTab } from "../src/account-return";

const VALID_ID = "aaaaaaaaaaaaaaaaaaaaaaaaaa";
const VALID_CODE = "0123456789abcdefABCDEF_-";

describe("parseAccountReturnTab", () => {
  it("parses the production accounts /link/{id}/done fragment", () => {
    const parsed = parseAccountReturnTab(
      `https://accounts.killjoy.day/link/${VALID_ID}/done#link=${VALID_ID}&code=${VALID_CODE}`,
    );
    expect(parsed).toEqual({ id: VALID_ID, code: VALID_CODE });
  });

  it("parses local loopback dev/e2e origins", () => {
    expect(
      parseAccountReturnTab(
        `http://127.0.0.1:18790/link/${VALID_ID}/done#link=${VALID_ID}&code=${VALID_CODE}`,
      ),
    ).toEqual({ id: VALID_ID, code: VALID_CODE });
    expect(
      parseAccountReturnTab(
        `http://localhost:18790/link/${VALID_ID}/done#link=${VALID_ID}&code=${VALID_CODE}`,
      ),
    ).toEqual({ id: VALID_ID, code: VALID_CODE });
  });

  it("rejects untrusted origins, mismatched ids, and missing or short codes", () => {
    expect(
      parseAccountReturnTab(`https://evil.example/link/${VALID_ID}/done#link=${VALID_ID}&code=${VALID_CODE}`),
    ).toBeNull();
    expect(
      parseAccountReturnTab(
        `https://accounts.killjoy.day/link/${VALID_ID}/done#link=bbbbbbbbbbbbbbbbbbbbbbbbbb&code=${VALID_CODE}`,
      ),
    ).toBeNull();
    expect(
      parseAccountReturnTab(`https://accounts.killjoy.day/link/${VALID_ID}/done#link=${VALID_ID}&code=short`),
    ).toBeNull();
    expect(
      parseAccountReturnTab(`https://accounts.killjoy.day/link/${VALID_ID}/done?link=${VALID_ID}&code=${VALID_CODE}`),
    ).toBeNull();
    expect(parseAccountReturnTab(undefined)).toBeNull();
  });
});
