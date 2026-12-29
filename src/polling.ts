import { useRef, useState, useSyncExternalStore } from "react";

export interface Polled<T> {
  subscribe: (listener: () => void) => () => void;
  get: () => T | null;
  error: () => unknown;
  /** Reads right away, without waiting for the next turn. */
  refresh: () => Promise<void>;
}

/**
 * Follows a status of the backend while someone is watching. The next read only starts after the
 * previous one ends, so a slow backend never piles up requests.
 */
export function createPolled<T>(read: () => Promise<T>, interval: number): Polled<T> {
  const listeners = new Set<() => void>();
  let value: T | null = null;
  let error: unknown = null;
  let started = 0;
  let applied = 0;
  let stopLoop: (() => void) | null = null;

  async function refresh() {
    started += 1;
    const turn = started;
    let result: { value: T } | { error: unknown };
    try {
      result = { value: await read() };
    } catch (cause) {
      result = { error: cause };
    }
    if (turn < applied) {
      return; // A newer read has already answered.
    }
    applied = turn;
    if ("value" in result) {
      value = result.value;
      error = null;
    } else {
      error = result.error;
    }
    for (const listener of listeners) {
      listener();
    }
  }

  function startLoop() {
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const turn = async () => {
      await refresh();
      if (!stopped) {
        timer = setTimeout(turn, interval);
      }
    };
    void turn();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }

  return {
    subscribe: (listener) => {
      listeners.add(listener);
      stopLoop ??= startLoop();
      return () => {
        listeners.delete(listener);
        if (listeners.size === 0) {
          stopLoop?.();
          stopLoop = null;
        }
      };
    },
    get: () => value,
    error: () => error,
    refresh,
  };
}

/** `select` must return a primitive or a part of the status, never a new object. */
export function usePolled<T, S>(polled: Polled<T>, select: (value: T) => S): S | null {
  return useSyncExternalStore(polled.subscribe, () => {
    const value = polled.get();
    return value === null ? null : select(value);
  });
}

/**
 * Sends one value at a time, skipping the ones replaced while waiting: an old fader position never
 * arrives after a newer one. The promise ends when there is nothing left to send.
 */
export function latestOnly<T>(send: (value: T) => Promise<unknown>): (value: T) => Promise<void> {
  let next: { value: T } | null = null;
  let running: Promise<void> | null = null;

  async function drain() {
    try {
      while (next) {
        const { value } = next;
        next = null;
        await send(value);
      }
    } finally {
      next = null;
      running = null;
    }
  }

  return (value) => {
    next = { value };
    running ??= drain();
    return running;
  };
}

/**
 * A control that shows what the operator chose until the backend confirms it. `send` is the one
 * from the first render: give the component a `key` with whatever it depends on.
 */
export function useDraft<T>(
  confirmed: T,
  send: (value: T) => Promise<unknown>,
  settle: () => Promise<unknown>,
): [T, (value: T) => Promise<void>] {
  const [draft, setDraft] = useState<{ value: T } | null>(null);
  const [push] = useState(() => latestOnly(send));
  const last = useRef<object | null>(null);

  async function change(value: T) {
    const mine = { value };
    last.current = mine;
    setDraft(mine);
    try {
      await push(value);
    } finally {
      if (last.current === mine) {
        await settle();
        setDraft((current) => (current === mine ? null : current));
      }
    }
  }

  return [draft ? draft.value : confirmed, change];
}
