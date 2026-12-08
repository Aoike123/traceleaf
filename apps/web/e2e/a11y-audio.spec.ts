import { createHash, randomUUID } from 'node:crypto';
import { readFile, unlink, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test } from './tauri-fixture.ts';

// One second of signed mono PCM, with an impulse halfway through the recording.
function impulseRecording() {
  const rate = 8000;
  const wav = Buffer.alloc(44 + 2 * rate);
  wav.write('RIFF', 0);
  wav.writeUInt32LE(wav.length - 8, 4);
  wav.write('WAVEfmt ', 8);
  wav.writeUInt32LE(16, 16);
  wav.writeUInt16LE(1, 20);
  wav.writeUInt16LE(1, 22);
  wav.writeUInt32LE(rate, 24);
  wav.writeUInt32LE(rate * 2, 28);
  wav.writeUInt16LE(2, 32);
  wav.writeUInt16LE(16, 34);
  wav.write('data', 36);
  wav.writeUInt32LE(rate * 2, 40);
  wav.writeInt16LE(16384, 44 + rate);
  return wav;
}

test('voice and timeline waveforms decode workspace PCM and clear when a sentence has no audio', async ({ page }) => {
  const root = process.env.MERIDIAN_E2E_VIDEO_WS!;
  const voicePath = path.join(root, 'voice', 'intro.voice.json');
  const original = await readFile(voicePath, 'utf8');
  const doc = JSON.parse(original);
  const file = `voice/${randomUUID()}.wav`;
  const wav = impulseRecording();
  await writeFile(path.join(root, file), wav, { flag: 'wx' });
  try {
    doc.sentences[0].state = 'ready';
    doc.sentences[0].audio = { file, duration: 1, sha256: createHash('sha256').update(wav).digest('hex') };
    await writeFile(voicePath, JSON.stringify(doc));
    await page.getByRole('button', { name: /部门\/员工切换/ }).click();
    await page.locator('.org-emp-card button.org-emp-main', { hasText: '视频导演' }).first().click();
    await page.locator('.vw-node[data-node-id="node_voice"]').press('Enter');
    const editor = page.locator('.vw-voice-ed');
    const waveform = editor.getByRole('img', { name: '音频采样波形' });
    await expect(waveform).toBeVisible();
    const pathData = await waveform.locator('path').getAttribute('d');
    const peaks = Array.from(pathData!.matchAll(/v([\d.e+-]+)/g), m => Number(m[1]));
    expect(peaks).toHaveLength(96);
    expect(peaks.slice(0, 40).every(peak => peak === 0)).toBe(true);
    expect(Math.max(...peaks.slice(44, 53))).toBeGreaterThan(0.5);
    await editor.locator('.vw-voice-seg').nth(1).click();
    await expect(waveform).toHaveCount(0);
    await expect(editor.getByText('波形未加载', { exact: true })).toBeVisible();
    await page.keyboard.press('Escape');
    await page.locator('.titlebar [role="tab"]', { hasText: '导演台' }).click();
    const clip = page.locator('.vw-dir-clip.is-voice');
    await expect(clip.getByRole('img', { name: '音频采样波形' })).toBeVisible();
  } finally {
    await writeFile(voicePath, original);
    await unlink(path.join(root, file));
  }
});
