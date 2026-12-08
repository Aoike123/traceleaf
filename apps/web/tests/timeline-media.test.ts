import assert from 'node:assert/strict';
import test from 'node:test';
import { computeClipTrimPreview, mediaTimeAt, splitLayerTime } from '../src/studios/video/director/timelinePreview.ts';
import { extractAudioPeaks } from '../src/studios/video/components/audioPeaks.ts';

test('left trim preserves the source frame at retained timeline positions and stops at source zero', () => {
  for (const rate of [0.25, 1, 2.5, -0.5]) {
    const source = { start: 5, duration: 8, in: 1, rate };
    for (const deltaX of [-300, -10, 10, 80]) {
      const { committedTime: trimmed } = computeClipTrimPreview({
        side: 'left', origStart: source.start, origDuration: source.duration,
        origIn: source.in, rate, deltaX, pxPerSec: 20,
      });
      assert.ok(trimmed.in! >= 0);
      assert.equal(trimmed.start + trimmed.duration, source.start + source.duration);
      const retained = Math.max(source.start, trimmed.start) + 1;
      const after = mediaTimeAt({ ...trimmed, rate }, retained - trimmed.start);
      const before = mediaTimeAt(source, retained - source.start);
      assert.ok(Math.abs(after - before) < 1e-12, `${after} vs ${before} at ${rate}×`);
    }
  }
  const atZero = computeClipTrimPreview({
    side: 'left', origStart: 5, origDuration: 3, origIn: 0, rate: 2, deltaX: -40, pxPerSec: 20,
  });
  assert.deepEqual(atZero.committedTime, { start: 5, duration: 3, in: 0 });
  const limited = computeClipTrimPreview({
    side: 'left', origStart: 5, origDuration: 3, origIn: 1, rate: 2, deltaX: -40, pxPerSec: 20,
  });
  assert.deepEqual(limited.committedTime, { start: 4.5, duration: 3.5, in: 0 });
});

test('split retains integrated source time through successive effective-rate segments', () => {
  const first = { start: 3, duration: 5, in: 4, rate: 0.5 };
  const split = splitLayerTime(first, 5)!;
  assert.equal(split.right.in, 5);
  const fast = { ...split.right, rate: 3 };
  const second = splitLayerTime(fast, 6.25)!;
  assert.equal(second.right.in, 4 + 2 * 0.5 + 1.25 * 3);
  assert.equal(second.right.rate, 3);
  for (const elapsed of [0, 0.125, 1]) {
    assert.equal(mediaTimeAt(second.right, elapsed), mediaTimeAt(fast, 1.25 + elapsed));
  }
  assert.equal(splitLayerTime(first, first.start), null);
  assert.deepEqual(first, { start: 3, duration: 5, in: 4, rate: 0.5 });
});

test('audio envelope retains silence and peaks from either PCM channel', () => {
  const left = new Float32Array(16384);
  const right = new Float32Array(16384);
  left[1] = -0.5;
  right[16383] = 0.75;
  const result = extractAudioPeaks({ duration: 2, length: left.length, numberOfChannels: 2,
    getChannelData: i => i === 0 ? left : right });
  assert.equal(result.duration, 2);
  assert.equal(result.peaks[0], 0.5);
  assert.equal(result.peaks.at(-1), 0.75);
  assert.ok(result.peaks.subarray(1, -1).every(value => value === 0));
});
