import { type CSSProperties, type ReactNode, useEffect, useEffectEvent } from "react";

/** Goes on the buttons that open a popover: pressing one must not close it first. */
export const POPOVER_BUTTON = { "data-popover": true };

/**
 * Small panel under the button that opens it. Pressing anywhere else closes it, and that press
 * still counts: Stop must never need two.
 */
export function Popover({
  label,
  className,
  style,
  children,
  onClose,
}: {
  label: string;
  className: string;
  style?: CSSProperties;
  children: ReactNode;
  onClose: () => void;
}) {
  const onPress = useEffectEvent(({ target }: PointerEvent) => {
    if (!(target instanceof Element && target.closest("[data-popover]"))) {
      onClose();
    }
  });
  useEffect(() => {
    const listener = (event: PointerEvent) => onPress(event);
    window.addEventListener("pointerdown", listener);
    return () => window.removeEventListener("pointerdown", listener);
  }, []);
  return (
    <section
      {...POPOVER_BUTTON}
      aria-label={label}
      style={style}
      className={`z-30 flex max-h-[calc(100vh-60px)] flex-col overflow-y-auto rounded-panel bg-panel shadow-[0_0_0_1px_var(--color-off),0_16px_40px_#000b] ${className}`}
    >
      {children}
    </section>
  );
}

/** A name and its control. */
export function Line({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-h-7 items-center gap-2">
      <span className="mr-auto">{label}</span>
      {children}
    </div>
  );
}
