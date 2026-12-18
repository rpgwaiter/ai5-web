//! Input event queue — the edge-triggered counterpart of `src/input.c`.
//!
//! The C engine is *level*-triggered: `input_down(type)` stays true while a key
//! is held (plus a 30 ms grace after the press timestamp), so a held key fires
//! an action every frame until it is released. The web port cannot block on a
//! key, so input is instead an *edge*-triggered queue of presses: the host
//! pushes one event per key-down and the VM consumes exactly one event per
//! action.
//!
//! Divergences from C (recorded in `docs/mes-format.md` §7):
//!
//! - One key-down produces one queued press, consumed by one action. Holding a
//!   key down does not auto-repeat.
//! - `menu_exec` dispatches in arrival order (FIFO); C checks ACTIVATE before
//!   CANCEL before the directions, so a frame with several keys held down
//!   prefers ACTIVATE there.
//! - `input_wait_until_up` (C: blocks while the key is held, gated by
//!   `FLAG_WAIT_KEYUP`) is a no-op here: there is no key-held state to wait for.
//! - `sys_check_input` sees a press as "down" only in the poll that consumes it.

use std::collections::VecDeque;

/// Input event types, matching `enum input_event_type` in `include/input.h`.
pub const ACTIVATE: u32 = 0;
pub const CANCEL: u32 = 1;
pub const UP: u32 = 2;
pub const DOWN: u32 = 3;
pub const LEFT: u32 = 4;
pub const RIGHT: u32 = 5;
pub const SHIFT: u32 = 6;
pub const CTRL: u32 = 7;
pub const SPACE: u32 = 9;
pub const BACKSPACE: u32 = 10;
pub const PAGE_UP: u32 = 11;
pub const PAGE_DOWN: u32 = 12;
pub const L: u32 = 13;
pub const S: u32 = 14;
pub const TAB: u32 = 15;
/// `INPUT_NR_INPUTS` — the number of distinct event types.
pub const NR: usize = 16;

/// A queue of pending key presses, in arrival order.
///
/// The VM drains it at its blocking points (`sys_wait`, `menu_exec`); the host
/// fills it from key-down events. Events for unknown type numbers are dropped,
/// mirroring the C `assert(type < INPUT_NR_INPUTS)` bound.
#[derive(Debug, Clone, Default)]
pub struct InputState {
    queue: VecDeque<u32>,
}

impl InputState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Save-state capture: the queued presses in arrival order.
    pub fn capture_queue(&self) -> Vec<u32> {
        self.queue.iter().copied().collect()
    }

    /// Save-state restore: replace the queue with a snapshot's presses.
    pub fn restore_queue(&mut self, presses: Vec<u32>) {
        self.queue.clear();
        for t in presses {
            self.push(t);
        }
    }

    /// Record a key press. Out-of-range types are ignored.
    pub fn push(&mut self, input: u32) {
        if (input as usize) < NR {
            self.queue.push_back(input);
        }
    }

    /// Consume and return the next pending press of `input`, if one is queued.
    ///
    /// This is the edge-triggered stand-in for `input_down(type)`: each queued
    /// press is handed out exactly once.
    pub fn take(&mut self, input: u32) -> bool {
        if let Some(pos) = self.queue.iter().position(|&t| t == input) {
            self.queue.remove(pos);
            true
        } else {
            false
        }
    }

    /// Consume and return the next pending press, whatever its type.
    ///
    /// `menu_exec` uses this: C inspects `input_down` for the six menu types
    /// every frame; here each queued press is consumed by exactly one frame.
    pub fn take_any(&mut self) -> Option<u32> {
        self.queue.pop_front()
    }

    /// Consume and return the next pending press whose type satisfies `pred`.
    pub fn take_where(&mut self, pred: impl Fn(u32) -> bool) -> Option<u32> {
        if let Some(pos) = self.queue.iter().position(|&t| pred(t)) {
            self.queue.remove(pos)
        } else {
            None
        }
    }

    /// Number of queued presses (of any type).
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Drop all queued presses.
    pub fn clear(&mut self) {
        self.queue.clear()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_take_roundtrip() {
        let mut input = InputState::new();
        assert!(input.is_empty());
        input.push(ACTIVATE);
        input.push(CANCEL);
        assert_eq!(input.len(), 2);
        assert!(input.take(ACTIVATE));
        assert!(!input.take(ACTIVATE)); // consumed once
        assert!(input.take(CANCEL));
        assert!(input.is_empty());
    }

    #[test]
    fn out_of_range_types_dropped() {
        let mut input = InputState::new();
        input.push(NR as u32);
        input.push(u32::MAX);
        assert!(input.is_empty());
    }

    #[test]
    fn take_where_picks_matching() {
        let mut input = InputState::new();
        input.push(UP);
        input.push(DOWN);
        assert_eq!(input.take_where(|t| t == UP), Some(UP));
        assert_eq!(input.take_where(|t| t == DOWN), Some(DOWN));
        assert_eq!(input.take_where(|t| t == LEFT), None);
    }

    #[test]
    fn take_any_is_fifo() {
        let mut input = InputState::new();
        input.push(UP);
        input.push(DOWN);
        input.push(ACTIVATE);
        assert_eq!(input.take_any(), Some(UP));
        assert_eq!(input.take_any(), Some(DOWN));
        assert_eq!(input.take_any(), Some(ACTIVATE));
        assert_eq!(input.take_any(), None);
    }
}
