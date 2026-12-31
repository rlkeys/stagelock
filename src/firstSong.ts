import { useCallback, useEffect, useState } from "react";
import { engine } from "./engine.ts";
import { usePolled } from "./polling.ts";
import { live, mixer, sequence, useTransport } from "./status.ts";
import { useActions } from "./ui.tsx";

/** Songs whose outputs were being chosen on a panel that is gone. */
export async function dropDrafts() {
  const { entries } = await engine.sequenceStatus();
  // The song may be gone too.
  await Promise.allSettled(
    entries.filter(({ draft }) => draft).map(({ id }) => engine.removeSong(id)),
  );
}

/** Keeps a song ready for Play whenever the engine is empty, such as when the app starts. */
export function useFirstSong(): {
  /** Another show took the place of the current one. */
  cueFirst: () => Promise<void>;
  /** This song has just entered the show. */
  cueIfEmpty: (id: number) => void;
} {
  const { run } = useActions();
  /** Placed in the empty engine as soon as it loads. */
  const [first, setFirst] = useState<number | null>(null);
  const ready = usePolled(sequence, ({ entries }) =>
    entries.some(({ id, state }) => id === first && state === "ready"),
  );
  const song = useTransport("song");
  const state = useTransport("state");

  const cueFirst = useCallback(async () => {
    // Otherwise the song that has just left the engine would seem to be there.
    await live.refresh();
    const { entries } = await engine.sequenceStatus();
    setFirst(entries.find(({ draft }) => !draft)?.id ?? null);
  }, []);

  useEffect(() => {
    // The show of the last session, or the one that was already there before reloading the screen.
    void run(async () => {
      await dropDrafts();
      await cueFirst();
    });
  }, [run, cueFirst]);

  useEffect(() => {
    // Until the state is known, a song may be playing.
    if (first === null || state === null || (song === null && !ready)) {
      return;
    }
    setFirst(null);
    // Another song may have been placed there in the meantime.
    if (song === null) {
      void run(async () => {
        await engine.goToSong(first);
        await Promise.all([sequence, live, mixer].map((polled) => polled.refresh()));
      });
    }
  }, [first, ready, song, state, run]);

  return { cueFirst, cueIfEmpty: (id) => setFirst(song === null ? id : null) };
}
