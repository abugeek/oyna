/**
 * Opus audio from the OrchardStream host (see macos-host/PROTOCOL.md,
 * "Opus audio negotiation"). Frames reach the webview in two shapes:
 *
 * - kind 2: `[2][0][0][0]` + an OPV1 type-13 payload. Encoding byte 1 is PCM,
 *   2 is Opus (u16 length-prefixed packets, samples per frame in bytes 14-15).
 * - kind 6: one OPV2 frame released by the Rust jitter buffer,
 *   `[6][channels][0][0][pts u64][lostBefore u32][sampleRate u32]` + packet.
 */

export const AUDIO_ENCODING_PCM = 1;
export const AUDIO_ENCODING_OPUS = 2;
const OPUS_MAX_PACKET_BYTES = 1275;
const OPUS_FRAME_HEADER = 20;

/** The host encoder's lookahead; decoded output trails the input by this much. */
export const OPUS_LOOKAHEAD_US = 6_500;

export interface OpusFrame {
  ptsUs: number;
  sampleRate: number;
  channels: number;
  durationUs: number;
  /** Frames the network lost immediately before this one. */
  lostBefore: number;
  data: Uint8Array;
}

/** Encoding byte of a kind-2 message, or null when it is too short. */
export function audioEncoding(message: Uint8Array): number | null {
  return message.length >= 20 ? (message[17] ?? null) : null;
}

/** Parses a kind-2 message carrying Opus. Returns null when malformed. */
export function parseTcpOpus(message: Uint8Array): OpusFrame[] | null {
  if (message.length <= 20 || message[17] !== AUDIO_ENCODING_OPUS) {
    return null;
  }
  const view = new DataView(message.buffer, message.byteOffset, message.byteLength);
  const ptsUs = Number(view.getBigUint64(4, false));
  const sampleRate = view.getUint32(12, false);
  const channels = message[16] ?? 0;
  const samples = view.getUint16(18, false);
  if (
    sampleRate !== 48_000 ||
    (channels !== 1 && channels !== 2) ||
    samples < 120 ||
    samples > sampleRate / 5
  ) {
    return null;
  }
  const durationUs = (samples * 1_000_000) / sampleRate;
  const frames: OpusFrame[] = [];
  let offset = 20;
  while (offset < message.length) {
    if (offset + 2 > message.length) return null;
    const length = view.getUint16(offset, false);
    if (length === 0 || length > OPUS_MAX_PACKET_BYTES || offset + 2 + length > message.length) {
      return null;
    }
    frames.push({
      ptsUs: ptsUs + frames.length * durationUs,
      sampleRate,
      channels,
      durationUs,
      lostBefore: 0,
      data: message.slice(offset + 2, offset + 2 + length),
    });
    offset += 2 + length;
  }
  return frames;
}

/** Parses a kind-6 message. Returns null when malformed. */
export function parseUdpOpus(message: Uint8Array): OpusFrame | null {
  if (
    message.length <= OPUS_FRAME_HEADER ||
    message.length > OPUS_FRAME_HEADER + OPUS_MAX_PACKET_BYTES
  ) {
    return null;
  }
  const channels = message[1] ?? 0;
  const view = new DataView(message.buffer, message.byteOffset, message.byteLength);
  const sampleRate = view.getUint32(16, false);
  if ((channels !== 1 && channels !== 2) || sampleRate !== 48_000) {
    return null;
  }
  return {
    ptsUs: Number(view.getBigUint64(4, false)),
    sampleRate,
    channels,
    durationUs: 20_000,
    lostBefore: view.getUint32(12, false),
    data: message.slice(OPUS_FRAME_HEADER),
  };
}

/** Whether this webview's WebCodecs can decode 48 kHz stereo Opus. */
export async function probeOpusDecoder(): Promise<boolean> {
  if (typeof AudioDecoder === "undefined") {
    return false;
  }
  try {
    const support = await AudioDecoder.isConfigSupported({
      codec: "opus",
      sampleRate: 48_000,
      numberOfChannels: 2,
    });
    return support.supported === true;
  } catch (error) {
    console.warn("Opus decoder probe failed", error);
    return false;
  }
}
