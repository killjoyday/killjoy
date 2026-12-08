// HPKE against RFC 9180's own test vector for the suite the protocol uses:
// appendix A.2.1, DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, ChaCha20Poly1305,
// base mode, sequence number 0 (the only message a single-shot seal makes).

import { describe, expect, it } from "vitest";
import { KilljoyError, deriveKeyPair, hpkeOpen, hpkeSeal } from "../../src/protocol.ts";

function hex(text: string): Uint8Array {
  return Uint8Array.from(text.match(/../g) ?? [], (byte) => parseInt(byte, 16));
}

const info = new TextDecoder().decode(hex("4f6465206f6e2061204772656369616e2055726e"));
const ikmE = hex("909a9b35d3dc4713a5e72a4da274b55d3d3821a37e5d099e74a647db583a904b");
const pkEm = hex("1afa08d3dec047a643885163f1180476fa7ddb54c6a8029ea33f95796bf2ac4a");
const skEm = hex("f4ec9b33b792c372c1d2c2063507b684ef925b8c75a42dbcbf57d63ccd381600");
const ikmR = hex("1ac01f181fdf9f352797655161c58b75c656a6cc2716dcb66372da835542e1df");
const pkRm = hex("4310ee97d88cc1f088a5576c77ab0cf5c3ac797f3d95139c6c84b5429c59662a");
const skRm = hex("8057991eef8f1f1af18f4a9491d16a1ce333f695d4db8e38da75975c4478e0fb");
const pt = hex("4265617574792069732074727574682c20747275746820626561757479");
const aad = hex("436f756e742d30");
const ct = hex("1c5250d8034ec2b784ba2cfd69dbdb8af406cfe3ff938e131f0def8c8b60b4db21993c62ce81883d2dd1b51a28");

describe("HPKE (RFC 9180 A.2.1)", () => {
  it("derives the RFC's key pairs", () => {
    expect(deriveKeyPair(ikmE)).toEqual({ secret: skEm, public: pkEm });
    expect(deriveKeyPair(ikmR)).toEqual({ secret: skRm, public: pkRm });
  });

  it("seals to the RFC's ciphertext", () => {
    const sealed = hpkeSeal(pkRm, info, aad, pt, ikmE);
    expect(sealed.subarray(0, 32)).toEqual(pkEm);
    expect(sealed.subarray(32)).toEqual(ct);
  });

  it("opens the RFC's ciphertext", () => {
    const sealed = new Uint8Array([...pkEm, ...ct]);
    expect(hpkeOpen(skRm, info, aad, sealed)).toEqual(pt);
  });

  it("refuses a changed ciphertext, aad, info or key", () => {
    const sealed = hpkeSeal(pkRm, info, aad, pt);
    expect(hpkeOpen(skRm, info, aad, sealed)).toEqual(pt);
    const flipped = Uint8Array.from(sealed);
    flipped[40]! ^= 1;
    const refused = (fn: () => unknown) => {
      expect(fn).toThrowError(KilljoyError);
      expect(fn).toThrowError("could not decrypt");
    };
    refused(() => hpkeOpen(skRm, info, aad, flipped));
    refused(() => hpkeOpen(skRm, info, new Uint8Array(), sealed));
    refused(() => hpkeOpen(skRm, "other", aad, sealed));
    refused(() => hpkeOpen(skEm, info, aad, sealed));
    refused(() => hpkeOpen(skRm, info, aad, sealed.subarray(0, 20)));
  });

  it("refuses to seal to a low-order public key", () => {
    expect(() => hpkeSeal(new Uint8Array(32), info, aad, pt)).toThrowError("could not encrypt");
  });

  it("uses a fresh ephemeral key each time", () => {
    expect(hpkeSeal(pkRm, info, aad, pt)).not.toEqual(hpkeSeal(pkRm, info, aad, pt));
  });
});
