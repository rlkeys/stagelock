import { useEffect, useRef } from "react";
import { engine } from "./engine.ts";
import { Stage } from "./stage/Stage.tsx";
import { show } from "./status.ts";
import { ActionsProvider, useActions } from "./ui.tsx";

export function App() {
  return (
    <ActionsProvider>
      <Screen />
    </ActionsProvider>
  );
}

function Screen() {
  useSaveShortcut();
  return <Stage />;
}

/** Ctrl+S saves the show and Ctrl+Shift+S asks where. */
function useSaveShortcut() {
  const { run } = useActions();
  const saving = useRef(false);
  useEffect(() => {
    const listener = async (event: KeyboardEvent) => {
      const { ctrlKey, metaKey, altKey, shiftKey, repeat, key } = event;
      if (!(ctrlKey || metaKey) || altKey || key.toLowerCase() !== "s") {
        return;
      }
      // Otherwise the WebView would offer to save the page.
      event.preventDefault();
      if (saving.current || repeat) {
        return;
      }
      saving.current = true;
      await run(() => engine.saveShow(shiftKey));
      await show.refresh();
      saving.current = false;
    };
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, [run]);
}
