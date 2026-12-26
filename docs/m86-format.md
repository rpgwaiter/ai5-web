# M86 / PMD music format and the native player

YU-NO's PC-98 music lives in `.M86` modules (the `.M26` files are byte-identical
copies under a player-specific name). The game's sound driver — PLAY6, used
exclusively by YU-NO — interprets those modules at runtime. This repo now
carries a native player for them (`crates/pmd`) so the music plays through the
existing YM2608 emulation (`crates/opna`) instead of through converted VGM
rips; that removes the conversion gap (the public rips drop the ADPCM drum
layer) and the offline conversion step.

## Module layout

```text
0x00  u16   sequence-data length (informational; bounds come from the file)
0x02  u8    0xdd magic
0x03  u8    version (0 = PC-98)
0x04  13 × u16 LE section offsets:
      FM1 FM2 FM3 FM4 FM5 FM6   SSG1 SSG2 SSG3   ADPCM   RHY-SEQ  RHY-PAT  INSTR
0x1e  tail pointers (not interpreted by the player)
```

Each section is a per-part byte stream. `INSTR` holds the FM instrument tables;
`RHY-SEQ`/`RHY-PAT` drive the rhythm part. ADPCM sample data itself lives in a
separate sample bank (P86-style); the Hoot archive distributes the OPNA drum
kit for it separately (seven WAVs: bd/hh/rim/rym/sd/tom/top).

## Part stream encoding

Per tick, a part's note-length counter decrements; at zero the stream resumes
with the next event:

- `< 0x80` — note on: one pitch byte (high nibble = octave, low nibble = note;
  `0xf` = rest), one length byte. A following `0xfb` byte ties the note
  (suppresses key-off). Volume comes from the part's current volume register;
  pitch from the ADPCM tune table (fixed-point frequency*32 + fractional
  addend, indexed `octave*12 + note`).
- `0x80` — loop marker: jump to the part loop address if the loop-set command
  set one, otherwise the part ends.
- `0x81..=0xff` — commands, dispatched by `0xff - cmd`. Implemented subset:
  `0xfc` tempo, `0xfd` volume, `0xf6` loop-set (u16), `0xfb` tie, `0xfa`
  delay, and the jump family (`0xe0 0xe1 0xe4 0xed 0xee 0xcf 0xd0 0xd1 0xcc
  0xd7 0xd8 0xd9 0xda 0xbe`, absolute u16). Unlisted commands are skipped as
  one-byte operands and counted by the tests (`unimpl`) so the table can be
  widened against real modules; on YU-NO's ADPCM parts only `0xae`, `0xb5`,
  `0xb8` appear unimplemented so far (jump-family variants).

## Engine design (`crates/pmd`)

- `header` — module header parse + section slicing.
- `stream` — per-part interpreters (`Part`) emitting `Event`s
  (`AdpcmKeyOn`, `Write`, `Loop`, `End`) and a tick engine (`Player`).
- Next: FM/SSG part interpreters, the sample-bank loader (P86 kit), and the
  chip adapter wiring `Event`s into `opna`'s ADPCM/FM/SSG paths; the yuno-web
  mixer then takes the module as a music source alongside VGM rips.

## Provenance and licensing

Format facts were derived empirically from the YU-NO module set (Hoot archive,
personal-use licensed) and cross-checked against published driver behaviour.
The player is an independent implementation: **no code is copied** from any
existing implementation (MDPlayer/PMDDotNET is GPLv3 and incompatible with this
workspace's GPL-2.0-only license; it was consulted only as a behavioural
reference, like a datasheet). The tune table values are format data.