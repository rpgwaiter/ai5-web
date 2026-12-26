// Generate frontend/vgm-map.json: game BGM name -> VGM rip file.
//
// The game's scripts ask for music by PC-98 file name (`YUNO152.WAV`); the
// vgmrips pack embeds each rip's source file in a UTF-16LE metadata block
// after the command stream (`YUNO152B.M86 (PLAY6)`). This script pairs them
// up and writes the map the audio player consults on BGM play events.
//
// Usage: node frontend/gen-vgm-map.mjs [vgm-dir] [music-dir]
//   vgm-dir   default ../vgm   (git-ignored rips; see nix/vgm-files.nix)
//   music-dir default ../audio/music (extracted MUSIC.ARC names)

import { readdirSync, readFileSync, writeFileSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const vgmDir = process.argv[2] ?? join(here, '..', 'vgm');
const musicDir = process.argv[3] ?? join(here, '..', 'audio', 'music');

// UTF-16LE ascii runs inside a rip: the metadata block.
function ripMetadata(file) {
  const data = readFileSync(file);
  const runs = [];
  let i = 0;
  while (i + 2 <= data.length) {
    if (data[i] >= 0x20 && data[i] <= 0x7e && data[i + 1] === 0) {
      let j = i;
      let text = '';
      while (j + 2 <= data.length && data[j] >= 0x20 && data[j] <= 0x7e && data[j + 1] === 0) {
        text += String.fromCharCode(data[j]);
        j += 2;
      }
      if (text.length >= 4) runs.push(text);
      i = j;
    } else {
      i += 1;
    }
  }
  return runs;
}

// Source-file stem of a rip: the `YUNOxxx.M86` mention in its metadata.
function ripStem(file) {
  for (const t of ripMetadata(file)) {
    const m = t.match(/\b(YUNO[A-Z0-9_]*)\.M86/i);
    if (m) return m[1].toUpperCase();
  }
  return null;
}

const rips = readdirSync(vgmDir).filter((f) => f.endsWith('.vgm') || f.endsWith('.vgz'));
const byStem = new Map();
for (const f of rips) {
  const stem = ripStem(join(vgmDir, f));
  if (stem) byStem.set(stem, f);
}

const music = existsSync(musicDir)
  ? readdirSync(musicDir).filter((f) => f.toUpperCase().endsWith('.WAV'))
  : [];
const map = {};
const missing = [];
for (const name of music.sort()) {
  const stem = name.replace(/\.WAV$/i, '').toUpperCase();
  const file = byStem.get(stem);
  if (file) map[name] = file;
  else missing.push(name);
}

const out = join(here, 'vgm-map.json');
writeFileSync(out, JSON.stringify(map, null, 2) + '\n');
console.log(`wrote ${out}: ${Object.keys(map).length} mapped, ${missing.length} without a rip`);
if (missing.length) console.log('missing:', missing.join(', '));