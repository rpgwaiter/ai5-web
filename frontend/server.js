// YU-NO Web Engine dev server
// - HTTP (8081): static frontend + wasm output + game-files version API
// - WebSocket at /ws on the same port: game file listing and binary
//   streaming from Games/YUNO/
//
// Protocol (client -> server, JSON text frames):
//   {type:'list'}                -> {type:'list', files:[{name,size}], dirs:[{name,count,size}]}
//   {type:'download', name}      -> {type:'download-start',name,size} + binary chunks
//                                    + {type:'progress',...}* + {type:'download-complete',name,size}
//   {type:'download-dir', name}  -> streams every file in a top-level directory,
//                                    one at a time, using the per-file messages above
//                                    (names are "DIR/FILE"), ending with {type:'dir-complete',name}
//   {type:'cancel'}              -> aborts the in-flight file and drops anything
//                                    still queued on this connection
//
// Downloads are serialized per connection: one file at a time, so binary chunks
// can be unambiguously attributed by the client. Backpressure uses a polling
// resume loop — the ws library does not emit 'drain' on the WebSocket object
// for the send direction, only on its internal Receiver.

import express from 'express';
import { WebSocketServer } from 'ws';
import { createReadStream, existsSync, readdirSync } from 'fs';
import { readdir, stat } from 'fs/promises';
import { createHash } from 'crypto';
import { fileURLToPath } from 'url';
import { dirname, join, resolve, sep } from 'path';

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);
// Locations and ports default to the in-repo layout; the NixOS service
// (nix/module.nix) overrides them via environment.
const GAMES_DIR = process.env.YUNO_GAME_DIR ?? join(__dirname, '..', 'Games', 'YUNO');
const WASM_DIR = process.env.WASM_DIR ?? join(__dirname, '..', 'wasm');
// YU-NO VGM rips for the on-page OPNA player test tool (vgm/, git-ignored).
const VGM_DIR = process.env.VGM_DIR ?? join(__dirname, '..', 'vgm');
// M86 modules + drum kit for native playback (Hoot set, git-ignored user
// data); the NixOS service overrides via environment like the others.
const HOOT_DIR = process.env.HOOT_DIR ?? join(__dirname, '..', 'Games', 'YUNO-pc98', 'hoot');
const PORT = Number(process.env.PORT ?? 8081);
const HOST = process.env.HOST ?? '0.0.0.0';

// Backpressure thresholds for streaming large archives
const WS_HIGH_WATER = 32 * 1024 * 1024;  // pause stream above 32 MB queued
const WS_LOW_WATER = 8 * 1024 * 1024;   // resume below 8 MB queued
const PROGRESS_INTERVAL = 512 * 1024;   // emit progress every 512 KB

const app = express();

// Static frontend
app.use(express.static(__dirname));
// WASM build output (flat dir, see LAYOUT.md)
app.use('/wasm', express.static(WASM_DIR));
// The user's msgothic.ttc (copied from a Windows install per ai5-sdl2's
// README), served when present so the page can mirror text.c's ENG face
// choice (face 1, MS PGothic). Absent -> 404 and the frontend falls back.
app.get('/fonts/msgothic.ttc', (_req, res) => {
  const p = join(GAMES_DIR, 'msgothic.ttc');
  if (existsSync(p)) res.sendFile(p);
  else res.status(404).end();
});
// Case-insensitive file lookup inside a game dir, for packs whose on-disk
// casing differs from the script's references (voice clips, SFX). The dir
// listings are cached — the packs are static while the page runs.
const gameDirListCache = new Map(); // root -> readdirSync listing
function fileIgnoreCaseIn(root, file) {
  let entries = gameDirListCache.get(root);
  if (entries === undefined) {
    try {
      entries = readdirSync(root);
      gameDirListCache.set(root, entries);
    } catch {
      return null;
    }
  }
  const lower = file.toLowerCase();
  for (const e of entries) if (e.toLowerCase() === lower) return join(root, e);
  return null;
}
// Fan-pack voice clips (docs/voice-lines.md): the script's names carry the
// pack's own casing (`VOICE_C\A854.wav`), and the pack mixes lowercase
// `0000.ogg` with uppercase `A###.ogg`/`B###.ogg` in VOICE_C — so match the
// file case-insensitively. Restricted to .ogg inside the three VOICE_* dirs.
app.get('/voice/:dir/:file', (req, res) => {
  const dir = req.params.dir.toUpperCase();
  if (!['VOICE_A', 'VOICE_B', 'VOICE_C'].includes(dir)) return res.status(404).end();
  const file = req.params.file;
  if (!/\.ogg$/i.test(file)) return res.status(404).end();
  // Express decodes params after matching, so %2F in the raw path becomes
  // a separator here; keep the joined path inside the voice dir.
  const root = join(GAMES_DIR, dir);
  const p = join(root, file);
  if (!resolve(p).startsWith(root + sep)) return res.status(404).end();
  if (existsSync(p)) return res.sendFile(p);
  const hit = fileIgnoreCaseIn(root, file);
  if (hit) return res.sendFile(hit);
  res.status(404).end();
});
// SFX effect clips: scripts reference `SFX\SFX###.WAV`; the files live in the
// game dir's SFX/ folder (lowercase .wav on disk), so match case-insensitively.
app.get('/sfx/:file', (req, res) => {
  const file = req.params.file;
  if (!/\.wav$/i.test(file)) return res.status(404).end();
  const root = join(GAMES_DIR, 'SFX');
  const p = join(root, file);
  if (!resolve(p).startsWith(root + sep)) return res.status(404).end();
  if (existsSync(p)) return res.sendFile(p);
  const hit = fileIgnoreCaseIn(root, file);
  if (hit) return res.sendFile(hit);
  res.status(404).end();
});

// M86 modules + drum kit for native playback (the game's music and the page's
// M86 player test tool): static module files plus a name listing for the track
// dropdown. VGM rips stay served for the calibration tooling.
app.use('/m86', express.static(HOOT_DIR));
app.use('/vgm', express.static(VGM_DIR));
app.get('/api/m86-list', async (_req, res) => {
  let files = [];
  try {
    files = (await readdir(HOOT_DIR)).filter((f) => f.toLowerCase().endsWith('.m86')).sort();
  } catch {
    // Directory missing (fresh checkout): empty list; the page falls back
    // to its local file picker.
  }
  res.json({ files });
});

// Game-files version: a fingerprint of everything the WebSocket server can
// hand out (relative paths, sizes, mtimes — never file contents), so the
// client knows when its IndexedDB cache should be re-checked against the
// server. The walk touches tens of thousands of files, so results are
// memoized briefly.
const VERSION_MEMO_MS = 5000;
let versionMemo = { at: 0, value: null };

// Build info for the page footer. Static serving has no build step, so the
// de-facto "version" is the newest mtime among the files the page loads
// (frontend sources + wasm output): any edit to a served file changes it,
// which is exactly what "am I running a new version?" needs to answer.
// Reported together with this process's uptime (a server restart shows even
// when no frontend file changed). Memoized: the footer polls nothing, but
// the endpoint may be hit on every reload.
const BUILD_MEMO_MS = 5000;
let buildMemo = { at: 0, value: null };
const SERVER_START_MS = Date.now();
async function buildInfo() {
  if (buildMemo.value !== null && Date.now() - buildMemo.at < BUILD_MEMO_MS) {
    return buildMemo.value;
  }
  let newest = 0;
  for (const root of [__dirname, WASM_DIR]) {
    let entries;
    try {
      entries = await readdir(root, { withFileTypes: true });
    } catch {
      continue; // missing dir (fresh checkout): skip
    }
    for (const e of entries) {
      if (!e.isFile() || !/\.(js|html|css|wasm)$/i.test(e.name)) continue;
      const s = await stat(join(root, e.name));
      if (s.mtimeMs > newest) newest = s.mtimeMs;
    }
  }
  buildMemo = { at: Date.now(), value: newest ? new Date(newest).toISOString() : null };
  return buildMemo.value;
}
app.get('/api/build-info', async (_req, res) => {
  try {
    res.json({ code: await buildInfo(), serverUpMs: Date.now() - SERVER_START_MS });
  } catch (err) {
    res.status(500).json({ error: err.message });
  }
});

async function gameFilesVersion() {
  if (versionMemo.value !== null && Date.now() - versionMemo.at < VERSION_MEMO_MS) {
    return versionMemo.value;
  }
  if (!existsSync(GAMES_DIR)) return null;
  const lines = [];
  async function walk(dirPath, prefix) {
    const entries = await readdir(dirPath, { withFileTypes: true });
    entries.sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of entries) {
      const p = join(dirPath, entry.name);
      if (entry.isFile()) {
        if (isLegacyMusicFile(entry.name)) continue; // fingerprint what is served
        const s = await stat(p);
        lines.push(`${prefix}${entry.name}\t${s.size}\t${Math.round(s.mtimeMs)}`);
      } else if (entry.isDirectory()) {
        await walk(p, `${prefix}${entry.name}/`);
      }
    }
  }
  await walk(GAMES_DIR, '');
  versionMemo = { at: Date.now(), value: createHash('sha256').update(lines.join('\n')).digest('hex') };
  return versionMemo.value;
}

app.get('/api/game-files-version', async (_req, res) => {
  try {
    const version = await gameFilesVersion();
    if (version === null) return res.status(404).json({ error: 'game files directory missing' });
    res.json({ version });
  } catch (err) {
    res.status(500).json({ error: err.message });
  }
});

const server = app.listen(PORT, HOST, () => {
  console.log(`YU-NO Web Engine server running at http://localhost:${PORT}/`);
  console.log(`Game-files WebSocket: ws://localhost:${PORT}/ws`);
  console.log(`Game files: ${GAMES_DIR}`);
});

// Resolve a client-supplied relative name to a path inside GAMES_DIR,
// rejecting anything that escapes (path traversal).
function resolveGamePath(name) {
  const resolved = resolve(GAMES_DIR, name);
  if (resolved !== GAMES_DIR && !resolved.startsWith(GAMES_DIR + sep)) {
    throw new Error(`invalid path: ${name}`);
  }
  return resolved;
}

// Legacy music artifacts: MUSIC.ARC (the ~1.7 GB PC-98 BGM wav archive) and
// loose top-level *.WAV files (old SE extracts, oggjack.wav). The OPNA/M86
// port replaced both: BGM plays from M86 modules (/m86) and SE from the SFX/
// wavs (/sfx), so nothing ever reads these again. They are excluded from the
// file list, the version fingerprint and WS downloads so no client re-fetches
// the archive; the wasm engine never opened them anyway.
function isLegacyMusicFile(name) {
  if (name.includes('/')) return false;
  const lower = name.toLowerCase();
  return lower === 'music.arc' || lower.endsWith('.wav');
}

async function dirStats(dirPath) {
  let count = 0;
  let size = 0;
  const entries = await readdir(dirPath, { withFileTypes: true });
  for (const entry of entries) {
    if (entry.isFile()) {
      count++;
      size += (await stat(join(dirPath, entry.name))).size;
    } else if (entry.isDirectory()) {
      const sub = await dirStats(join(dirPath, entry.name));
      count += sub.count;
      size += sub.size;
    }
  }
  return { count, size };
}

// Same HTTP server, upgraded at /ws (the page connects to /ws on the
// origin, so nginx can front both with one proxy).
const wss = new WebSocketServer({ server, path: '/ws' });

wss.on('connection', (ws) => {
  console.log('[ws] client connected');

  // Per-connection download queue: files are streamed one at a time so the
  // client can attribute every binary frame to the file being streamed.
  const queue = [];
  let streaming = false;
  let abortCurrent = false;

  const sendJson = (obj) => {
    if (ws.readyState === ws.OPEN) ws.send(JSON.stringify(obj));
  };

  async function handleList() {
    const entries = await readdir(GAMES_DIR, { withFileTypes: true });
    entries.sort((a, b) => a.name.localeCompare(b.name));
    const files = [];
    const dirs = [];
    for (const entry of entries) {
      if (entry.isFile()) {
        if (isLegacyMusicFile(entry.name)) continue; // not served anymore
        const s = await stat(join(GAMES_DIR, entry.name));
        files.push({ name: entry.name, size: s.size });
      } else if (entry.isDirectory()) {
        const { count, size } = await dirStats(join(GAMES_DIR, entry.name));
        dirs.push({ name: entry.name, count, size });
      }
    }
    sendJson({ type: 'list', files, dirs });
  }

  // Stream one file (name may contain "DIR/FILE" for directory members).
  // Resolves when the file has been fully sent, errored, or aborted.
  function streamFile(name) {
    return new Promise((resolvePromise) => {
      if (isLegacyMusicFile(name)) {
        sendJson({ type: 'error', name, message: 'legacy music files are no longer served (OPNA/M86 playback replaced them)' });
        return resolvePromise();
      }
      let filePath;
      try {
        filePath = resolveGamePath(name);
      } catch (err) {
        sendJson({ type: 'error', name, message: err.message });
        return resolvePromise();
      }

      stat(filePath).then((s) => {
        if (!s.isFile()) throw new Error('not a file');
        const totalSize = s.size;
        abortCurrent = false;
        let sent = 0;
        let lastProgress = 0;
        let paused = false;

        sendJson({ type: 'download-start', name, size: totalSize });

        const stream = createReadStream(filePath, { highWaterMark: 256 * 1024 });

        // The ws library does not emit 'drain' on the WebSocket for the send
        // direction, so poll bufferedAmount until it drops below the low water
        // mark, then resume the read stream.
        const resumeWhenDrained = () => {
          if (abortCurrent || ws.readyState !== ws.OPEN) return;
          if (ws.bufferedAmount < WS_LOW_WATER) {
            paused = false;
            stream.resume();
          } else {
            setTimeout(resumeWhenDrained, 50);
          }
        };

        stream.on('data', (chunk) => {
          if (abortCurrent || ws.readyState !== ws.OPEN) {
            stream.destroy();
            return resolvePromise();
          }
          sent += chunk.length;
          ws.send(chunk);

          if (sent - lastProgress >= PROGRESS_INTERVAL) {
            lastProgress = sent;
            sendJson({ type: 'progress', name, received: sent, total: totalSize });
          }

          if (!paused && ws.bufferedAmount > WS_HIGH_WATER) {
            paused = true;
            stream.pause();
            setTimeout(resumeWhenDrained, 50);
          }
        });

        stream.on('end', () => {
          sendJson({ type: 'progress', name, received: sent, total: totalSize });
          sendJson({ type: 'download-complete', name, size: sent });
          resolvePromise();
        });

        stream.on('error', (err) => {
          sendJson({ type: 'error', name, message: err.message });
          resolvePromise();
        });
      }).catch((err) => {
        sendJson({ type: 'error', name, message: err.message });
        resolvePromise();
      });
    });
  }

  async function streamDir(dirName) {
    let dirPath;
    try {
      dirPath = resolveGamePath(dirName);
    } catch (err) {
      sendJson({ type: 'error', name: dirName, message: err.message });
      return;
    }

    let entries;
    try {
      entries = await readdir(dirPath, { withFileTypes: true });
    } catch (err) {
      sendJson({ type: 'error', name: dirName, message: err.message });
      return;
    }

    const names = entries.filter((e) => e.isFile()).map((e) => e.name).sort();
    for (const file of names) {
      if (abortCurrent || ws.readyState !== ws.OPEN) return;
      await streamFile(`${dirName}/${file}`);
    }
    sendJson({ type: 'dir-complete', name: dirName });
  }

  async function processQueue() {
    if (streaming) return;
    // The flag only guards an in-flight stream; a cancel that arrived while
    // idle must not poison the next batch.
    abortCurrent = false;
    streaming = true;
    while (queue.length > 0 && ws.readyState === ws.OPEN && !abortCurrent) {
      const item = queue.shift();
      if (item.dir) {
        await streamDir(item.name);
      } else {
        await streamFile(item.name);
      }
    }
    streaming = false;
  }

  ws.on('message', (raw) => {
    let msg;
    try {
      msg = JSON.parse(raw.toString());
    } catch {
      sendJson({ type: 'error', message: 'malformed request' });
      return;
    }

    if (msg.type === 'list') {
      handleList().catch((err) => sendJson({ type: 'error', message: err.message }));
    } else if (msg.type === 'download') {
      queue.push({ dir: false, name: String(msg.name) });
      processQueue();
    } else if (msg.type === 'download-dir') {
      queue.push({ dir: true, name: String(msg.name) });
      processQueue();
    } else if (msg.type === 'cancel') {
      // Drop the pending queue too, so the connection isn't left with items
      // no stream will ever pick up.
      abortCurrent = true;
      queue.length = 0;
    } else {
      sendJson({ type: 'error', message: `unknown request type: ${msg.type}` });
    }
  });

  ws.on('close', () => {
    console.log('[ws] client disconnected');
    abortCurrent = true;
  });

  ws.on('error', (err) => {
    console.error('[ws] error:', err.message);
  });
});

wss.on('error', (err) => {
  console.error('[ws] server error:', err.message);
  process.exit(1);
});