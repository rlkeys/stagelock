import { useEffect, useState } from "react";
import { AudioDevices } from "./AudioDevices.tsx";
import { type EngineInfo, fetchEngineInfo } from "./engine.ts";

type Status =
  { kind: "loading" } | { kind: "ready"; info: EngineInfo } | { kind: "error"; message: string };

export function App() {
  const [status, setStatus] = useState<Status>({ kind: "loading" });

  useEffect(() => {
    fetchEngineInfo().then(
      (info) => setStatus({ kind: "ready", info }),
      (error: unknown) => setStatus({ kind: "error", message: String(error) }),
    );
  }, []);

  return (
    <main className="flex min-h-screen flex-col gap-10 bg-black p-10 text-white">
      <h1 className="font-bold text-4xl">StageLock</h1>
      <EngineStatus status={status} />
      <AudioDevices />
    </main>
  );
}

function EngineStatus({ status }: { status: Status }) {
  switch (status.kind) {
    case "loading":
      return <p className="text-2xl text-neutral-300">Conectando ao motor de áudio…</p>;
    case "error":
      return (
        <p role="alert" className="text-2xl text-red-400">
          O motor de áudio não respondeu: {status.message}
        </p>
      );
    case "ready":
      return (
        <section className="flex flex-col gap-4 text-2xl">
          <p className="font-semibold text-green-400">Motor de áudio pronto</p>
          <p>Backends: {status.info.audioHosts.join(", ")}</p>
          <p className="text-neutral-300">Versão {status.info.version}</p>
        </section>
      );
  }
}
