import { describe, expect, it } from "vitest";
import { splitAnnexB, toLengthPrefixed, hasHevcParameterSets } from "./hevc";

describe("hevc Annex-B parsing", () => {
  it("splits Annex-B stream with 3-byte and 4-byte start codes", () => {
    // 4-byte start code + VPS (type 32 = 0x40 0x01)
    // 3-byte start code + SPS (type 33 = 0x42 0x01)
    // 4-byte start code + PPS (type 34 = 0x44 0x01)
    const stream = new Uint8Array([
      0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0xaa, 0xbb, 0x00, 0x00, 0x01, 0x42, 0x01, 0xcc, 0x00,
      0x00, 0x00, 0x01, 0x44, 0x01, 0xdd, 0xee, 0xff,
    ]);

    const nals = splitAnnexB(stream);
    expect(nals).toHaveLength(3);
    expect(nals[0]?.type).toBe(32);
    expect(nals[0]?.data).toEqual(new Uint8Array([0x40, 0x01, 0xaa, 0xbb]));
    expect(nals[1]?.type).toBe(33);
    expect(nals[1]?.data).toEqual(new Uint8Array([0x42, 0x01, 0xcc]));
    expect(nals[2]?.type).toBe(34);
    expect(nals[2]?.data).toEqual(new Uint8Array([0x44, 0x01, 0xdd, 0xee, 0xff]));
    expect(hasHevcParameterSets(nals)).toBe(true);
  });

  it("converts Annex-B NALs to 4-byte length-prefixed format", () => {
    const stream = new Uint8Array([
      0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x11, 0x22, 0x00, 0x00, 0x01, 0x42, 0x01, 0x33,
    ]);

    const prefixed = toLengthPrefixed(stream, false);
    // First NAL length: 4 (0x00000004), data: [0x40, 0x01, 0x11, 0x22]
    // Second NAL length: 3 (0x00000003), data: [0x42, 0x01, 0x33]
    expect(prefixed).toEqual(
      new Uint8Array([
        0x00, 0x00, 0x00, 0x04, 0x40, 0x01, 0x11, 0x22, 0x00, 0x00, 0x00, 0x03, 0x42, 0x01, 0x33,
      ]),
    );
  });

  it("strips parameter sets when requested", () => {
    const stream = new Uint8Array([
      0x00,
      0x00,
      0x00,
      0x01,
      0x40,
      0x01, // VPS (type 32)
      0x00,
      0x00,
      0x00,
      0x01,
      0x42,
      0x01, // SPS (type 33)
      0x00,
      0x00,
      0x00,
      0x01,
      0x44,
      0x01, // PPS (type 34)
      0x00,
      0x00,
      0x00,
      0x01,
      0x26,
      0x01,
      0x99, // IDR (type 19)
    ]);

    const stripped = toLengthPrefixed(stream, true);
    // Only IDR should remain (length 3)
    expect(stripped).toEqual(new Uint8Array([0x00, 0x00, 0x00, 0x03, 0x26, 0x01, 0x99]));
  });
});
