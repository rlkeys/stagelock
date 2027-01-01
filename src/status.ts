import { engine, type OutputRoute, type TransportStatus } from "./engine.ts";
import { createPolled, usePolled } from "./polling.ts";
import { suggestRoute } from "./units.ts";

/** Everything the screen shows comes from the backend, so reloading it loses nothing. */
/** Reading and drawing this uses more CPU than the audio. At 33 ms, much more than at 66. */
export const live = createPolled(engine.liveStatus, 66);
export const sequence = createPolled(engine.sequenceStatus, 300);
export const show = createPolled(engine.showStatus, 500);
export const output = createPolled(engine.outputStatus, 250);
export const mixer = createPolled(engine.mixerStatus, 500);
export const lifeTone = createPolled(engine.lifeToneStatus, 500);

export function useTransport<K extends keyof TransportStatus>(field: K): TransportStatus[K] | null {
  return usePolled(live, ({ transport }) => transport[field]);
}

/** Playing, or about to by itself. */
export function useRunning(): boolean {
  const state = useTransport("state");
  return state === "playing" || state === "waiting";
}

/** Channels of the open output; zero without one. */
export function useChannels(): number {
  return usePolled(output, ({ state, info }) => (state === "open" ? info?.channels : 0)) ?? 0;
}

const NO_NAMES: string[] = [];

/** Names the driver gives to the outputs in use, in order. */
export function useOutputNames(): string[] {
  return (
    usePolled(output, ({ state, info }) => (state === "open" ? info?.outputNames : null)) ??
    NO_NAMES
  );
}

/**
 * Suggests an output of the open interface, given the one used for the same thing in the previous
 * song, if any.
 */
export function useSuggestRoute(): (before: OutputRoute | undefined) => OutputRoute | null {
  const channels = useChannels();
  const tone = usePolled(lifeTone, ({ settings }) => settings?.output ?? null);
  return (before) => suggestRoute(before, channels, tone);
}
