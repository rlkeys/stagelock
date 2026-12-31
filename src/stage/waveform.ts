import { useEffect, useState } from "react";
import { type EntryStatus, engine, type SongWaveform } from "../engine.ts";

/** Waveform of a song. `null` while it is not known. */
export function useWaveform(entry: EntryStatus | undefined): SongWaveform | null {
  const [found, setFound] = useState<{ key: string; waveform: SongWaveform } | null>(null);
  const id = entry?.id;
  const key = entry?.drawable ? `${id} ${entry.seconds}` : null;
  useEffect(() => {
    if (key === null || id === undefined) {
      setFound(null);
      return;
    }
    let wanted = true;
    engine.songWaveform(id).then(
      (waveform) => wanted && setFound({ key, waveform }),
      // The song is gone.
      () => {},
    );
    return () => {
      wanted = false;
    };
  }, [key, id]);
  return found && found.key === key ? found.waveform : null;
}

/** Between two reads of the position. */
const WINDOW_SECONDS = 0.07;

/** Loudness of a track at a position, from 0 to 1, as it was recorded. */
export function levelAt(
  { peaksPerSecond, tracks }: SongWaveform,
  name: string,
  seconds: number,
): number {
  const peaks = tracks.find((track) => track.name === name)?.peaks ?? [];
  const end = Math.floor(seconds * peaksPerSecond) + 1;
  const start = Math.max(0, end - Math.ceil(WINDOW_SECONDS * peaksPerSecond));
  return Math.max(0, ...peaks.slice(start, end)) / 255;
}
