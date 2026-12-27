//! What a lookup by name gave on this thread since the locale last changed: an interface asks for the same few hundred
//! texts every frame.

use std::cell::RefCell;

/// Two names of one slot take turns.
const SLOTS: usize = 512;

/// A name and the text it gave.
type Slot = Option<(&'static str, &'static str)>;

/// Lookups answered at one [`generation`](crate::generation).
pub(crate) struct Memo {
    generation: u64,
    /// Empty until the first text is kept.
    slots: Vec<Slot>,
}

impl Memo {
    pub(crate) const fn new() -> RefCell<Self> {
        RefCell::new(Self { generation: 0, slots: Vec::new() })
    }

    fn find(&self, generation: u64, slot: usize, name: &str) -> Option<&'static str> {
        let (known, text) = (*self.slots.get(slot)?)?;
        (self.generation == generation && known == name).then_some(text)
    }

    fn keep(&mut self, generation: u64, slot: usize, name: &'static str, text: &'static str) {
        if self.slots.is_empty() {
            self.slots = vec![None; SLOTS];
        } else if self.generation != generation {
            self.slots.fill(None);
        }
        self.generation = generation;
        if let Some(slot) = self.slots.get_mut(slot) {
            *slot = Some((name, text));
        }
    }
}

/// Mixes the last bytes in with every whole word before them and the length.
fn slot_of(name: &str) -> usize {
    const MIX: u64 = 0x517c_c1b7_2722_0a95;
    let mut mixed = name.len() as u64;
    let (words, tail) = name.as_bytes().as_chunks();
    let tail = tail.iter().fold(0, |tail, byte| tail << 8 | u64::from(*byte));
    for word in words {
        mixed = (mixed.rotate_left(5) ^ u64::from_le_bytes(*word)).wrapping_mul(MIX);
    }
    mixed = (mixed.rotate_left(5) ^ tail).wrapping_mul(MIX);
    (mixed >> 55) as usize % SLOTS
}

/// The text `name` gives at `generation`: the one kept, else `look_up`'s, which comes with the tables' own copy of the
/// name to keep it under.
pub(crate) fn get(
    memo: &'static std::thread::LocalKey<RefCell<Memo>>,
    generation: u64,
    name: &str,
    look_up: impl FnOnce() -> Option<(&'static str, &'static str)>,
) -> Option<&'static str> {
    let slot = slot_of(name);
    if let Some(text) = memo.with_borrow(|memo| memo.find(generation, slot, name)) {
        return Some(text);
    }
    let (name, text) = look_up()?;
    memo.with_borrow_mut(|memo| memo.keep(generation, slot, name, text));
    Some(text)
}
