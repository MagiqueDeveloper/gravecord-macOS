//! The pictures the app makes out of another one (cut by a mask, cropped, recoloured) as gpui assets. gpui keeps an
//! asset's result until it is removed, so every such picture stayed decoded, and in the sprite atlas, for as long as
//! the app ran. This remembers when each was last asked for or shown and lets go of it once it was neither for the
//! image cache's idle time (`image_cache::IDLE_AFTER`); drawn later, it is made again.

use gpui::{App, Asset, ImageCacheError, ImageId, RenderImage, Window};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

struct Made {
    wanted_at: Instant,
    forget: Box<dyn Fn(&mut App)>,
}

thread_local! {
    static MADE: RefCell<HashMap<ImageId, Made>> = RefCell::new(HashMap::new());
}

/// The picture `A` makes from `source`, for an `img()`, or `None` while it is being made or when it cannot be.
pub(super) fn asset_picture<A>(
    source: &A::Source,
    window: &mut Window,
    cx: &mut App,
) -> Option<Result<Arc<RenderImage>, ImageCacheError>>
where
    A: Asset<Output = Option<Arc<RenderImage>>>,
    A::Source: 'static,
{
    let picture = window.use_asset::<A>(source, cx).flatten()?;
    let now = Instant::now();
    MADE.with(|made| {
        made.borrow_mut()
            .entry(picture.id)
            .and_modify(|known| known.wanted_at = now)
            .or_insert_with(|| {
                let source = source.clone();
                Made {
                    wanted_at: now,
                    forget: Box::new(move |cx| cx.remove_asset::<A>(&source)),
                }
            });
    });
    Some(Ok(picture))
}

pub(super) fn is_empty() -> bool {
    MADE.with(|made| made.borrow().is_empty())
}

#[cfg(any(windows, test))]
pub(super) fn len() -> usize {
    MADE.with(|made| made.borrow().len())
}

/// Lets go of the pictures not in `shown` that nothing asked for during the idle time. How many went, and whether a
/// later sweep may let go of more.
pub(super) fn sweep(shown: &HashSet<ImageId>, now: Instant, cx: &mut App) -> (usize, bool) {
    let (gone, more) = MADE.with(|made| {
        let mut made = made.borrow_mut();
        let mut more = false;
        let mut idle = Vec::new();
        for (id, picture) in made.iter_mut() {
            if shown.contains(id) {
                picture.wanted_at = picture.wanted_at.max(now);
            } else if now.saturating_duration_since(picture.wanted_at) >= super::image_cache::IDLE_AFTER {
                idle.push(*id);
            } else {
                more = true;
            }
        }
        let gone: Vec<Made> = idle.iter().filter_map(|id| made.remove(id)).collect();
        (gone, more)
    });
    for picture in &gone {
        (picture.forget)(cx);
    }
    (gone.len(), more)
}
