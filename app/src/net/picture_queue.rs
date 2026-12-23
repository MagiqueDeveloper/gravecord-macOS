//! Which picture is loaded next when more are asked for than are loaded at once: the ones a view has left a place for
//! (the latest view first), then the rest in the order they were asked for.
//!
//! Opening a channel asks for every picture of its page, and a start for the icon of every server; most of them are
//! out of sight. In plain order of asking, the ones in sight waited behind them. A view that draws in the place of a
//! picture it does not have says so ([`missing`]), and a waiting load of that picture goes before those nobody sees.

use std::collections::HashMap;
use std::sync::Mutex;
use tokio::sync::oneshot;

/// What a load is counted against, besides the slots of its whole queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    /// Chat pictures and avatars: only the queue's own slots bound them.
    Front,
    /// Server icons, badges and role icons, so bulk loads cannot starve them.
    Chrome,
    /// The GIF picker's tiles: a picker opening or scrolling asks for them by the dozen.
    Picker,
    /// The Shop. The official client asks for a Shop page's pictures all at once over one HTTP/2 connection; six at a
    /// time beside other bulk pictures, a page of fifty filled in for seconds.
    Shop,
    /// Every other picture.
    Back,
    /// Writes to the picture cache on disk: nobody waits for them.
    Write,
}

const LANES: usize = 6;

impl Lane {
    fn slots(self) -> usize {
        match self {
            Self::Front => usize::MAX,
            Self::Chrome | Self::Back => 6,
            Self::Picker => 12,
            Self::Shop => 16,
            Self::Write => 2,
        }
    }

    /// Whether a picture in sight is held back by the lane's own slots. The Shop's and the picker's pictures are big:
    /// their lanes bound what is held in memory at once.
    fn bounds_sight(self) -> bool {
        matches!(self, Self::Picker | Self::Shop | Self::Write)
    }
}

/// Draws this close together (milliseconds) count as one look at the window.
const LOOK_MS: u64 = 128;
/// The missing pictures remembered at most; a scroll through more than this forgets the older ones.
const MOST_MISSING: usize = 4096;

/// The pictures a view drew without having them, and at which look last.
static MISSING: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);

/// A view drew in the place of `key`, which has not arrived, at `at_ms`.
pub(crate) fn missing(key: &str, at_ms: u64) {
    let look = at_ms / LOOK_MS;
    let Ok(mut missing) = MISSING.lock() else {
        return;
    };
    let missing = missing.get_or_insert_with(HashMap::new);
    if let Some(seen) = missing.get_mut(key) {
        *seen = look;
        return;
    }
    if missing.len() >= MOST_MISSING {
        missing.clear();
    }
    missing.insert(key.to_owned(), look);
}

/// `key` arrived or failed: no view waits for it now.
pub(crate) fn settled(key: &str) {
    if let Ok(mut missing) = MISSING.lock()
        && let Some(missing) = missing.as_mut()
    {
        missing.remove(key);
    }
}

struct Waiting {
    seq: u64,
    lane: Lane,
    /// The pictures this load brings: two keys can have the same address.
    keys: Vec<String>,
    url: String,
    grant: oneshot::Sender<Slot>,
}

struct State {
    seq: u64,
    running: usize,
    in_lane: [usize; LANES],
    waiting: Vec<Waiting>,
}

/// Slots for loads of pictures, given to the pictures in sight first.
pub(crate) struct Queue {
    slots: usize,
    /// Pictures in sight start until this many run: loads out of sight that fill `slots` do not hold them up.
    sight_slots: usize,
    state: Mutex<State>,
}

/// One running load; its slot goes to the next one when this is dropped.
pub(crate) struct Slot {
    queue: &'static Queue,
    lane: Lane,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut state) = self.queue.state.lock() {
            state.running -= 1;
            state.in_lane[self.lane as usize] -= 1;
        }
        self.queue.hand_out();
    }
}

impl Queue {
    pub(crate) const fn new(slots: usize, sight_slots: usize) -> Self {
        Self {
            slots,
            sight_slots,
            state: Mutex::new(State {
                seq: 0,
                running: 0,
                in_lane: [0; LANES],
                waiting: Vec::new(),
            }),
        }
    }

    /// Slots not in use, for the harness's `badge state` line.
    #[cfg(feature = "capture")]
    pub(crate) fn free(&self) -> usize {
        self.state
            .lock()
            .map_or(0, |state| self.slots.saturating_sub(state.running))
    }

    /// Waits for a slot to load `key` from `url`.
    pub(crate) async fn slot(&'static self, lane: Lane, key: &str, url: &str) -> Option<Slot> {
        let turn = {
            let mut state = self.state.lock().ok()?;
            let (grant, turn) = oneshot::channel();
            let seq = state.seq;
            state.seq += 1;
            state.waiting.push(Waiting {
                seq,
                lane,
                keys: vec![key.to_owned()],
                url: url.to_owned(),
                grant,
            });
            turn
        };
        self.hand_out();
        turn.await.ok()
    }

    /// `key` comes with the load of `url` that another key asked for: a view that waits for `key` moves it forward.
    pub(crate) fn also(&self, key: &str, url: &str) {
        if let Ok(mut state) = self.state.lock()
            && let Some(waiting) = state.waiting.iter_mut().find(|waiting| waiting.url == url)
        {
            waiting.keys.push(key.to_owned());
        }
    }

    /// Gives the free slots to the loads whose turn it is.
    fn hand_out(&'static self) {
        loop {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            state.waiting.retain(|waiting| !waiting.grant.is_closed());
            let next = {
                let missing = MISSING.lock().ok();
                next(
                    &state,
                    self.slots,
                    self.sight_slots,
                    missing.as_deref().and_then(Option::as_ref),
                )
            };
            let Some(index) = next else {
                return;
            };
            let waiting = state.waiting.remove(index);
            state.running += 1;
            state.in_lane[waiting.lane as usize] += 1;
            drop(state);
            // A load given up meanwhile hands the slot back by dropping it.
            let _ = waiting.grant.send(Slot {
                queue: self,
                lane: waiting.lane,
            });
        }
    }
}

/// The waiting load that starts now: the one of the latest look at the window, and of one look (or of none) the one
/// asked for first. `None` while the slots do not allow any.
fn next(
    state: &State,
    slots: usize,
    sight_slots: usize,
    missing: Option<&HashMap<String, u64>>,
) -> Option<usize> {
    #[cfg(feature = "capture")]
    let missing = missing.filter(|_| !crate::perf::legacy("picture_order"));
    state
        .waiting
        .iter()
        .enumerate()
        .filter_map(|(index, waiting)| {
            let look = missing.and_then(|missing| {
                waiting
                    .keys
                    .iter()
                    .filter_map(|key| missing.get(key).copied())
                    .max()
            });
            let limit = if look.is_some() { sight_slots } else { slots };
            let lane_full = state.in_lane[waiting.lane as usize] >= waiting.lane.slots()
                && (look.is_none() || waiting.lane.bounds_sight());
            (state.running < limit && !lane_full).then_some((
                (
                    std::cmp::Reverse(look),
                    waiting.lane == Lane::Write,
                    waiting.seq,
                ),
                index,
            ))
        })
        .min()
        .map(|(_, index)| index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(waiting: &[(Lane, &str)]) -> State {
        State {
            seq: waiting.len() as u64,
            running: 0,
            in_lane: [0; LANES],
            waiting: waiting
                .iter()
                .enumerate()
                .map(|(seq, (lane, key))| Waiting {
                    seq: seq as u64,
                    lane: *lane,
                    keys: vec![(*key).to_owned()],
                    url: format!("https://cdn.example/{key}"),
                    grant: oneshot::channel().0,
                })
                .collect(),
        }
    }

    /// The order the waiting loads start in when each one runs until the last has started.
    fn order(mut state: State, slots: usize, sight: usize, seen: &[(&str, u64)]) -> Vec<String> {
        let seen: HashMap<String, u64> = seen
            .iter()
            .map(|(key, look)| ((*key).to_owned(), *look))
            .collect();
        let mut started = Vec::new();
        while let Some(index) = next(&state, slots, sight, Some(&seen)) {
            let waiting = state.waiting.remove(index);
            state.running += 1;
            state.in_lane[waiting.lane as usize] += 1;
            started.push(waiting.keys[0].clone());
        }
        started
    }

    #[test]
    fn pictures_in_sight_go_before_those_asked_for_earlier() {
        let page = [
            (Lane::Front, "old-1"),
            (Lane::Front, "old-2"),
            (Lane::Front, "seen-1"),
            (Lane::Front, "seen-2"),
        ];
        assert_eq!(
            order(state(&page), 9, 9, &[("seen-1", 4), ("seen-2", 4)]),
            ["seen-1", "seen-2", "old-1", "old-2"]
        );
        // What the latest look shows goes before what was scrolled past.
        assert_eq!(
            order(state(&page), 9, 9, &[("seen-1", 4), ("seen-2", 9)]),
            ["seen-2", "seen-1", "old-1", "old-2"]
        );
        // Nobody looks: the order they were asked for in.
        assert_eq!(
            order(state(&page), 9, 9, &[]),
            ["old-1", "old-2", "seen-1", "seen-2"]
        );
    }

    #[test]
    fn loads_out_of_sight_leave_slots_for_those_in_sight() {
        let page = [
            (Lane::Front, "a"),
            (Lane::Front, "b"),
            (Lane::Front, "c"),
            (Lane::Front, "seen"),
        ];
        let mut full = state(&page);
        full.running = 2;
        assert_eq!(order(full, 2, 3, &[("seen", 1)]), ["seen"]);
        let mut full = state(&page);
        full.running = 2;
        assert!(order(full, 2, 3, &[]).is_empty());
    }

    #[test]
    fn a_lane_bounds_what_nobody_sees_and_writes_go_last() {
        let icons: Vec<String> = (0..9).map(|n| format!("guild:{n}")).collect();
        let icons: Vec<(Lane, &str)> = icons
            .iter()
            .map(|key| (Lane::Chrome, key.as_str()))
            .collect();
        assert_eq!(order(state(&icons), 24, 48, &[]).len(), 6);
        let seen: Vec<(&str, u64)> = icons.iter().map(|(_, key)| (*key, 1)).collect();
        assert_eq!(order(state(&icons), 24, 48, &seen).len(), 9);
        assert_eq!(
            order(
                state(&[(Lane::Write, "w"), (Lane::Front, "a"), (Lane::Front, "b")]),
                4,
                4,
                &[]
            ),
            ["a", "b", "w"]
        );
    }

    #[tokio::test]
    async fn a_slot_goes_to_the_picture_a_view_waits_for_once_one_is_free() {
        static QUEUE: Queue = Queue::new(1, 1);
        let first = QUEUE.slot(Lane::Front, "test:first", "u/first").await;
        let order = std::sync::Arc::new(Mutex::new(Vec::new()));
        let load = |key: &'static str, url: &'static str| {
            let order = order.clone();
            tokio::spawn(async move {
                let _slot = QUEUE.slot(Lane::Front, key, url).await;
                order.lock().unwrap().push(key);
            })
        };
        let loads = [
            load("test:hidden", "u/hidden"),
            load("test:given-up", "u/given-up"),
            load("test:shared", "u/shared"),
        ];
        while QUEUE.state.lock().unwrap().waiting.len() < 3 {
            tokio::task::yield_now().await;
        }
        loads[1].abort();
        // The same address under another key, and a view waits for that one.
        QUEUE.also("test:alias", "u/shared");
        missing("test:alias", 5000);
        drop(first);
        for load in loads {
            let _ = load.await;
        }
        settled("test:alias");
        assert_eq!(*order.lock().unwrap(), ["test:shared", "test:hidden"]);
        assert_eq!(QUEUE.state.lock().unwrap().running, 0);
    }
}
