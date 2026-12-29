import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { createPolled, latestOnly } from "./polling.ts";

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

function deferred<T>() {
  let resolve: (value: T) => void = () => {};
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

test("waits for the answer before asking again, and stops without listeners", async () => {
  const answers = [deferred<number>(), deferred<number>()];
  const read = vi.fn(() => answers[read.mock.calls.length - 1]?.promise ?? Promise.resolve(9));
  const polled = createPolled(read, 100);
  const stop = polled.subscribe(() => {});

  await vi.advanceTimersByTimeAsync(5000);
  expect(read).toHaveBeenCalledTimes(1);
  answers[0]?.resolve(1);
  await vi.advanceTimersByTimeAsync(100);
  expect(polled.get()).toBe(1);
  expect(read).toHaveBeenCalledTimes(2);

  stop();
  answers[1]?.resolve(2);
  await vi.advanceTimersByTimeAsync(5000);
  expect(read).toHaveBeenCalledTimes(2);
});

test("an old answer never replaces a newer one", async () => {
  const [old, recent] = [deferred<string>(), deferred<string>()];
  const read = vi.fn().mockReturnValueOnce(old.promise).mockReturnValueOnce(recent.promise);
  const polled = createPolled<string>(read, 100);

  const all = [polled.refresh(), polled.refresh()];
  recent.resolve("new");
  await vi.advanceTimersByTimeAsync(0);
  old.resolve("old");
  await Promise.all(all);
  expect(polled.get()).toBe("new");
});

test("keeps the last value after a failure and recovers", async () => {
  const read = vi.fn().mockResolvedValueOnce(1).mockRejectedValueOnce("down").mockResolvedValue(2);
  const polled = createPolled<number>(read, 100);

  await polled.refresh();
  await polled.refresh();
  expect([polled.get(), polled.error()]).toEqual([1, "down"]);
  await polled.refresh();
  expect([polled.get(), polled.error()]).toEqual([2, null]);
});

test("sends one value at a time and always the last one", async () => {
  const first = deferred<void>();
  const send = vi.fn((value: number) => (value === 1 ? first.promise : Promise.resolve()));
  const push = latestOnly(send);

  const all = [push(1), push(2), push(3)];
  expect(send.mock.calls).toEqual([[1]]);
  first.resolve();
  await Promise.all(all);
  expect(send.mock.calls).toEqual([[1], [3]]);
});

test("works again after a refused value", async () => {
  const send = vi.fn().mockRejectedValueOnce("refused").mockResolvedValue(null);
  const push = latestOnly<number>(send);

  await expect(push(1)).rejects.toBe("refused");
  await push(2);
  expect(send.mock.calls).toEqual([[1], [2]]);
});
