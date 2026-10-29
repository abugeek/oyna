import assert from 'node:assert/strict';
import { test } from 'node:test';
import { parseRfbFrame } from '../src/lib/rfbFrame.ts';

test('decodes little-endian dimensions and multiple RGBA rectangles', () => {
  const buffer = new ArrayBuffer(36);
  const view = new DataView(buffer);
  [2560, 1440, 2, 0, 300, 2, 2, 1].forEach((v, i) => view.setUint16(i * 2, v, true));
  new Uint8Array(buffer, 16, 8).set([1, 2, 3, 255, 4, 5, 6, 255]);
  [10, 20, 1, 1].forEach((v, i) => view.setUint16(24 + i * 2, v, true));
  new Uint8Array(buffer, 32, 4).set([7, 8, 9, 255]);
  const frame = parseRfbFrame(buffer);
  assert.equal(frame?.width, 2560);
  assert.equal(frame?.height, 1440);
  assert.deepEqual(frame?.rects.map(({ x, y, width, height, rgba }) => [x, y, width, height, ...rgba]), [
    [300, 2, 2, 1, 1, 2, 3, 255, 4, 5, 6, 255],
    [10, 20, 1, 1, 7, 8, 9, 255],
  ]);
  assert.equal(parseRfbFrame(buffer.slice(0, -1)), null);
});
