export interface RfbRect {
  x: number;
  y: number;
  width: number;
  height: number;
  rgba: Uint8ClampedArray<ArrayBuffer>;
}

/** Decode the little-endian batch emitted by pack_binary_frame_batch. */
export function parseRfbFrame(buffer: ArrayBuffer): { width: number; height: number; rects: RfbRect[] } | null {
  const view = new DataView(buffer);
  if (view.byteLength < 8) return null;
  const width = view.getUint16(0, true);
  const height = view.getUint16(2, true);
  const count = view.getUint16(4, true);
  if (!width || !height) return null;
  const rects: RfbRect[] = [];
  let offset = 8;
  for (let i = 0; i < count; i += 1) {
    if (offset + 8 > view.byteLength) return null;
    const x = view.getUint16(offset, true);
    const y = view.getUint16(offset + 2, true);
    const rw = view.getUint16(offset + 4, true);
    const rh = view.getUint16(offset + 6, true);
    offset += 8;
    const size = rw * rh * 4;
    if (offset + size > view.byteLength) return null;
    if (rw && rh && x < width && y < height) {
      rects.push({ x, y, width: rw, height: rh, rgba: new Uint8ClampedArray(buffer, offset, size) });
    }
    offset += size;
  }
  return { width, height, rects };
}
