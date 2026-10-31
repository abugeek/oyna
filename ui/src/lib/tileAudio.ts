// Opus playback for stream tiles.
//
// The full-screen viewer plays audio against the video clock. Tiles have no
// shared clock, so this player just decodes each packet and schedules it right
// after the previous one, with a small cushion against jitter, and drops audio
// that would add more than MAX_LATENCY_S of delay.

import { parseTcpOpus, parseUdpOpus, AUDIO_ENCODING_OPUS, type OpusFrame } from "./opusAudio";

export const AUDIO_MESSAGE_KIND = 2;
export const OPUS_FRAME_MESSAGE_KIND = 6;

const START_CUSHION_S = 0.08;
const MAX_LATENCY_S = 0.4;

export class TileOpusPlayer {
  private context: AudioContext | null = null;
  private decoder: AudioDecoder | null = null;
  private decoderKey = "";
  private nextTime = 0;

  /** Creates the AudioContext. Call from a user gesture so playback is allowed. */
  start(): void {
    if (!this.context) {
      this.context = new AudioContext({ latencyHint: "interactive" });
    }
    void this.context.resume().catch((error: unknown) => {
      console.warn("tile audio resume failed", error);
    });
  }

  /** Handles one message from the stream channel. Returns whether it was audio. */
  handle(bytes: Uint8Array): boolean {
    if (bytes[0] === OPUS_FRAME_MESSAGE_KIND) {
      const frame = parseUdpOpus(bytes);
      if (frame) {
        this.decode(frame);
      }
      return true;
    }
    if (bytes[0] === AUDIO_MESSAGE_KIND) {
      if (bytes.length >= 20 && bytes[17] === AUDIO_ENCODING_OPUS) {
        for (const frame of parseTcpOpus(bytes) ?? []) {
          this.decode(frame);
        }
      }
      return true;
    }
    return false;
  }

  close(): void {
    this.closeDecoder();
    const context = this.context;
    this.context = null;
    this.nextTime = 0;
    if (context && context.state !== "closed") {
      void context.close().catch((error: unknown) => {
        console.warn("tile audio close failed", error);
      });
    }
  }

  private closeDecoder(): void {
    const decoder = this.decoder;
    this.decoder = null;
    this.decoderKey = "";
    if (decoder && decoder.state !== "closed") {
      try {
        decoder.close();
      } catch (error: unknown) {
        console.warn("tile audio decoder close failed", error);
      }
    }
  }

  private decode(frame: OpusFrame): void {
    if (!this.context || typeof AudioDecoder === "undefined") {
      return;
    }
    const key = `${frame.sampleRate}/${frame.channels}`;
    if (!this.decoder || this.decoder.state === "closed" || this.decoderKey !== key) {
      this.closeDecoder();
      this.decoder = new AudioDecoder({
        output: (data) => this.play(data),
        error: (error: DOMException) => {
          // The next packet creates a fresh decoder.
          console.warn("tile Opus decoder error", error);
          this.decoder = null;
        },
      });
      this.decoder.configure({
        codec: "opus",
        sampleRate: frame.sampleRate,
        numberOfChannels: frame.channels,
      });
      this.decoderKey = key;
    }
    try {
      this.decoder.decode(
        new EncodedAudioChunk({
          type: "key",
          timestamp: frame.ptsUs,
          duration: frame.durationUs,
          data: frame.data,
        }),
      );
    } catch (error: unknown) {
      console.warn("tile Opus decode rejected", error);
      this.closeDecoder();
    }
  }

  private play(data: AudioData): void {
    try {
      const context = this.context;
      if (!context || data.numberOfFrames === 0) {
        return;
      }
      const buffer = context.createBuffer(
        data.numberOfChannels,
        data.numberOfFrames,
        data.sampleRate,
      );
      for (let channel = 0; channel < data.numberOfChannels; channel += 1) {
        data.copyTo(buffer.getChannelData(channel), { planeIndex: channel, format: "f32-planar" });
      }
      const now = context.currentTime;
      if (this.nextTime < now + 0.02) {
        this.nextTime = now + START_CUSHION_S;
      }
      if (this.nextTime - now > MAX_LATENCY_S) {
        return;
      }
      const source = context.createBufferSource();
      source.buffer = buffer;
      source.connect(context.destination);
      source.start(this.nextTime);
      this.nextTime += buffer.duration;
    } catch (error: unknown) {
      console.warn("tile audio playback failed", error);
    } finally {
      data.close();
    }
  }
}
