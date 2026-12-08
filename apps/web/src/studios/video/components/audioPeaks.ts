export interface Envelope { peaks: Float32Array; duration: number }

export function extractAudioPeaks(buffer: Pick<AudioBuffer, 'duration' | 'length' | 'numberOfChannels' | 'getChannelData'>): Envelope {
  const peaks = new Float32Array(Math.min(8192, buffer.length));
  for (let channel = 0; channel < buffer.numberOfChannels; channel++) {
    const samples = buffer.getChannelData(channel);
    for (let bin = 0; bin < peaks.length; bin++) {
      const start = Math.floor(bin * samples.length / peaks.length);
      const end = Math.floor((bin + 1) * samples.length / peaks.length);
      let peak = peaks[bin]!;
      for (let i = start; i < end; i++) peak = Math.max(peak, Math.abs(samples[i]!));
      peaks[bin] = peak;
    }
  }
  return { duration: buffer.duration, peaks };
}

