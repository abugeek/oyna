import { describe, expect, it } from "vitest";
import {
  AUDIO_ENCODING_OPUS,
  AUDIO_ENCODING_PCM,
  audioEncoding,
  parseTcpOpus,
  parseUdpOpus,
} from "./opusAudio";

describe("opusAudio packet framing", () => {
  describe("audioEncoding", () => {
    it("returns null for messages shorter than 20 bytes", () => {
      expect(audioEncoding(new Uint8Array(19))).toBeNull();
    });

    it("extracts encoding byte at offset 17", () => {
      const msg = new Uint8Array(20);
      msg[17] = AUDIO_ENCODING_OPUS;
      expect(audioEncoding(msg)).toBe(AUDIO_ENCODING_OPUS);

      msg[17] = AUDIO_ENCODING_PCM;
      expect(audioEncoding(msg)).toBe(AUDIO_ENCODING_PCM);
    });
  });

  describe("parseTcpOpus", () => {
    it("returns null for non-Opus encoding or truncated message", () => {
      const msg = new Uint8Array(20);
      msg[17] = AUDIO_ENCODING_PCM;
      expect(parseTcpOpus(msg)).toBeNull();
    });

    it("parses valid kind-2 TCP Opus frame with length prefix", () => {
      // Header: 20 bytes
      // [0..3]: kind
      // [4..11]: ptsUs (u64)
      // [12..15]: sampleRate (u32, 48000)
      // [16]: channels (2)
      // [17]: encoding (AUDIO_ENCODING_OPUS = 2)
      // [18..19]: samples per frame (u16, 960)
      const opusPayload = new Uint8Array([0xf8, 0xff, 0xfe]);
      const msg = new Uint8Array(20 + 2 + opusPayload.length);
      const view = new DataView(msg.buffer);
      msg[0] = 2; // kind 2
      view.setBigUint64(4, 1_000_000n, false);
      view.setUint32(12, 48_000, false);
      msg[16] = 2; // stereo
      msg[17] = AUDIO_ENCODING_OPUS;
      view.setUint16(18, 960, false); // 960 samples @ 48kHz = 20,000 us

      // Packet 1 length prefix + payload
      view.setUint16(20, opusPayload.length, false);
      msg.set(opusPayload, 22);

      const frames = parseTcpOpus(msg);
      expect(frames).not.toBeNull();
      expect(frames).toHaveLength(1);
      if (!frames || !frames[0]) throw new Error("expected frame");
      const frame = frames[0];
      expect(frame.ptsUs).toBe(1_000_000);
      expect(frame.sampleRate).toBe(48_000);
      expect(frame.channels).toBe(2);
      expect(frame.durationUs).toBe(20_000);
      expect(frame.data).toEqual(opusPayload);
    });

    it("rejects TCP Opus with invalid sample rate or channel count", () => {
      const msg = new Uint8Array(24);
      const view = new DataView(msg.buffer);
      msg[17] = AUDIO_ENCODING_OPUS;
      view.setUint32(12, 44_100, false); // unsupported sample rate
      msg[16] = 2;
      view.setUint16(18, 960, false);
      expect(parseTcpOpus(msg)).toBeNull();
    });
  });

  describe("parseUdpOpus", () => {
    it("returns null for messages shorter than OPUS_FRAME_HEADER (20 bytes)", () => {
      expect(parseUdpOpus(new Uint8Array(20))).toBeNull();
    });

    it("parses valid kind-6 UDP Opus message", () => {
      // [0]: kind 6
      // [1]: channels (2)
      // [2..3]: reserved
      // [4..11]: ptsUs (u64)
      // [12..15]: lostBefore (u32)
      // [16..19]: sampleRate (u32, 48000)
      // [20..]: opus packet
      const payload = new Uint8Array([0x12, 0x34, 0x56]);
      const msg = new Uint8Array(20 + payload.length);
      const view = new DataView(msg.buffer);
      msg[0] = 6;
      msg[1] = 2; // stereo
      view.setBigUint64(4, 5_000_000n, false);
      view.setUint32(12, 1, false); // 1 lost frame before
      view.setUint32(16, 48_000, false);
      msg.set(payload, 20);

      const frame = parseUdpOpus(msg);
      expect(frame).not.toBeNull();
      if (!frame) throw new Error("expected frame");
      expect(frame.ptsUs).toBe(5_000_000);
      expect(frame.channels).toBe(2);
      expect(frame.lostBefore).toBe(1);
      expect(frame.sampleRate).toBe(48_000);
      expect(frame.durationUs).toBe(20_000);
      expect(frame.data).toEqual(payload);
    });

    it("rejects UDP Opus packet exceeding OPUS_MAX_PACKET_BYTES", () => {
      const oversized = new Uint8Array(20 + 1276);
      oversized[0] = 6;
      oversized[1] = 2;
      const view = new DataView(oversized.buffer);
      view.setUint32(16, 48_000, false);
      expect(parseUdpOpus(oversized)).toBeNull();
    });
  });
});
