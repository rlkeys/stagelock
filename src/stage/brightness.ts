import { useEffect, useState } from "react";

const KEY = "brightness";
export const MIN_BRIGHTNESS = 50;
export const MAX_BRIGHTNESS = 140;

/** Of the app only, in percent: the screen of the computer may already be at its minimum. */
export function useBrightness(): [number, (percent: number) => void] {
  const [percent, setPercent] = useState(() => {
    const stored = Number(localStorage.getItem(KEY));
    return stored >= MIN_BRIGHTNESS && stored <= MAX_BRIGHTNESS ? stored : 100;
  });
  useEffect(() => {
    // Without a filter when it changes nothing, since it costs some work on every drawing.
    document.documentElement.style.filter = percent === 100 ? "" : `brightness(${percent}%)`;
  }, [percent]);
  return [
    percent,
    (percent) => {
      localStorage.setItem(KEY, String(percent));
      setPercent(percent);
    },
  ];
}
