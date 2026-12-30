import { useState } from "react";

/** How this operator likes to work, kept on this computer. The first option is the default. */
export function usePreference<T extends string>(
  name: string,
  options: readonly [T, ...T[]],
): [T, (chosen: T) => void] {
  const [value, setValue] = useState(() => {
    const stored = localStorage.getItem(name);
    return options.find((option) => option === stored) ?? options[0];
  });
  return [
    value,
    (chosen) => {
      localStorage.setItem(name, chosen);
      setValue(chosen);
    },
  ];
}
