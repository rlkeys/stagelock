// Stability test of the release app with a real interface (Windows only). See docs/manual-tests.md.
//
// Starts the release executable and drives it through the remote debugging port of the WebView, so
// the app under test is exactly the one that goes on stage. Everything it plays is very quiet.

import { spawn } from "node:child_process";
import {
  appendFileSync,
  closeSync,
  copyFileSync,
  existsSync,
  fsyncSync,
  mkdirSync,
  openSync,
  readFileSync,
  readSync,
  rmSync,
  writeFileSync,
  writeSync,
} from "node:fs";
import { cpus } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { parseArgs } from "node:util";
import { isMainThread, Worker, workerData } from "node:worker_threads";

const ROOT = resolve(import.meta.dirname, "..");
const WORK = join(ROOT, "src-tauri", "target", "acceptance");
const PORT = 9333;
const STEMS = 12;
const SONG_SECONDS = 120;
const POLL_MS = 1000;
const ACTION_MS = 15_000;
const HOLD_MS = 6000;
/** With the next song loaded, memory is always the same: only then is it measured. */
const SETTLE_MS = 5000;
const MEMORY_GROWTH_MB = { app: 20, webview: 50 };
const MIN_MEMORY_SAMPLES = 16;
/** Comparison with REAPER: the most tracks a song can have, already at the rate of the output. */
const LARGEST = { stems: 32, seconds: 40, rate: 48_000, bits: 24, peak: 800 };
const COMPARED_SECONDS = 30;
const ROUNDS = 3;

function loadDisk() {
  const path = join(WORK, "disk-load.bin");
  const chunk = Buffer.alloc(4 << 20, 1);
  for (;;) {
    const file = openSync(path, "w+");
    for (let i = 0; i < 64; i++) {
      writeSync(file, chunk);
    }
    fsyncSync(file);
    for (let i = 0; i < 64; i++) {
      readSync(file, chunk, 0, chunk.length, i * chunk.length);
    }
    closeSync(file);
  }
}

/** Only writes, never stopping: the worst case found for reading from the same disk. */
function writeDisk() {
  const chunk = Buffer.alloc(4 << 20, 1);
  const file = openSync(join(WORK, "disk-load.bin"), "w");
  for (let i = 0; ; i = (i + 1) % 256) {
    writeSync(file, chunk, 0, chunk.length, i * chunk.length);
    if (i === 255) {
      fsyncSync(file);
    }
  }
}

async function main() {
  const { values: options } = parseArgs({
    options: {
      device: { type: "string" },
      rate: { type: "string", default: "48000" },
      buffer: { type: "string" },
      minutes: { type: "string", default: "120" },
      "load-minutes": { type: "string", default: "30" },
      disconnect: { type: "boolean", default: false },
      reaper: { type: "string" },
      app: {
        type: "string",
        default: join(ROOT, "src-tauri", "target", "release", "rl-stagelock.exe"),
      },
    },
  });
  if (options.reaper && !options.device?.startsWith("asio:")) {
    console.error('--reaper needs an ASIO interface: --device "asio:<driver>"');
    process.exitCode = 1;
    return;
  }
  if (process.platform !== "win32" || !existsSync(options.app)) {
    console.error("Needs Windows and the release app: pnpm tauri build --no-bundle");
    process.exitCode = 1;
    return;
  }

  mkdirSync(WORK, { recursive: true });
  const stamp = new Date().toISOString().replaceAll(":", "-").slice(0, 19);
  const report = new Report(join(WORK, `${stamp}.log`));
  let interrupted = false;
  process.on("SIGINT", () => {
    interrupted = true;
  });

  if (options.reaper) {
    try {
      await compare(options, report, () => interrupted);
    } catch (error) {
      report.problem(describe(error));
    }
    report.finish();
    return;
  }

  const app = await App.start(options.app);
  try {
    if (!options.device) {
      const { devices, issues } = await app.invoke("list_audio_devices");
      for (const { id, name, maxOutputChannels, sampleRates, bufferSize } of devices) {
        const { min, max, preferred, step } = bufferSize ?? {};
        console.log(
          `${id}  ${name} (${maxOutputChannels} outputs; ${sampleRates.join(", ")} Hz; ` +
            `buffer ${min} to ${max}, preferred ${preferred}, step ${step})`,
        );
      }
      for (const { device, message } of issues) {
        console.log(`${device ?? "?"}: ${describe(message)}`);
      }
      console.log("Choose one with --device");
      return;
    }
    const output = await app.invoke("open_output", {
      request: {
        deviceId: options.device,
        sampleRate: Number(options.rate),
        bufferFrames: options.buffer ? Number(options.buffer) : null,
      },
    });
    report.line(`Output: ${JSON.stringify(output)}`);
    const show = await Show.start(app, output, report);
    if (options.disconnect) {
      await testDisconnection(show, () => interrupted);
    } else {
      const plain = Number(options.minutes);
      const loaded = Number(options["load-minutes"]);
      await show.run("without load", plain, () => interrupted);
      if (loaded > 0 && !interrupted) {
        const stopLoad = startLoad();
        try {
          await show.run("CPU and disk under load", loaded, () => interrupted);
        } finally {
          await stopLoad();
        }
      }
      show.judgeMemory();
    }
    if (interrupted) {
      report.problem("interrupted before the end");
    }
  } catch (error) {
    report.problem(describe(error));
  } finally {
    await app.close(report);
    if (options.device || report.problems > 0) {
      report.finish();
    }
  }
}

/** Keeps one core free, as the songs still have to load. */
function startLoad() {
  return startJobs(["disk", ...Array(Math.max(1, cpus().length - 2)).fill("cpu")]);
}

function startJobs(jobs) {
  const workers = jobs.map((job) => new Worker(import.meta.filename, { workerData: job }));
  return async () => {
    await Promise.all(workers.map((worker) => worker.terminate()));
    rmSync(join(WORK, "disk-load.bin"), { force: true });
  };
}

class Report {
  problems = 0;
  #start = Date.now();
  #path;

  constructor(path) {
    this.#path = path;
  }

  line(text) {
    const time = new Date(Date.now() - this.#start).toISOString().slice(11, 19);
    console.log(`${time}  ${text}`);
    appendFileSync(this.#path, `${time}  ${text}\n`);
  }

  problem(text) {
    this.problems += 1;
    this.line(`PROBLEM: ${text}`);
  }

  finish() {
    this.line(this.problems === 0 ? "PASSED" : `FAILED: ${this.problems} problem(s)`);
    console.log(`Report: ${this.#path}`);
    process.exitCode = this.problems === 0 ? 0 : 1;
  }
}

/** Errors of the backend are a `Message`, not an `Error`. */
function describe(error) {
  return error instanceof Error ? error.message : JSON.stringify(error);
}

class App {
  #process;
  #socket;
  #pending = new Map();
  #lastId = 0;

  static async start(path) {
    const app = new App();
    const data = join(WORK, "data");
    rmSync(data, { recursive: true, force: true });
    // Detached, so that Ctrl+C here never ends it with the output open.
    app.#process = spawn(path, [], {
      detached: true,
      stdio: "ignore",
      env: {
        ...process.env,
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${PORT}`,
        // Its own profile: an app already open would keep the port closed.
        WEBVIEW2_USER_DATA_FOLDER: join(WORK, "webview"),
        // Never the show of the operator, nor the one left by the previous test.
        STAGELOCK_DATA_DIR: data,
      },
    });
    await app.#connect();
    return app;
  }

  get pid() {
    return this.#process.pid;
  }

  get ended() {
    return this.#process.exitCode !== null || this.#process.signalCode !== null;
  }

  async #connect() {
    const deadline = Date.now() + 30_000;
    let page;
    while (!page) {
      if (this.ended || Date.now() > deadline) {
        throw new Error("the app did not open its debugging port");
      }
      await sleep(300);
      const targets = await fetch(`http://127.0.0.1:${PORT}/json`).then(
        (response) => response.json(),
        () => [],
      );
      page = targets.find(({ type, url }) => type === "page" && url.includes("tauri.localhost"));
    }
    this.#socket = new WebSocket(page.webSocketDebuggerUrl);
    this.#socket.onmessage = ({ data }) => {
      const { id, result, error } = JSON.parse(data);
      this.#pending.get(id)?.({ result, error });
      this.#pending.delete(id);
    };
    this.#socket.onclose = () => {
      for (const settle of this.#pending.values()) {
        settle({ error: { message: "the app closed the connection" } });
      }
      this.#pending.clear();
    };
    await new Promise((done, fail) => {
      this.#socket.onopen = done;
      this.#socket.onerror = () => fail(new Error("could not connect to the app"));
    });
    // The page exists before it can take commands.
    while (!(await this.invoke("engine_info").catch(() => null))) {
      if (this.ended || Date.now() > deadline) {
        throw new Error("the app is not taking commands");
      }
      await sleep(300);
    }
  }

  /** Runs several commands at once and returns their results in order. */
  async invokeAll(...commands) {
    if (this.#socket.readyState !== WebSocket.OPEN) {
      throw new Error("the app closed the connection");
    }
    const call = `Promise.all(${JSON.stringify(commands)}.map(([name, args]) =>
      window.__TAURI_INTERNALS__.invoke(name, args)))
      .then((ok) => ({ ok }), (failure) => ({ failure }))`;
    const id = ++this.#lastId;
    const answer = new Promise((settle) => this.#pending.set(id, settle));
    const params = { expression: call, awaitPromise: true, returnByValue: true };
    this.#socket.send(JSON.stringify({ id, method: "Runtime.evaluate", params }));
    const timeout = sleep(
      30_000,
      { error: { message: "the app did not answer in 30 s" } },
      {
        ref: false,
      },
    );
    const { result, error } = await Promise.race([answer, timeout]);
    this.#pending.delete(id);
    if (error || result.exceptionDetails) {
      throw new Error(error?.message ?? result.exceptionDetails.text);
    }
    const { ok, failure } = result.result.value;
    if (failure) {
      throw failure;
    }
    return ok;
  }

  async invoke(name, args = {}) {
    const [result] = await this.invokeAll([name, args]);
    return result;
  }

  /** Private memory of the app and of its WebView processes, in MB. */
  async memory() {
    const query =
      "Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,PrivatePageCount,Name | ConvertTo-Json -Compress";
    const processes = JSON.parse(await run("powershell", ["-NoProfile", "-Command", query]));
    const family = new Set([this.pid]);
    let webview = 0;
    for (let size = 0; size !== family.size; ) {
      size = family.size;
      for (const { ProcessId, ParentProcessId, Name } of processes) {
        if (family.has(ParentProcessId) && Name === "msedgewebview2.exe") {
          family.add(ProcessId);
        }
      }
    }
    let app = 0;
    for (const { ProcessId, PrivatePageCount } of processes) {
      if (ProcessId === this.pid) {
        app = PrivatePageCount / 1e6;
      } else if (family.has(ProcessId)) {
        webview += PrivatePageCount / 1e6;
      }
    }
    return { app, webview };
  }

  /** Never ends the process by force: the driver could get stuck with a sound (task 1.6b). */
  async close(report) {
    if (this.ended) {
      return;
    }
    try {
      const { state } = await this.invoke("output_status");
      if (state !== "closed") {
        await this.invoke("stop").catch(() => {});
        await sleep(500);
        await this.invoke("close_output");
      }
    } catch (error) {
      report.problem(`could not close the output: ${describe(error)}`);
    }
    this.#socket.close();
    await run("taskkill", ["/PID", String(this.pid)]).catch(() => {});
    for (let i = 0; i < 100 && !this.ended; i++) {
      await sleep(100);
    }
    if (!this.ended) {
      report.problem("the app did not close by itself; close its window");
      this.#process.unref();
    }
  }
}

function run(command, args) {
  return new Promise((done, fail) => {
    const child = spawn(command, args, { stdio: ["ignore", "pipe", "ignore"], windowsHide: true });
    let text = "";
    child.stdout.setEncoding("utf8").on("data", (part) => {
      text += part;
    });
    child.on("error", fail);
    child.on("close", (code) => (code === 0 ? done(text) : fail(new Error(`${command}: ${code}`))));
  });
}

/** Stereo stems at 44.1 kHz, so that loading them at 48 kHz also has to resample. */
const SHOW_SONG = { stems: STEMS, seconds: SONG_SECONDS, rate: 44_100, bits: 16, peak: 60 };

function createSong(name, frequency, { stems, seconds, rate, bits, peak } = SHOW_SONG) {
  const folder = join(WORK, name);
  const last = join(folder, `${stems - 1}.wav`);
  if (existsSync(last)) {
    return folder;
  }
  mkdirSync(folder, { recursive: true });
  const size = bits / 8;
  const bytes = seconds * rate * 2 * size;
  const wav = Buffer.alloc(44 + bytes);
  wav.write("RIFF", 0);
  wav.writeUInt32LE(36 + bytes, 4);
  wav.write("WAVEfmt ", 8);
  wav.writeUInt32LE(16, 16);
  wav.writeUInt16LE(1, 20);
  wav.writeUInt16LE(2, 22);
  wav.writeUInt32LE(rate, 24);
  wav.writeUInt32LE(rate * 2 * size, 28);
  wav.writeUInt16LE(2 * size, 32);
  wav.writeUInt16LE(bits, 34);
  wav.write("data", 36);
  wav.writeUInt32LE(bytes, 40);
  for (let frame = 0; frame < seconds * rate; frame++) {
    const sample = Math.round(Math.sin((frame * frequency * 2 * Math.PI) / rate) * peak);
    wav.writeIntLE(sample, 44 + frame * 2 * size, size);
    wav.writeIntLE(sample, 44 + (frame * 2 + 1) * size, size);
  }
  const first = join(folder, "0.wav");
  writeFileSync(first, wav);
  for (let stem = 1; stem < stems; stem++) {
    copyFileSync(first, join(folder, `${stem}.wav`));
  }
  return folder;
}

const isReady = (entry) => entry?.state === "ready";

/** An endless show: two songs that follow each other, each one loaded again while the other plays. */
class Show {
  changes = 0;
  actions = 0;
  refused = new Map();
  memory = [];
  #app;
  #report;
  #rate;
  #lastOutput;
  #current = null;
  #failures = 0;
  #frames = 0;
  #clipped = 0;
  #stopped = false;
  #toneFault = null;
  #state = "open";
  #reconnections = 0;
  #readySince = null;
  #measured = false;

  static async start(app, output, report) {
    if (output.channels < 2) {
      throw new Error("the life tone needs an output of its own: use an interface with 2 or more");
    }
    const show = new Show();
    show.#app = app;
    show.#report = report;
    show.#rate = output.sampleRate;
    show.#lastOutput = output.channels - 1;
    report.line("Creating and loading the songs");
    for (const [name, frequency] of [
      ["song-a", 440],
      ["song-b", 550],
    ]) {
      await show.#append(createSong(name, frequency));
    }
    let entries = [];
    while (entries.length === 0 || !entries.every(isReady)) {
      await sleep(500);
      ({ entries } = await app.invoke("sequence_status"));
      const failed = entries.find(({ state }) => state.failed || state.needsRouting);
      if (failed) {
        throw failed.state;
      }
    }
    await app.invoke("set_show_click", {
      click: { gain: 0.005, muted: false, output: { mono: 0 } },
    });
    await app.invoke("set_life_tone", { settings: { output: show.#lastOutput, levelDb: -50 } });
    await app.invoke("go_to_song", { id: entries[0].id });
    show.#current = entries[0].id;
    await app.invoke("play");
    await sleep(2000);
    return show;
  }

  get app() {
    return this.#app;
  }

  get report() {
    return this.#report;
  }

  #append(folder) {
    const route = (index) => ({ mono: index % this.#lastOutput });
    const settings = (gain, output) => ({ gain, muted: false, solo: false, output });
    const change = { bar: 0, beat: 0, bpm: 120, beats: 4, unit: 4, gradual: false };
    return this.#app.invoke("insert_song", {
      index: Number.MAX_SAFE_INTEGER,
      folder,
      settings: {
        tracks: Array.from({ length: STEMS }, (_, i) => ({
          name: `${i}.wav`,
          settings: settings(1, route(i)),
        })),
        atEnd: "continue",
        tempo: { firstBeat: 0, changes: [change] },
        sampleRate: this.#rate,
      },
      draft: false,
    });
  }

  /** `live_status` also clears the level meters, so the ones on the screen miss some peaks. */
  async read() {
    const asked = performance.now();
    const [live, sequence, output, mixer, tone] = await this.#app.invokeAll(
      ["live_status", {}],
      ["sequence_status", {}],
      ["output_status", {}],
      ["mixer_status", {}],
      ["life_tone_status", {}],
    );
    const at = (asked + performance.now()) / 2;
    return { at, transport: live.transport, sequence, output, mixer, tone };
  }

  async run(name, minutes, interrupted) {
    this.#report.line(`Phase: ${name}, ${minutes} min`);
    const start = performance.now();
    const end = start + minutes * 60_000;
    let nextAction = start + ACTION_MS;
    let nextSummary = start + 300_000;
    let release = Number.POSITIVE_INFINITY;
    const first = await this.read();
    let status = first;
    while (performance.now() < end && !interrupted()) {
      await sleep(POLL_MS);
      status = await this.read();
      const now = performance.now();
      this.#check(status);
      await this.#follow(status);
      if (now >= release) {
        release = Number.POSITIVE_INFINITY;
        await this.#attempt("release_repeat");
      } else if (now >= nextAction && status.transport.state === "playing") {
        nextAction = now + ACTION_MS;
        if (await this.#act(status)) {
          release = now + HOLD_MS;
        }
      }
      if (now >= nextSummary) {
        nextSummary += 300_000;
        this.#summary(status);
      }
    }
    if (status !== first) {
      const frames = status.transport.deviceFrames - first.transport.deviceFrames;
      const ppm = (frames / this.#rate / ((status.at - first.at) / 1000) - 1) * 1e6;
      this.#report.line(`Clock: ${ppm.toFixed(0)} ppm from the computer's`);
    }
    this.#summary(status);
    if ((status.output.health?.worstLoad ?? 0) >= 0.5) {
      this.#report.problem("a callback used half of the deadline or more");
    }
  }

  #summary({ output }) {
    const { health } = output;
    const memory = this.memory.at(-1);
    this.#report.line(
      `${this.changes} song changes, ${this.actions} actions, ` +
        (health
          ? `${health.late} late, ${health.driverXruns} xruns, ` +
            `worst load ${(health.worstLoad * 100).toFixed(1)}%, latency ${health.latencyMs?.toFixed(1)} ms`
          : "no output") +
        (memory
          ? `, app ${memory.app.toFixed(0)} MB, WebView ${memory.webview.toFixed(0)} MB`
          : ""),
    );
    if (this.refused.size > 0) {
      const list = [...this.refused].map(([reason, count]) => `${count}x ${reason}`);
      this.#report.line(`Refused commands: ${list.join("; ")}`);
    }
  }

  #check({ transport, output, mixer, tone }) {
    const { health } = output;
    if (output.state !== this.#state || output.reconnections !== this.#reconnections) {
      this.#state = output.state;
      this.#reconnections = output.reconnections;
      this.#report.problem(`output ${output.state}: ${JSON.stringify(output.lastError)}`);
    }
    if (health) {
      const failures = health.late + health.driverXruns + health.overDeadline + health.lostErrors;
      if (failures > this.#failures) {
        this.#report.problem(`audio glitch: ${JSON.stringify(health)}`);
      }
      this.#failures = failures;
    }
    if (transport.deviceFrames <= this.#frames) {
      this.#report.problem("the master clock did not advance");
    }
    this.#frames = transport.deviceFrames;
    const clipped = mixer.clippedSamples.reduce((sum, count) => sum + count, 0);
    if (clipped > this.#clipped) {
      this.#report.problem(`${clipped - this.#clipped} clipped samples`);
    }
    this.#clipped = clipped;
    const fault = tone.fault ?? (tone.sounding ? null : "silent");
    if (fault !== this.#toneFault && fault) {
      this.#report.problem(`life tone: ${fault}`);
    }
    this.#toneFault = fault;
  }

  /** Keeps the queue filled and measures the memory once per song. */
  async #follow({ transport, sequence }) {
    const { entries, current } = sequence;
    const index = entries.findIndex(({ id }) => id === current);
    const next = entries[index + 1];
    if (current !== this.#current) {
      this.changes += 1;
      this.#current = current;
      this.#readySince = null;
      this.#measured = false;
      // Removing it first takes the song out of memory, so it is really loaded again.
      for (const { id, folder } of entries.slice(0, index)) {
        await this.#app.invoke("remove_song", { id });
        await this.#append(folder);
      }
      return;
    }
    const stopped = transport.state !== "playing";
    if (stopped && !this.#stopped) {
      this.#report.problem(`the show ${transport.state} by itself, next: ${describe(next?.state)}`);
    }
    this.#stopped = stopped;
    if (!isReady(next)) {
      return;
    }
    if (stopped) {
      await this.#app.invoke("go_to_song", { id: next.id });
      await this.#app.invoke("play");
      return;
    }
    this.#readySince ??= performance.now();
    if (!this.#measured && performance.now() - this.#readySince > SETTLE_MS) {
      this.#measured = true;
      this.memory.push(await this.#app.memory());
    }
  }

  /** Returns true if a section is on hold and has to be released. */
  async #act({ transport, sequence }) {
    const { song, songFrames } = transport;
    const place = (from, to) => Math.floor(songFrames * (from + Math.random() * (to - from)));
    const action = this.actions % 10;
    this.actions += 1;
    switch (action) {
      case 0:
        await this.#attempt("jump_to_bar_of", { song, frame: place(0, 0.8) });
        break;
      case 1:
        return this.#attempt("hold_bars", { song, bars: 2, moment: "bar" });
      case 2:
        await this.#attempt("pause");
        await this.#attempt("seek", { song, frame: place(0, 0.8) });
        await this.#attempt("play");
        break;
      case 3:
        await this.#attempt("jump_bars", { song, bars: -4, moment: "bar" });
        break;
      case 4:
        await this.#attempt("stop");
        await sleep(300);
        await this.#attempt("play");
        break;
      case 5:
        await this.#attempt("jump_bars", { song, bars: 4, moment: "bar" });
        break;
      case 6:
        await this.#attempt("jump_bars", { song, bars: -1, moment: "beat" });
        break;
      case 7:
        return this.#attempt("hold_bars", { song, bars: 1, moment: "beat" });
      case 8:
        await this.#attempt("jump_bars", { song, bars: 1, moment: "beat" });
        break;
      default: {
        // Close to the end, to change songs more often.
        const index = sequence.entries.findIndex(({ id }) => id === sequence.current);
        if (isReady(sequence.entries[index + 1]) && this.#measured) {
          await this.#attempt("jump_to_bar_of", { song, frame: place(0.9, 0.95) });
        }
      }
    }
    return false;
  }

  /** The engine may rightly refuse, such as a jump too close to the end of the song. */
  async #attempt(command, args) {
    try {
      await this.#app.invoke(command, args);
      return true;
    } catch (error) {
      if (error instanceof Error) {
        throw error;
      }
      const reason = `${command}: ${error.code ?? describe(error)}`;
      this.refused.set(reason, (this.refused.get(reason) ?? 0) + 1);
      return false;
    }
  }

  /** Compares the last quarter with the second one: the first includes what is allocated once. */
  judgeMemory() {
    const count = this.memory.length;
    if (count < MIN_MEMORY_SAMPLES) {
      this.#report.line(`Memory NOT judged: only ${count} measurements, the test was too short`);
      return;
    }
    const quarter = Math.floor(count / 4);
    for (const [part, limit] of Object.entries(MEMORY_GROWTH_MB)) {
      const middle = (samples) => {
        const sorted = samples.map((sample) => sample[part]).sort((a, b) => a - b);
        return sorted[Math.floor(sorted.length / 2)];
      };
      const before = middle(this.memory.slice(quarter, quarter * 2));
      const after = middle(this.memory.slice(-quarter));
      const text = `${part} memory: ${before.toFixed(0)} MB -> ${after.toFixed(0)} MB`;
      if (after - before > limit) {
        this.#report.problem(`${text}, more than the ${limit} MB allowed`);
      } else {
        this.#report.line(text);
      }
    }
  }
}

/** Someone unplugs the interface during the song and plugs it back. */
async function testDisconnection(show, interrupted) {
  const { app, report } = show;
  const until = async (what, seconds, condition) => {
    const deadline = Date.now() + seconds * 1000;
    while (Date.now() < deadline && !interrupted()) {
      const status = await show.read();
      if (condition(status)) {
        report.line(`OK: ${what}`);
        return;
      }
      await sleep(200);
    }
    throw new Error(`did not happen: ${what}`);
  };
  const silenced = ({ tone }) => tone.fault === "outputLost" && !tone.sounding;

  await until("song and life tone playing", 5, ({ transport, tone }) => {
    return transport.state === "playing" && tone.sounding;
  });
  report.line(">>> UNPLUG the interface now");
  await until("the output was lost and the life tone stopped", 120, (status) => {
    return status.output.state === "reconnecting" && silenced(status);
  });
  report.line(">>> PLUG the interface back in");
  await until("the output is back, with the song paused", 120, ({ output, transport }) => {
    return output.state === "open" && transport.state === "paused";
  });
  await sleep(5000);
  await until("the life tone is still silent", 1, silenced);
  await app.invoke("rearm_life_tone");
  await until("the life tone is back after the rearm", 5, ({ tone }) => {
    return tone.fault === null && tone.sounding;
  });
  await app.invoke("play");
  await until("the song is playing again", 5, ({ transport }) => transport.state === "playing");
}

/**
 * Plays the same song of 32 tracks in StageLock and in REAPER while another program writes to its
 * disk without stopping, and counts the glitches each one reports.
 */
async function compare(options, report, interrupted) {
  const { stems, seconds, bits } = LARGEST;
  report.line(`${stems} stereo tracks, ${bits} bits, ${COMPARED_SECONDS} s in each round`);
  const folder = createSong(`song-${stems}`, 440, LARGEST);
  const reaper = createReaperProject(folder, options, seconds);
  // The first time, REAPER reads the files whole to draw them.
  await playInReaper(reaper, 1, () => {});
  for (let round = 1; round <= ROUNDS && !interrupted(); round++) {
    const ours = await playInStageLock(folder, options, report);
    report.line(`Round ${round}, StageLock: ${ours}`);
    await dropFromCache(folder, stems);
    let stop;
    const theirs = await playInReaper(reaper, COMPARED_SECONDS, () => {
      stop = startJobs(["write"]);
    }).finally(() => stop?.());
    report.line(`Round ${round}, REAPER: ${theirs}`);
  }
}

async function playInStageLock(folder, options, report) {
  const app = await App.start(options.app);
  let stop;
  try {
    await app.invoke("open_output", {
      request: {
        deviceId: options.device,
        sampleRate: LARGEST.rate,
        bufferFrames: options.buffer ? Number(options.buffer) : null,
      },
    });
    const settings = { gain: 1, muted: false, solo: false, output: { pair: 0 } };
    const tracks = Array.from({ length: LARGEST.stems }, (_, i) => ({
      name: `${i}.wav`,
      settings,
    }));
    const id = await app.invoke("insert_song", {
      index: 0,
      folder,
      settings: { tracks, atEnd: "stop" },
      draft: false,
    });
    for (;;) {
      const [entry] = (await app.invoke("sequence_status")).entries;
      if (isReady(entry)) {
        break;
      }
      if (entry.state.failed || entry.state.needsRouting) {
        throw entry.state;
      }
      await sleep(200);
    }
    const { app: memory } = await app.memory();
    await app.invoke("go_to_song", { id });
    stop = startJobs(["write"]);
    await sleep(2000);
    const before = (await app.invoke("output_status")).health;
    await app.invoke("play");
    await sleep(COMPARED_SECONDS * 1000);
    const [{ health }, { transport }] = await app.invokeAll(
      ["output_status", {}],
      ["live_status", {}],
    );
    if (transport.state !== "playing") {
      report.problem(`StageLock is ${transport.state}`);
    }
    return (
      `${health.late - before.late} late callbacks, ` +
      `${health.driverXruns - before.driverXruns} xruns, ` +
      `worst load ${(health.worstLoad * 100).toFixed(1)}%, app with ${memory.toFixed(0)} MB`
    );
  } finally {
    await stop?.();
    await app.close(report);
  }
}

/** A project and settings of its own: those of the operator are not touched. */
function createReaperProject(folder, options, seconds) {
  const home = join(WORK, "reaper");
  mkdirSync(home, { recursive: true });
  const files = {
    executable: options.reaper,
    config: join(home, "reaper.ini"),
    project: join(home, "song.rpp"),
    script: join(home, "measure.lua"),
    result: join(home, "result.txt"),
  };
  const driver = options.device.replace(/^asio:/, "");
  writeFileSync(
    files.config,
    [
      "[REAPER]",
      // Without looking for plugins, which may take minutes.
      "vstpath64=",
      "verchk=0",
      "audiocloseinactive=0",
      "[audioconfig]",
      "mode=3",
      "asio_driver=1",
      `asio_driver_name="${driver}"`,
      "asio_output0=0",
      "asio_output1=1",
      "asio_srate=48000",
      "asio_srate_use=1",
      "",
    ].join("\r\n"),
  );
  const track = (_, i) => `  <TRACK
    NAME ${i}
    <ITEM
      POSITION 0
      LENGTH ${seconds}
      <SOURCE WAVE
        FILE "${join(folder, `${i}.wav`)}"
      >
    >
  >
`;
  const tracks = Array.from({ length: LARGEST.stems }, track).join("");
  writeFileSync(files.project, `<REAPER_PROJECT 0.1 "7.0"\n  SAMPLERATE 48000 1 0\n${tracks}>\n`);
  return files;
}

/** REAPER measures itself and closes by itself: it is never ended by force. */
async function playInReaper({ executable, config, project, script, result }, seconds, onStart) {
  rmSync(result, { force: true });
  writeFileSync(script, reaperScript(project, result, seconds));
  const child = spawn(executable, ["-nosplash", "-cfgfile", config, script], {
    stdio: "ignore",
  });
  const ended = new Promise((done, fail) => {
    child.on("error", fail);
    child.on("close", done);
  });
  onStart();
  const late = sleep((seconds + 90) * 1000, true, { ref: false });
  if ((await Promise.race([ended, late])) === true) {
    throw new Error("REAPER did not finish; close its window by hand");
  }
  if (!existsSync(result)) {
    throw new Error("REAPER did not measure anything");
  }
  const text = readFileSync(result, "utf8");
  if (text.startsWith("ERROR")) {
    throw new Error(`REAPER: ${text}`);
  }
  return text;
}

const reaperScript = (project, result, seconds) => `
reaper.Main_openProject([[noprompt:${project}]])
local audio, media, position = 0, 0, 0
local last_audio, last_media = reaper.GetUnderrunTime()
local asked, started, ready = nil, nil, reaper.time_precise()

local function write(text)
  reaper.OnStopButton()
  local file = io.open([[${result}]], "w")
  file:write(text)
  file:close()
  reaper.Main_OnCommand(40004, 0)
end

local function finish()
  local _, device = reaper.GetAudioDeviceInfo("IDENT_OUT", "")
  local _, buffer = reaper.GetAudioDeviceInfo("BSIZE", "")
  write(string.format("%d disk underruns, %d audio xruns, %.1f s played on %s, %s frames, %d tracks",
    media, audio, position, device, buffer, reaper.CountTracks(0)))
end

local function measure()
  local now = reaper.time_precise()
  -- The project has just been opened, and the driver takes a while to start.
  if not started then
    if not asked and now - ready > 2 then
      reaper.OnPlayButton()
      asked = now
    elseif asked and reaper.GetPlayPosition() > 0 then
      last_audio, last_media = reaper.GetUnderrunTime()
      started = now
    elseif asked and now - asked > 30 then
      return write("ERROR: it did not start to play")
    end
    return reaper.defer(measure)
  end
  local new_audio, new_media = reaper.GetUnderrunTime()
  if new_audio ~= last_audio then audio = audio + 1 end
  if new_media ~= last_media then media = media + 1 end
  last_audio, last_media = new_audio, new_media
  position = reaper.GetPlayPosition()
  if now - started >= ${seconds} then return finish() end
  reaper.defer(measure)
end

measure()
`;

/** Windows forgets a file it keeps in memory when it is opened without buffering. */
async function dropFromCache(folder, stems) {
  const open =
    "New-Object IO.FileStream([string]$_, [IO.FileMode]'Open', [IO.FileAccess]'Read', [IO.FileShare]'ReadWrite', 4096, [Enum]::ToObject([IO.FileOptions], 0x20000000))";
  const files = Array.from({ length: stems }, (_, i) => `'${join(folder, `${i}.wav`)}'`);
  await run("powershell", [
    "-NoProfile",
    "-Command",
    `$ErrorActionPreference='Stop'; ${files.join(",")} | ForEach-Object { (${open}).Dispose() }`,
  ]);
}

if (isMainThread) {
  await main();
} else if (workerData === "write") {
  writeDisk();
} else if (workerData === "disk") {
  loadDisk();
} else {
  for (;;) {
    Math.sqrt(Math.random());
  }
}
