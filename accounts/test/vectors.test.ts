// Verifies every test vector matching testdata/vectors/account_link*.json
// (both account_link.ts.json written here and account_link.rs.json from the
// Rust core once merged).

import { describe, expect, it } from "vitest";
import { x25519 } from "@noble/curves/ed25519.js";
import { fromB64, fromBase32, fromUtf8 } from "../../sdk/ts/src/encoding.ts";
import { hpkeOpen } from "../../sdk/ts/src/hpke.ts";
import {
  LINK_BUNDLE_CONTEXT,
  LINK_CHECK_CONTEXT,
  computeCheckCode,
  parseBundleV1,
  verifySignupTicket,
} from "../src/crypto";

interface AccountLinkVector {
  link: {
    id: string;
    device_sk: string;
    device_pk: string;
    check_code: string;
    join_plain: string;
    join_box: string;
    attach_plain: string;
    attach_box: string;
    admitted_plain?: string;
    admitted_box?: string;
    page_sk: string;
    page_pk: string;
    bundle_plain: string;
    bundle_box: string;
  };
  ticket: {
    public_key: string;
    payload: string;
    ticket: string;
  };
}

const vectorModules = import.meta.glob<AccountLinkVector>(
  "../../testdata/vectors/account_link*.json",
  { eager: true, import: "default" },
);

describe("account_link shared test vectors", () => {
  const entries = Object.entries(vectorModules);

  it("finds at least account_link.ts.json", () => {
    expect(entries.length).toBeGreaterThanOrEqual(1);
    expect(entries.some(([path]) => path.endsWith("account_link.ts.json"))).toBe(true);
  });

  for (const [path, vec] of entries) {
    describe(path.split("/").pop() ?? path, () => {
      it("verifies link id, keys, check code and all HPKE boxes", () => {
        const idBytes = fromBase32(vec.link.id);
        expect(idBytes.byteLength).toBe(16);

        const deviceSk = fromB64(vec.link.device_sk);
        const devicePk = fromB64(vec.link.device_pk);
        expect(deviceSk.byteLength).toBe(32);
        expect(devicePk.byteLength).toBe(32);
        expect(x25519.getPublicKey(deviceSk)).toEqual(devicePk);

        expect(computeCheckCode(idBytes, devicePk)).toBe(vec.link.check_code);
        expect(vec.link.check_code).toMatch(/^[A-Z2-7]{3}-[A-Z2-7]{3}$/);

        // join box: device opens with device_sk, info = killjoy/account/link/v1, aad = link id bytes
        const openedJoin = fromUtf8(
          hpkeOpen(deviceSk, LINK_CHECK_CONTEXT, idBytes, fromB64(vec.link.join_box)),
        );
        expect(openedJoin).toBe(vec.link.join_plain);
        expect(parseBundleV1(JSON.parse(openedJoin)).v).toBe(1);

        // attach box: device opens with device_sk, info = killjoy/account/link/v1, aad = link id bytes
        const openedAttach = fromUtf8(
          hpkeOpen(deviceSk, LINK_CHECK_CONTEXT, idBytes, fromB64(vec.link.attach_box)),
        );
        expect(openedAttach).toBe(vec.link.attach_plain);
        const attachObj = JSON.parse(openedAttach) as { attach?: { key?: string; signup_ticket?: string } };
        expect(attachObj.attach?.key).toBe(vec.link.page_pk);

        // admitted box (agent link answer, present in account_link.ts.json)
        if (vec.link.admitted_box !== undefined && vec.link.admitted_plain !== undefined) {
          const openedAdmitted = fromUtf8(
            hpkeOpen(deviceSk, LINK_CHECK_CONTEXT, idBytes, fromB64(vec.link.admitted_box)),
          );
          expect(openedAdmitted).toBe(vec.link.admitted_plain);
          const admittedObj = JSON.parse(openedAdmitted) as {
            admitted?: {
              relay?: string;
              account?: string;
              person?: string;
              roots?: string[];
              account_secret?: string;
              ext_stream?: string;
              keepers?: string[];
            };
          };
          expect(admittedObj.admitted?.account).toMatch(/^a_[a-z2-7]{26}$/);
          expect(admittedObj.admitted?.ext_stream).toMatch(/^s_[a-z2-7]{26}$/);
          expect(admittedObj.admitted?.keepers?.length).toBeGreaterThanOrEqual(1);
        }

        // page keys & bundle box: page opens with page_sk, info = killjoy/account/bundle/v1, aad = link id bytes
        const pageSk = fromB64(vec.link.page_sk);
        const pagePk = fromB64(vec.link.page_pk);
        expect(pageSk.byteLength).toBe(32);
        expect(pagePk.byteLength).toBe(32);
        expect(x25519.getPublicKey(pageSk)).toEqual(pagePk);

        const openedBundle = fromUtf8(
          hpkeOpen(pageSk, LINK_BUNDLE_CONTEXT, idBytes, fromB64(vec.link.bundle_box)),
        );
        expect(openedBundle).toBe(vec.link.bundle_plain);
        expect(parseBundleV1(JSON.parse(openedBundle)).v).toBe(1);
      });

      // Only the accounts service signs tickets, so only its vector file has one.
      it.skipIf(vec.ticket === undefined)("verifies the Ed25519 signup ticket", async () => {
        const parts = vec.ticket.ticket.split(".");
        expect(parts.length).toBe(2);
        expect(fromUtf8(fromB64(parts[0]!))).toBe(vec.ticket.payload);

        const verified = await verifySignupTicket(vec.ticket.public_key, vec.ticket.ticket);
        expect(verified).not.toBeNull();
        expect(verified).toEqual(JSON.parse(vec.ticket.payload));

        // Tampering fails verification
        const tampered = `${parts[0]}.${parts[1]!.slice(0, -1)}${parts[1]!.endsWith("A") ? "B" : "A"}`;
        expect(await verifySignupTicket(vec.ticket.public_key, tampered)).toBeNull();
      });
    });
  }
});
