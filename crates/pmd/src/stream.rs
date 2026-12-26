//! Per-part stream interpreter and tick engine for M86 modules.
//!
//! Each part is a byte stream of note events and commands, decoded per tick:
//! the part's note-length counter decrements every tick; at zero the stream
//! resumes with the next event. Event bytes:
//!
//! - `< 0x80`: note on. One pitch byte (high nibble = octave, low nibble =
//!   note; 0xf = rest), one length byte. Volume comes from the part's current
//!   volume register (set by the volume command), pitch from the sample tune
//!   table. A following 0xfb byte ties the note (no key-off).
//! - `0x80`: loop marker. Jump to the part's loop address if one was set by
//!   the loop-set command, otherwise the part ends.
//! - `0x81..=0xff`: commands, dispatched by `0xff - cmd` (table below).
//!
//! Implemented command subset (enough for playback verification); unlisted
//! commands are skipped as one-byte operands and counted by the tests so the
//! set can be widened against real modules.

use crate::header::{Header, SECTIONS};

/// ADPCM sample pitch table: fixed-point frequency*32 plus fractional addend,
/// indexed `octave * 12 + note`. Data measured from the driver's published
/// tune table (o1..o7); entries past o7 E saturate.
const PCM_TUNE: [(u8, u32); 77] = [
    (0, 0x02AB7), (0, 0x02D41), (0, 0x02FF2), (0, 0x032CB), (0, 0x035D1), (0, 0x03904),
    (0, 0x03C68), (0, 0x03FFF), (0, 0x043CE), (0, 0x047D6), (0, 0x04C1B), (0, 0x050A2),
    (0, 0x0556E), (0, 0x05A82), (0, 0x05FE4), (0, 0x06597), (0, 0x06BA2), (0, 0x07209),
    (0, 0x078D0), (0, 0x07FFF), (0, 0x0879C), (0, 0x08FAC), (0, 0x09837), (0, 0x0A145),
    (0, 0x0AADC), (0, 0x0B504), (0, 0x0BFC8), (0, 0x0CB2F), (0, 0x0D744), (0, 0x0E412),
    (0, 0x0F1A1), (0, 0x00000), (1, 0x0CB6B), (1, 0x0D783), (1, 0x0E454), (1, 0x0F1E7),
    (2, 0x0AADC), (2, 0x0B504), (2, 0x0BFC8), (2, 0x0CB2F), (2, 0x0D744), (2, 0x0E412),
    (2, 0x0F1A1), (2, 0x00000), (3, 0x0CB6B), (3, 0x0D783), (3, 0x0E454), (3, 0x0F1E7),
    (4, 0x0AADC), (4, 0x0B504), (4, 0x0BFC8), (4, 0x0CB2F), (4, 0x0D744), (4, 0x0E412),
    (4, 0x0F1A1), (4, 0x00000), (5, 0x0CB6B), (5, 0x0D783), (5, 0x0E454), (5, 0x0F1E7),
    (6, 0x0AADC), (6, 0x0B504), (6, 0x0BFC8), (6, 0x0CB2F), (6, 0x0D744), (6, 0x0E412),
    (6, 0x0F1A1), (6, 0x00000), (7, 0x0CB6B), (7, 0x0D783), (7, 0x0E454), (7, 0x0F1E7),
    (7, 0x0004A), (7, 0x00F87), (7, 0x01FAC), (7, 0x030C7), (7, 0x042E7),
];

/// Events a part's stream produces for the chip adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// ADPCM key-on: sample `sample` at `pitch` (tune-table index), volume, pan.
    AdpcmKeyOn { sample: u32, pitch: u32, vol: u8, pan: u8 },
    /// OPNA register write.
    Write { port: u8, value: u8 },
    /// The part looped back.
    Loop,
    /// The part finished.
    End,
}

/// One part's interpreter state.
#[derive(Debug)]
pub struct Part {
    pub kind: &'static str,
    data: Vec<u8>,
    pc: usize,
    pub partloop: Option<u32>,
    leng: u8,
    volume: u8,
    /// Tempo set by the stream's tempo command (0xfc).
    pub tempo: u8,
    pub finished: bool,
    /// Commands skipped as unimplemented (for test reporting).
    pub unimpl: Vec<u8>,
}

impl Part {
    fn new(kind: &'static str, data: Vec<u8>) -> Self {
        Part {
            kind,
            data,
            pc: 0,
            partloop: None,
            leng: 0,
            volume: 0x80,
            tempo: 200,
            finished: false,
            unimpl: Vec::new(),
        }
    }

    fn u8_at(&self, pc: usize) -> u8 {
        *self.data.get(pc).unwrap_or(&0)
    }

    fn u16_at(&self, pc: usize) -> u16 {
        u16::from_le_bytes([self.u8_at(pc), self.u8_at(pc + 1)])
    }

    /// Advance one tick; returns events emitted (note key-on at length zero).
    pub fn tick(&mut self, out: &mut Vec<Event>) {
        if self.finished {
            return;
        }
        if self.leng > 0 {
            self.leng -= 1;
            return;
        }
        loop {
            let b = self.u8_at(self.pc);
            self.pc += 1;
            if b < 0x80 {
                self.note(b, out);
                return;
            }
            if b == 0x80 {
                match self.partloop {
                    Some(a) => {
                        self.pc = a as usize;
                        out.push(Event::Loop);
                        self.leng = 0;
                        continue;
                    }
                    None => {
                        self.finished = true;
                        out.push(Event::End);
                        return;
                    }
                }
            }
            self.command(b, out);
        }
    }

    /// Note event: pitch byte + length byte; 0xfb after = tie (no key-off).
    fn note(&mut self, b: u8, out: &mut Vec<Event>) {
        let note_nib = b & 0x0f;
        let octave = (b >> 4) & 0x07;
        let leng = self.u8_at(self.pc);
        self.pc += 1;
        self.leng = leng;
        if note_nib == 0x0f {
            return; // rest: silence for `leng` ticks
        }
        let tied = self.u8_at(self.pc) == 0xfb;
        if tied {
            self.pc += 1;
        }
        let idx = (octave as usize * 12 + note_nib as usize).min(PCM_TUNE.len() - 1);
        out.push(Event::AdpcmKeyOn {
            sample: note_nib as u32,
            pitch: idx as u32,
            vol: self.volume,
            pan: 0x00,
        });
    }

    /// Command dispatch: index = 0xff - cmd.
    fn command(&mut self, b: u8, out: &mut Vec<Event>) {
        match b {
            0xfc => {
                // comt: tempo
                self.tempo = self.u8_at(self.pc);
                self.pc += 1;
            }
            0xfd => {
                // comv: volume
                self.volume = self.u8_at(self.pc);
                self.pc += 1;
            }
            0xf6 => {
                // comlopset: loop address
                self.partloop = Some(self.u16_at(self.pc) as u32);
                self.pc += 2;
            }
            0xfb => {
                // comtie
                self.pc += 1;
            }
            0xfa => {
                // comd: delay
                self.leng = self.u8_at(self.pc);
                self.pc += 1;
            }
            0xe0 | 0xe1 | 0xe4 | 0xed | 0xee | 0xd0 | 0xd1 | 0xcf | 0xcc | 0xda | 0xd9
            | 0xd8 | 0xd7 | 0xbe => {
                // jump1: absolute u16
                self.pc = self.u16_at(self.pc) as usize;
            }
            other => {
                self.unimpl.push(other);
                self.pc += 1; // best-effort 1-byte operand
                let _ = out;
            }
        }
    }
}

/// A loaded module: header plus per-part interpreters.
#[derive(Debug)]
pub struct Player {
    pub tempo: u8,
    pub parts: Vec<Part>,
}

impl Player {
    /// Load a module's sections into parts (ADPCM part only for now).
    pub fn load(header: Header, data: &[u8]) -> Player {
        let mut parts = Vec::new();
        for (i, kind) in SECTIONS.iter().enumerate() {
            if *kind != "ADPCM" {
                continue;
            }
            if let Some(sec) = header.section(data, i) {
                parts.push(Part::new(kind, sec.to_vec()));
            }
        }
        Player { tempo: 200, parts }
    }

    /// Advance one tick across all parts.
    pub fn tick(&mut self, out: &mut Vec<Event>) {
        for p in &mut self.parts {
            p.tick(out);
        }
    }

    /// Commands seen but not implemented across parts (test reporting).
    pub fn unimpl_counts(&self) -> Vec<(u8, usize)> {
        let mut all: Vec<u8> = self.parts.iter().flat_map(|p| p.unimpl.iter().copied()).collect();
        all.sort_unstable();
        let mut out = Vec::new();
        for (k, v) in all.iter().fold(Vec::new(), |mut acc: Vec<(u8, usize)>, x| {
            match acc.last_mut() {
                Some(e) if e.0 == *x => e.1 += 1,
                _ => acc.push((*x, 1)),
            }
            acc
        }) {
            let _ = v;
            out.push((k, v));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_note_and_loop() {
        // note C (len 2), comlopset -> 0, loop marker.
        let mut data = vec![0u8; 8];
        data[0] = 0x0c; // note: octave 0, note 12 (C)
        data[1] = 0x02; // leng 2
        data[2] = 0xf6; // comlopset
        data[3] = 0x00; // loop addr lo
        data[4] = 0x00; // loop addr hi
        data[5] = 0x80; // loop marker
        let mut part = Part::new("ADPCM", data);
        let mut out = Vec::new();
        part.tick(&mut out); // leng 0 -> note C
        assert_eq!(
            out,
            vec![Event::AdpcmKeyOn { sample: 0x0c, pitch: 12, vol: 0x80, pan: 0 }]
        );
        out.clear();
        part.tick(&mut out); // leng 2 -> 1
        assert!(out.is_empty());
        part.tick(&mut out); // leng 1 -> 0
        assert!(out.is_empty());
        part.tick(&mut out); // comlopset -> loop -> note C again
        assert_eq!(
            out,
            vec![
                Event::Loop,
                Event::AdpcmKeyOn { sample: 0x0c, pitch: 12, vol: 0x80, pan: 0 }
            ]
        );
        // Keep ticking: the loop repeats; no unimplemented commands seen.
        let mut saw_loop = false;
        for _ in 0..16 {
            out.clear();
            part.tick(&mut out);
            saw_loop |= out.iter().any(|e| *e == Event::Loop);
        }
        assert!(part.unimpl.is_empty());
        assert!(saw_loop);
    }

    #[test]
    fn real_module_adpcm_part_produces_events() {
        let dir = match std::env::var("PMD_GAME_DIR") {
            Ok(d) => d,
            Err(_) => return,
        };
        let path = format!("{}/YUNO152B.M86", dir);
        let data = std::fs::read(&path).expect("read");
        let header = Header::parse(&data).unwrap();
        let mut player = Player::load(header, &data);
        let mut out = Vec::new();
        for _ in 0..2000 {
            player.tick(&mut out);
        }
        let keys = out.iter().filter(|e| matches!(e, Event::AdpcmKeyOn { .. })).count();
        assert!(keys > 0, "no ADPCM key-ons in 2000 ticks");
        // Report unimplemented commands for widening the table.
        let unimpl = player.unimpl_counts();
        eprintln!("unimpl cmds: {:?}", unimpl);
    }
}