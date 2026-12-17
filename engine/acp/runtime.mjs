import { randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, readdirSync, renameSync, rmSync, rmdirSync, statSync, watch, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { RequestError } from '@agentclientprotocol/sdk/unstable';
import { alive, readAcpSettings, runtimeDir, writeJson } from './settings.mjs';

// T3 can launch a separate stdio adapter for each thread. A process-local
// counter alone would not bound the number of Pi workers. mkdir claims an
// empty slot; rename is the race between waking and replacing an idle owner.
// Never signal a foreign PID, or take a live, busy worker's slot.
function move(from, to) {
  try { renameSync(from, to); return true; }
  catch (error) { if (error.code === 'ENOENT') return false; throw error; }
}

export function claimWorker(limit) {
  const owner = `${process.pid}-${randomUUID()}`;
  const candidates = [];
  for (let index = 0; index < limit; index++) {
    const dir = join(runtimeDir(), `slot-${index}`);
    const marker = join(dir, owner);
    try {
      mkdirSync(dir, { mode: 0o700 });
      writeFileSync(marker, '', { flag: 'wx', mode: 0o600 });
      return new Lease(index, dir, marker);
    } catch (error) { if (error.code !== 'EEXIST') throw error; }
    try {
      const [entry] = readdirSync(dir);
      // An adapter killed between mkdir and creating its marker.
      if (!entry) {
        if (Date.now() - statSync(dir).mtimeMs > 10000) { rmdirSync(dir); index--; }
        continue;
      }
      const match = /^(\d+)-[a-f0-9-]+(?:\.idle\.(\d+))?$/.exec(entry);
      if (!match) continue;
      const idle = Number(match[2]);
      if (idle || !alive(Number(match[1]))) candidates.push({ index, dir, entry, idle: idle || 0 });
    } catch (error) {
      if (error.code !== 'ENOENT' && error.code !== 'ENOTEMPTY') throw error;
    }
  }
  for (const { index, dir, entry } of candidates.sort((a, b) => a.idle - b.idle)) {
    const marker = join(dir, owner);
    if (move(join(dir, entry), marker)) return new Lease(index, dir, marker);
  }
  throw RequestError.internalError(undefined, 'Piⁿ ACP worker limit reached. Wait for a turn to finish or raise the limit in Settings → Integrations.');
}

class Lease {
  constructor(index, dir, marker) {
    this.index = index;
    this.dir = dir;
    this.busy = this.marker = marker;
  }
  park(evicted) {
    const idle = `${this.busy}.idle.${Date.now()}`;
    // Reclaim promptly on another thread's takeover, even in a different
    // adapter process. The regular status tick covers missed events.
    try {
      this.watcher = watch(this.dir, { persistent: false }, () => {
        if (this.marker === idle && !existsSync(idle)) evicted();
      });
      this.watcher.on('error', () => this.watcher?.close());
    } catch { /* Some filesystems have no watch support. */ }
    if (move(this.busy, idle)) this.marker = idle;
  }
  wake(limit) {
    this.watcher?.close();
    if (this.index >= limit || !move(this.marker, this.busy)) return false;
    this.marker = this.busy;
    return true;
  }
  held(limit) { return this.index < limit && existsSync(this.marker); }
  release() {
    this.watcher?.close();
    try { rmSync(this.marker); rmdirSync(this.dir); }
    catch (error) { if (error.code !== 'ENOENT' && error.code !== 'ENOTEMPTY') throw error; }
  }
}

export function enabledSettings() {
  const settings = readAcpSettings();
  if (!settings.enabled) throw RequestError.invalidRequest(undefined, 'Piⁿ ACP is disabled in Settings → Integrations');
  return settings;
}

// Publish aggregate numbers only, never prompts, cwd, server addresses or keys.
// There is no resident service when no external client is connected.
export function trackConnection(sessions, stop) {
  const dir = runtimeDir();
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  const path = join(dir, `${process.pid}.json`);
  let previous;
  const tick = () => {
    let settings;
    try { settings = enabledSettings(); } catch { settings = null; }
    const sample = { workers: 0, busy: 0, rss: process.memoryUsage.rss() };
    for (const session of sessions.values()) {
      if (session.turn) sample.busy++;
      else session.releaseIfIdle(settings);
      if (session.rpc || session.compileTask) { sample.workers++; sample.rss += session.workerRss || 0; }
    }
    if (!settings && !sample.busy) return stop();
    if (previous?.workers !== sample.workers || previous.busy !== sample.busy || Math.abs(previous.rss - sample.rss) >= 1048576) {
      try { writeJson(path, sample); previous = sample; } catch { /* Stats are optional. */ }
    }
  };
  tick();
  const interval = setInterval(tick, 5000);
  interval.unref();
  return () => { clearInterval(interval); rmSync(path, { force: true }); };
}
