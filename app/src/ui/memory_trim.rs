//! Lets go of memory nothing needs, on a timer, so a view that was closed or a burst of work gives its memory back to
//! the system instead of keeping it until the next time something draws.

use super::Root;
use gpui::{App, Entity};
use std::time::{Duration, Instant};

/// How often the timer looks.
const PERIOD: Duration = Duration::from_secs(10);
/// The official message store (module 755364 `ChannelMessages.truncate`) shortens a channel that holds more than this
/// many messages to [`KEEP_MESSAGES`] once it is not the open one.
#[cfg(test)]
const MESSAGE_LIMIT: usize = dc_state::message_window::TRUNCATE_LIMIT;
#[cfg(test)]
const KEEP_MESSAGES: usize = dc_state::message_window::TRUNCATE_KEEP;

/// Starts the timer for `root`, for as long as the view exists.
pub(crate) fn start(root: &Entity<Root>, cx: &mut App) {
    let root = root.downgrade();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(PERIOD).await;
            if root.update(cx, |root, cx| root.trim_memory(cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

/// Combined cache threshold (128 MiB across decoded + encoded UI caches) where off-screen encoded eviction
/// switches to tighter limits instead of waiting for `Images` alone to exceed 128 MiB.
const COMBINED_PRESSURE_BYTES: usize = 128 * 1024 * 1024;
const PRESSURE_ENCODED_BUDGET: usize = 48 * 1024 * 1024;
const PRESSURE_ENCODED_SOFT: usize = 32 * 1024 * 1024;
const PRESSURE_ENCODED_IDLE_MS: u64 = 180_000;
const PRESSURE_ENCODED_RECENT_MS: u64 = 30_000;
/// Shop pictures idle off-screen while the Shop is closed expire after 10s, their decoded copies with them (they come
/// back from the shop-art disk cache): leaving the Shop gives its memory back within one or two passes.
const SHOP_CLOSED_IDLE_MS: u64 = 10_000;
/// The emoji sheet's cells go once no surface drew one for this long (ours: three passes of the timer). Opening a
/// picker again reads them back from their disk pack in a few milliseconds.
const CELLS_IDLE_MS: u64 = 30_000;
/// Untracked disk-backed still images belonging to closed transient surfaces (sticker picker, Discover, Settings app
/// icons, Quests, Nitro) expire after this long without access and reload from `img-cache` when revisited.
const CLOSED_SURFACE_IDLE_MS: u64 = 30_000;
const CLOSED_SURFACE_IDLE: Duration = Duration::from_millis(CLOSED_SURFACE_IDLE_MS);
/// Untracked images still held with encoded bytes whose decoded asset (if laid out outside a clip and never painted)
/// can be cleared from GPUI's asset cache after this long without access.
const UNPAINTED_IDLE_MS: u64 = 15_000;
/// Duplicate raw `shop:*` and `discover:*` catalog JSON responses (already parsed into typed stores) are cleared once
/// the user has been off those routes for this long.
const CATALOG_JSON_IDLE: Duration = Duration::from_secs(60);
const FETCHED_TOTAL_THRESHOLD: usize = 256;
const FETCHED_ACTIVITY_CAP: usize = 150;
const FETCHED_PINS_CAP: usize = 32;
/// Upper bound on visible users whose `profile:*` JSON is protected for active chat/row profile plugins
/// (`BannersEverywhere`, `UserMessagesPronouns`, `ShowBadgesInChat`).
const MAX_PLUGIN_PROFILES: usize = 256;

#[derive(Default)]
struct ProfileLru {
    seq: u64,
    order: std::collections::HashMap<String, u64>,
}

impl ProfileLru {
    fn touch(&mut self, key: &str) {
        self.seq = self.seq.saturating_add(1);
        self.order.insert(key.to_owned(), self.seq);
    }

    fn ensure_known(&mut self, key: &str) -> u64 {
        if let Some(&seen) = self.order.get(key) {
            return seen;
        }
        self.seq = self.seq.saturating_add(1);
        self.order.insert(key.to_owned(), self.seq);
        self.seq
    }
}

thread_local! {
    static SHOP_LEFT_AT: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    static DISCOVER_LEFT_AT: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    static STICKER_PICKER_LEFT_AT: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    static GIF_PICKER_LEFT_AT: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    static PROFILE_LRU: std::cell::RefCell<ProfileLru> = std::cell::RefCell::new(ProfileLru::default());
}

/// Records recent use/arrival of a `profile:*` key in `Root::fetched` for LRU eviction.
pub(super) fn touch_profile_key(key: &str) {
    if key.starts_with("profile:") {
        PROFILE_LRU.with(|lru| lru.borrow_mut().touch(key));
    }
}

/// Whether drawn pictures give up their encoded bytes once the atlas holds them (a perf run can measure without it:
/// `GRAVECORD_PERF_LEGACY=thin`).
fn thins_drawn() -> bool {
    #[cfg(feature = "capture")]
    if crate::perf::legacy("thin") {
        return false;
    }
    true
}

/// The pictures that may be kept without their encoded bytes while the atlas holds them: pure `img()` stills whose
/// bytes are never read directly (excluding gradients, clips, animated tiles, and Discover `/app-icons/` which feed
/// banner palette extraction), read back from the disk cache by their address.
fn thinnable(key: &str, url: &str) -> bool {
    // The gradient's picture and the Wumpus clip are read from their bytes.
    if key == super::nitro::home::BACKGROUND_KEY || key == "nitro-home:wumpus" {
        return false;
    }
    let page_art = key.starts_with("nitro-art:")
        || key.starts_with("nitro-home:")
        || key.starts_with("sticker:")
        || key == "video-background:upsell-art"
        || (key.starts_with("discover:img:")
            && (url.contains("/discovery-splashes/") || url.contains("/icons/")))
        || (key.starts_with("https://")
            && key == url
            && (url.contains("/assets/content/")
                || url.contains("/promotions/premium-marketing/")));
    page_art && crate::net::disk_cacheable_raw_image(key, url)
}

fn closed_surface_evictable(
    key: &str,
    url: &str,
    stickers_shown: bool,
    discover_open: bool,
    settings_open: bool,
    quests_open: bool,
    nitro_open: bool,
) -> bool {
    if key == super::nitro::home::BACKGROUND_KEY
        || key == "nitro-home:wumpus"
        || key == super::quests::HERO_VIDEO_KEY
    {
        return false;
    }
    (!stickers_shown && key.starts_with("sticker:"))
        || (!discover_open && key.starts_with("discover:img:"))
        || (!settings_open && (key.starts_with("app_icon:") || key == "video-background:upsell-art"))
        || (!quests_open && (key.starts_with("quest-reward:") || key.starts_with("quests:")))
        || (!nitro_open && (key.starts_with("nitro-art:") || key.starts_with("nitro-home:")))
        || (!nitro_open
            && !quests_open
            && !settings_open
            && key.starts_with("https://")
            && key == url
            && (url.contains("/assets/content/")
                || url.contains("/promotions/premium-marketing/")))
}

fn elapsed_off_route(
    slot: &'static std::thread::LocalKey<std::cell::Cell<Option<Instant>>>,
    active: bool,
    now: Instant,
    idle: Duration,
) -> bool {
    if active {
        slot.set(None);
        return false;
    }
    match slot.get() {
        Some(left) => now.saturating_duration_since(left) >= idle,
        None => {
            slot.set(Some(now));
            false
        }
    }
}

/// Keeps the newest [`KEEP_MESSAGES`] of a list that is over [`MESSAGE_LIMIT`], oldest first as the store keeps them.
/// Whether it shortened the list.
#[cfg(test)]
fn keep_newest<T>(messages: &mut Vec<T>) -> bool {
    if messages.len() <= MESSAGE_LIMIT {
        return false;
    }
    messages.drain(..messages.len() - KEEP_MESSAGES);
    true
}

impl Root {
    fn combined_media_bytes(&self) -> usize {
        super::image_cache::used_bytes()
            + self.images.encoded_bytes()
            + self.gif_tiles.borrow().decoded_used()
            + self.member_avatars.borrow().tracked_bytes()
            + {
                let pe = self.profile_effects.borrow();
                pe.decoded_bytes() + pe.encoded_bytes()
            }
            + {
                let sp = self.sticker_ui.player.borrow();
                sp.total_bytes() + sp.encoded_bytes()
            }
    }

    /// Releases what the surfaces hold that no view is using.
    fn trim_memory(&mut self, cx: &mut gpui::App) {
        let empty = std::collections::HashSet::new();
        self.trim_memory_with(false, &empty, cx);
        trim_gpui_buffers_if_idle(Instant::now(), self.idle_route(), cx);
        self.update_power_mode(cx);
    }

    fn idle_route(&self) -> IdleRoute {
        IdleRoute {
            guild: self.guild,
            channel: self.channel,
            shop: self.shop_active(),
            discover: self.discover_active(),
            quests: self.quests_active(),
            nitro: self.nitro_open && self.guild.is_none() && self.channel.is_none(),
            settings: self.settings.is_some(),
        }
    }

    /// Collects the image ids currently pinned by painted images, animated tiles, member avatar composites,
    /// visible static nameplates, the open GIF picker, and active stickers.
    pub(super) fn protected_image_ids(&self) -> std::collections::HashSet<u64> {
        let mut protected = super::image_cache::protected_ids();
        protected.extend(self.gif_tiles.borrow().active_image_ids());
        protected.extend(self.member_avatars.borrow().active_image_ids());
        for sku in self.nameplates.borrow().active_skus() {
            if let Some(image_id) = self.images.peek_id(&format!("nameplate:{sku}")) {
                protected.insert(image_id);
            }
        }
        let gifs_open = self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.tab == super::picker::Tab::Gifs);
        if gifs_open && let Some(gifs) = self.gifs.as_ref() {
            let shown = gifs.shown.borrow();
            protected.extend(shown_picker_ids(&shown, |key| self.images.peek_id(key)));
        }
        for sticker_id in self.sticker_ui.player.borrow().active_sticker_ids() {
            if let Some(image_id) = self.images.peek_id(&super::stickers::art_key(sticker_id)) {
                protected.insert(image_id);
            }
        }
        protected
    }

    /// The timer's pass with the encoded pictures held to their pressure budgets, clearing unshown server-recoverable
    /// channels, enforcing [`dc_state::StoreBudget::CRITICAL`] (including partial 50-message trims for closed channels
    /// holding unsent/ephemeral/logged messages), and applying LRU profile retention prioritizing `shown_users()`.
    /// `extra_protected` carries image ids snapshotted before a release stage cleared decoded/composite tables.
    pub(super) fn trim_memory_under_pressure(
        &mut self,
        extra_protected: &std::collections::HashSet<u64>,
        cx: &mut gpui::App,
    ) {
        self.clear_unshown_channels();
        self.trim_memory_with(true, extra_protected, cx);
    }

    fn trim_memory_with(
        &mut self,
        pressure: bool,
        extra_protected: &std::collections::HashSet<u64>,
        cx: &mut gpui::App,
    ) {
        let now = Instant::now();
        super::image_cache::sync_painted();
        self.sticker_ui.player.borrow_mut().trim_idle(now);
        self.profile_effects.borrow_mut().trim_idle(now);
        super::lottie_icon::trim_idle(now, cx);
        let mut protected = self.protected_image_ids();
        protected.extend(extra_protected.iter().copied());
        let shop_idle = (!self.shop_active()).then_some(SHOP_CLOSED_IDLE_MS);
        // The Shop pictures' ids, to drop their decoded copies too once they leave memory.
        let shop_ids: std::collections::HashMap<String, u64> = if shop_idle.is_some() {
            self.images
                .keys_with_url(|_| true)
                .into_iter()
                .filter(|key| key.starts_with("shop:img:"))
                .filter_map(|key| self.images.peek_id(&key).map(|id| (key, id)))
                .collect()
        } else {
            std::collections::HashMap::new()
        };
        let under_pressure = pressure || self.combined_media_bytes() > COMBINED_PRESSURE_BYTES;
        let dropped = if under_pressure {
            self.images.evict_with_shop_idle(
                super::image_retry::now_ms(),
                &protected,
                PRESSURE_ENCODED_BUDGET,
                PRESSURE_ENCODED_SOFT,
                PRESSURE_ENCODED_IDLE_MS,
                PRESSURE_ENCODED_RECENT_MS,
                shop_idle,
            )
        } else {
            self.images.evict_with_shop_idle(
                super::image_retry::now_ms(),
                &protected,
                super::image_retry::ENCODED_BUDGET,
                super::image_retry::ENCODED_BUDGET * 3 / 4,
                super::image_retry::ENCODED_IDLE_MS,
                super::image_retry::ENCODED_RECENT_MS,
                shop_idle,
            )
        };
        let released: std::collections::HashSet<u64> = dropped
            .iter()
            .filter_map(|key| shop_ids.get(key).copied())
            .collect();
        if !released.is_empty() {
            super::image_cache::release(&released, cx);
        }
        for key in dropped {
            #[cfg(feature = "capture")]
            if crate::net::is_picker_image(&key) {
                super::gif_tiles::losses::bump(&super::gif_tiles::losses::EVICTED_PICKER);
            }
            self.requested.remove(&key);
        }
        if thins_drawn() {
            // What is on screen keeps its bytes: a new size of it decodes at once instead of waiting for the disk.
            let mut hollow = super::image_cache::hollow_ids();
            hollow.retain(|id| !protected.contains(id));
            if !hollow.is_empty() {
                for thin in self.images.thin_drawn(&hollow, thinnable) {
                    super::image_cache::thin(&thin);
                }
            }
        }
        let tracked = super::image_cache::tracked_ids();
        let cells_shown = self.picker.is_some()
            || self.autocomplete.open.is_some()
            || self.inventory_popout_is_open();
        let now_ms = super::image_retry::now_ms();
        if !cells_shown
            && self.images.has_idle_cells(now_ms, CELLS_IDLE_MS)
            && crate::net::emoji_cell_packs_kept()
            && self
                .images
                .drop_idle_cells(now_ms, CELLS_IDLE_MS, &tracked)
        {
            // The next surface to draw a cell asks for the sheet again, which reads the cells' pack.
            self.requested.remove("emoji-sheet");
        }
        let mut skip_surface = protected.clone();
        skip_surface.extend(tracked.iter().copied());
        let stickers_shown = self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.tab == super::picker::Tab::Stickers)
            || self.autocomplete.open.is_some()
            || self.sticker_popout.is_some();
        let shop_open = self.shop_active();
        let discover_open = self.discover_active();
        let settings_open = self.settings.is_some();
        let quests_open = self.quests_active();
        let nitro_open = self.nitro_open && self.guild.is_none() && self.channel.is_none();
        let surface_dropped =
            self.images
                .evict_matching_idle(now_ms, CLOSED_SURFACE_IDLE_MS, &skip_surface, |key, url| {
                    closed_surface_evictable(
                        key,
                        url,
                        stickers_shown,
                        discover_open,
                        settings_open,
                        quests_open,
                        nitro_open,
                    ) && crate::net::disk_cacheable_raw_image(key, url)
                });
        for key in surface_dropped {
            self.requested.remove(&key);
        }
        let mut gone = self.images.take_gone_ids();
        gone.extend(self.images.take_stale_unpainted_ids(
            now_ms,
            UNPAINTED_IDLE_MS,
            &tracked,
            &protected,
        ));
        if !gone.is_empty() {
            super::image_cache::forget_unpainted(&gone, cx);
        }
        let sticker_picker_open = self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.tab == super::picker::Tab::Stickers);
        let gif_picker_open = self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.tab == super::picker::Tab::Gifs);
        if (!sticker_picker_open && pressure)
            || elapsed_off_route(
                &STICKER_PICKER_LEFT_AT,
                sticker_picker_open,
                now,
                CLOSED_SURFACE_IDLE,
            )
        {
            self.sticker_ui.clear_picker();
        }
        if (!gif_picker_open && pressure)
            || elapsed_off_route(
                &GIF_PICKER_LEFT_AT,
                gif_picker_open,
                now,
                CLOSED_SURFACE_IDLE,
            )
        {
            self.gifs = None;
            prune_idle_gif_search_json(&mut self.fetched);
        }
        let can_drop_shop = !shop_open
            && self.shop.modal.is_none()
            && self.shop.checkout.is_none()
            && self.shop.fiat_checkout.is_none()
            && self.shop_product_embed_preview.is_none();
        let drop_shop_json = (can_drop_shop && pressure)
            || elapsed_off_route(&SHOP_LEFT_AT, !can_drop_shop, now, CATALOG_JSON_IDLE);
        let drop_discover_json = (!discover_open && pressure)
            || elapsed_off_route(&DISCOVER_LEFT_AT, discover_open, now, CATALOG_JSON_IDLE);
        if drop_shop_json {
            let mut keep_skus = std::collections::HashSet::new();
            if !self.shop.products.is_empty() {
                keep_skus.extend(self.shop.wishlist.iter().cloned());
                for (key, value) in &self.fetched {
                    if key.starts_with("profile-wishlist:") {
                        for (sku, _) in super::dm_profile::wishlist_entries(value) {
                            keep_skus.insert(sku);
                        }
                    }
                }
            }
            self.shop.release_idle_catalog(&keep_skus);
        }
        if drop_discover_json {
            self.discover.release_idle_catalog();
        }
        if drop_shop_json || drop_discover_json {
            prune_idle_catalog_json(
                &mut self.fetched,
                &mut self.requested,
                drop_shop_json,
                drop_discover_json,
            );
        }
        let budget = if pressure {
            dc_state::StoreBudget::CRITICAL
        } else {
            dc_state::StoreBudget::NORMAL
        };
        let pins = self.build_store_pins();
        self.stores.enforce_budget(&budget, &pins);
        PROFILE_LRU.with(|lru| {
            prune_profiles_lru(
                &mut self.fetched,
                &mut self.requested,
                &mut lru.borrow_mut(),
                &pins.protected_users,
                budget.max_profiles,
            );
        });
        self.prune_ephemeral_fetched();
        self.images.shrink_sparse();
        super::image_retry::shrink_map_if_sparse(&mut self.fetched);
        super::image_retry::shrink_set_if_sparse(&mut self.requested);
    }

    /// Channels directly displayed in the main pane, thread split, or `SidebarChat` (docked or popped out).
    fn open_channel_set(&self) -> std::collections::HashSet<dc_state::Id> {
        let mut shown = std::collections::HashSet::new();
        shown.extend(self.channel);
        shown.extend(self.thread_side.as_ref().map(|side| side.thread));
        shown.extend(super::plugin_hooks::sidebar_chat::shown_channels());
        shown
    }

    /// The people whose fetched profile is on screen: this account, the open profiles, the open DM's recipient, and
    /// (bounded by [`MAX_PLUGIN_PROFILES`]) visible message authors / DM recipients / member-list rows when a plugin
    /// reading cached `profile:*` entries is active.
    fn shown_users(&self) -> std::collections::HashSet<dc_state::Id> {
        let mut keep = std::collections::HashSet::new();
        keep.extend(self.stores.current_user.as_ref().map(|user| user.id));
        keep.extend(self.profile.as_ref().map(|profile| profile.user));
        keep.extend(self.full_profile.as_ref().map(|profile| profile.user));
        keep.extend(
            self.current_dm()
                .and_then(|channel| self.stores.dm_recipient(channel))
                .map(|user| user.id),
        );
        let chat_profile_plugin = super::plugin_hooks::message_pronouns::on()
            || super::plugin_hooks::show_badges_in_chat::on();
        let banners_plugin = super::plugin_hooks::banners_everywhere::config().is_some();
        if chat_profile_plugin {
            let channels = self.open_channel_set();
            for channel in channels {
                if let Some(messages) = self.stores.messages.get(&channel) {
                    for message in messages.iter().rev() {
                        if keep.len() >= MAX_PLUGIN_PROFILES {
                            return keep;
                        }
                        keep.insert(message.author.id);
                    }
                }
            }
        }
        if banners_plugin {
            for dm in &self.stores.private_channels {
                for &recipient in &dm.recipients {
                    if keep.len() >= MAX_PLUGIN_PROFILES {
                        return keep;
                    }
                    keep.insert(recipient);
                }
            }
            if let Some(guild) = self.guild
                && let Some(list) = self.stores.member_lists.get(&guild)
            {
                for row in &list.rows {
                    if keep.len() >= MAX_PLUGIN_PROFILES {
                        return keep;
                    }
                    if let dc_state::member_list::Row::Member { user, .. } = row {
                        keep.insert(user.id);
                    }
                }
            }
        }
        keep
    }

    /// Open channels plus thread starter references and open thread-browser threads whose latest messages are visible.
    fn pinned_channel_set(&self) -> std::collections::HashSet<dc_state::Id> {
        let mut shown = self.open_channel_set();
        // A shown channel's "started a thread" cards and the thread browser's cards show their threads' latest
        // message, which is not fetched again while they stay open.
        let referenced: Vec<dc_state::Id> = shown
            .iter()
            .filter_map(|channel| self.stores.messages.get(channel))
            .flat_map(|messages| {
                messages
                    .iter()
                    .filter_map(|message| message.reference_channel_id)
            })
            .collect();
        shown.extend(referenced);
        if (self.thread_browser.is_some() || self.thread_modal)
            && let Some(guild) = self.current_guild()
        {
            shown.extend(guild.threads.iter().map(|thread| thread.id));
        }
        shown
    }

    fn build_store_pins(&mut self) -> dc_state::StorePins {
        let open_channels = self.pinned_channel_set();
        for &channel in &open_channels {
            self.stores.touch_channel(channel);
        }
        let mut active_guilds = std::collections::HashSet::new();
        active_guilds.extend(self.guild);
        for &channel in &open_channels {
            active_guilds.extend(self.stores.guild_of_channel(channel).map(|guild| guild.id));
        }
        dc_state::StorePins {
            open_channels,
            active_guilds,
            protected_users: self.shown_users(),
            logged_messages: super::plugin_hooks::message_logger_logged(),
        }
    }

    /// Forgets the messages of every channel that no surface shows, as the store does for a channel whose kept links
    /// expired (`clear_messages`): opening the channel fetches its newest page again. A channel that holds anything the
    /// server cannot give back is kept (and later partially trimmed to 50 server messages by `enforce_budget`): a
    /// message being sent or that failed, an ephemeral message, or a message the message logger kept.
    fn clear_unshown_channels(&mut self) {
        let shown = self.pinned_channel_set();
        let logged = super::plugin_hooks::message_logger_logged();
        let gone: Vec<dc_state::Id> = self
            .stores
            .messages
            .iter()
            .filter(|(channel, messages)| {
                !shown.contains(*channel) && all_server_recoverable(messages, &logged)
            })
            .map(|(channel, _)| *channel)
            .collect();
        for channel in gone {
            self.stores.clear_messages(channel);
        }
    }

    fn prune_ephemeral_fetched(&mut self) {
        prune_ephemeral_keys(
            &mut self.fetched,
            &mut self.requested,
            self.channel,
            self.game_profile.is_some(),
        );
    }
}

/// How long without a window draw before the periodic timer trims idle GPUI scratch buffers.
const GPUI_IDLE_TRIM_AFTER: Duration = Duration::from_secs(15);
/// Maximum draws across one [`PERIOD`] (10 s) tick still considered quiet (`<= 0.3 draws/s`), so focused idle
/// sessions with occasional presence/typing/caret ticks still reclaim dead GPUI scratch capacity without trimming
/// during active typing, scrolling, animations, or video calls.
const GPUI_QUIET_MAX_DRAWS: u64 = 3;
/// Minimum interval between quiet-rate trims when no draw burst or route change intervened.
const GPUI_QUIET_RETRIM_AFTER: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct IdleRoute {
    guild: Option<dc_state::Id>,
    channel: Option<dc_state::Id>,
    shop: bool,
    discover: bool,
    quests: bool,
    nitro: bool,
    settings: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct IdleTrimState {
    prev_draws: Option<u64>,
    last_trimmed_draw: Option<u64>,
    last_trimmed_at: Option<Instant>,
    last_route: Option<IdleRoute>,
    pending_after_activity: bool,
}

/// Releases high-water GPUI arenas, spare and oversized rendered frame/layout buffers, glyph raster bounds,
/// and idle platform GPU driver staging memory.
pub(super) fn trim_gpui_buffers(cx: &mut gpui::App) {
    cx.trim_frame_buffers();
}

fn idle_trim_due(
    state: &mut IdleTrimState,
    draws: u64,
    last_draw: Option<Instant>,
    route: IdleRoute,
    now: Instant,
) -> bool {
    if state.last_route.is_some_and(|prev| prev != route) {
        state.pending_after_activity = true;
    }
    state.last_route = Some(route);

    let delta_draws = state.prev_draws.map(|prev| draws.saturating_sub(prev));
    state.prev_draws = Some(draws);

    if delta_draws.is_some_and(|delta| delta > GPUI_QUIET_MAX_DRAWS) {
        state.pending_after_activity = true;
    }

    if state.last_trimmed_draw == Some(draws) {
        return false;
    }
    let Some(last_draw_at) = last_draw else {
        return false;
    };

    let fully_idle = now.saturating_duration_since(last_draw_at) >= GPUI_IDLE_TRIM_AFTER;
    let quiet = delta_draws.is_some_and(|delta| delta <= GPUI_QUIET_MAX_DRAWS);
    let quiet_ready = quiet
        && (state.pending_after_activity
            || state
                .last_trimmed_at
                .is_none_or(|at| now.saturating_duration_since(at) >= GPUI_QUIET_RETRIM_AFTER));

    if fully_idle || quiet_ready {
        state.last_trimmed_draw = Some(draws);
        state.last_trimmed_at = Some(now);
        state.pending_after_activity = false;
        true
    } else {
        false
    }
}

fn trim_gpui_buffers_if_idle(now: Instant, route: IdleRoute, cx: &mut gpui::App) {
    thread_local! {
        static STATE: std::cell::Cell<IdleTrimState> = const { std::cell::Cell::new(IdleTrimState {
            prev_draws: None,
            last_trimmed_draw: None,
            last_trimmed_at: None,
            last_route: None,
            pending_after_activity: false,
        }) };
    }
    let draws = gpui::draw_phase_totals().3;
    let mut state = STATE.get();
    let due = idle_trim_due(&mut state, draws, cx.last_draw_at(), route, now);
    STATE.set(state);
    if due {
        cx.defer(|cx| {
            trim_gpui_buffers(cx);
            crate::heap_trim::wake();
        });
    }
}

/// While the GIF tab is open, the pictures of the view it shows stay in memory, scrolled out of sight or not:
/// scrolling back must not wait for the disk. Only that view's: the pictures of searches left behind, and all of
/// them once the picker is closed, follow the usual rules and come back from the disk cache.
fn shown_picker_ids(
    shown: &std::collections::HashSet<String>,
    id_of: impl Fn(&str) -> Option<u64>,
) -> Vec<u64> {
    shown
        .iter()
        .filter(|key| crate::net::is_picker_image(key))
        .filter_map(|key| id_of(key))
        .collect()
}

/// `EPHEMERAL` of the message flags.
#[cfg(test)]
const FLAG_EPHEMERAL: u64 = dc_state::MESSAGE_FLAG_EPHEMERAL;

fn all_server_recoverable(
    messages: &[dc_state::Message],
    logged: &std::collections::HashSet<dc_state::Id>,
) -> bool {
    messages
        .iter()
        .all(|message| dc_state::is_server_recoverable_message(message, logged))
}

#[cfg(test)]
fn can_truncate_channel(
    channel: dc_state::Id,
    messages: &[dc_state::Message],
    shown: &std::collections::HashSet<dc_state::Id>,
    logged: &std::collections::HashSet<dc_state::Id>,
) -> bool {
    !shown.contains(&channel)
        && messages.len() > MESSAGE_LIMIT
        && all_server_recoverable(messages, logged)
}

fn is_shop_catalog_key(key: &str) -> bool {
    matches!(
        key,
        "shop:home" | "shop:orbs" | "shop:apps" | "shop:storefronts"
    ) || key.starts_with("shop:search:")
        || key.starts_with("shop:feed:")
        || key.starts_with("shop:skus:")
        || key.starts_with("shop:collections:")
        || key.starts_with("shop:gameshop:")
}

fn is_discover_catalog_key(key: &str) -> bool {
    key.starts_with("discover:servers:")
        || key.starts_with("discover:apps:")
        || key.starts_with("discover:app:")
        || key.starts_with("discover:profile:")
}

/// Drops transient GIF search and trending-GIF result lists once the GIF picker has been closed.
/// Keeps `gifs:trending` categories, account frecency favorites, and `GifCollections` intact.
fn prune_idle_gif_search_json(fetched: &mut std::collections::HashMap<String, serde_json::Value>) {
    fetched.retain(|key, _| key != "gifs:trending-gifs" && !key.starts_with("gifs:search:"));
}

/// Releases idle `shop:*` and `discover:*` catalog JSON from both `fetched` and `requested` after their parsed view
/// state is dropped, so reopening Shop or Discover cleanly re-fetches instead of stalling behind a stale sentinel.
/// `shop:purchases` keeps its `requested` mark (`owned_skus` stays cached); `shop:profile` and `profile:*` stay intact.
fn prune_idle_catalog_json(
    fetched: &mut std::collections::HashMap<String, serde_json::Value>,
    requested: &mut std::collections::HashSet<String>,
    drop_shop: bool,
    drop_discover: bool,
) {
    if drop_shop {
        fetched.retain(|key, _| key != "shop:purchases" && !is_shop_catalog_key(key));
        requested.retain(|key| !is_shop_catalog_key(key));
    }
    if drop_discover {
        fetched.retain(|key, _| !key.starts_with("discover:lurk:") && !is_discover_catalog_key(key));
        requested.retain(|key| !is_discover_catalog_key(key));
    }
}

fn profile_key_user(key: &str) -> Option<dc_state::Id> {
    key.strip_prefix("profile:")?
        .split(':')
        .next()?
        .parse::<dc_state::Id>()
        .ok()
}

/// Bounds fetched `profile:*` entries to `cap` using LRU eviction while always preserving every user in
/// `keep_users` (prioritizing `shown_users()` for `BannersEverywhere`, `MessagePronouns`, and `ShowBadgesInChat`).
fn prune_profiles_lru(
    fetched: &mut std::collections::HashMap<String, serde_json::Value>,
    requested: &mut std::collections::HashSet<String>,
    lru: &mut ProfileLru,
    keep_users: &std::collections::HashSet<dc_state::Id>,
    cap: usize,
) {
    lru.order.retain(|key, _| fetched.contains_key(key));
    let mut keys: Vec<String> = fetched
        .keys()
        .filter(|key| key.starts_with("profile:"))
        .cloned()
        .collect();
    keys.sort_unstable();
    let mut evictable: Vec<(u64, String)> = Vec::new();
    for key in &keys {
        if profile_key_user(key).is_some_and(|id| keep_users.contains(&id)) {
            lru.touch(key);
        } else {
            let seq = lru.ensure_known(key);
            evictable.push((seq, key.clone()));
        }
    }
    if keys.len() > cap {
        let excess = keys.len() - cap;
        evictable.sort_unstable();
        for (_, key) in evictable.into_iter().take(excess) {
            fetched.remove(&key);
            requested.remove(&key);
            lru.order.remove(&key);
        }
    }
    super::image_retry::shrink_map_if_sparse(&mut lru.order);
}

fn prune_ephemeral_keys(
    fetched: &mut std::collections::HashMap<String, serde_json::Value>,
    requested: &mut std::collections::HashSet<String>,
    open_channel: Option<dc_state::Id>,
    keep_game_profiles: bool,
) {
    if fetched.len() <= FETCHED_TOTAL_THRESHOLD {
        return;
    }
    let (mut games, mut apps, mut pins) = (0usize, 0usize, 0usize);
    for key in fetched.keys() {
        if key.starts_with("game-profile:") {
            games += 1;
        } else if key.starts_with("presence-app:") {
            apps += 1;
        } else if key.starts_with("pins:") {
            pins += 1;
        }
    }
    let drop_games = !keep_game_profiles && games > FETCHED_ACTIVITY_CAP;
    let drop_apps = apps > FETCHED_ACTIVITY_CAP;
    let drop_pins = pins > FETCHED_PINS_CAP;
    if !drop_games && !drop_apps && !drop_pins {
        return;
    }

    let mut gone = Vec::new();
    for key in fetched.keys() {
        if (drop_games && key.starts_with("game-profile:"))
            || (drop_apps && key.starts_with("presence-app:"))
        {
            gone.push(key.clone());
        } else if drop_pins && let Some(rest) = key.strip_prefix("pins:") {
            let id = rest.parse::<dc_state::Id>().ok();
            if id != open_channel {
                gone.push(key.clone());
            }
        }
    }
    for key in gone {
        fetched.remove(&key);
        requested.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_open_gif_picker_keeps_the_pictures_of_its_view_only() {
        let shown: std::collections::HashSet<String> = [
            "gif:1",
            "gif-category:cats",
            "gif-col:Saved",
            "gif:gone",
            "attachment:9",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let held = |key: &str| match key {
            "gif:1" => Some(1),
            "gif-category:cats" => Some(2),
            "gif-col:Saved" => Some(3),
            "attachment:9" => Some(4),
            // Evicted already, or another search's tile not shown now: nothing to keep.
            _ => None,
        };
        let mut ids = shown_picker_ids(&shown, held);
        ids.sort_unstable();
        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn a_long_list_keeps_its_newest_messages() {
        let mut list: Vec<u32> = (0..130).collect();
        assert!(keep_newest(&mut list));
        assert_eq!(list.len(), KEEP_MESSAGES);
        assert_eq!(list.first(), Some(&70));
        assert_eq!(list.last(), Some(&129));
    }

    #[test]
    fn a_list_at_the_limit_is_left_alone() {
        let mut list: Vec<u32> = (0..MESSAGE_LIMIT as u32).collect();
        assert!(!keep_newest(&mut list));
        assert_eq!(list.len(), MESSAGE_LIMIT);
    }

    #[test]
    fn profiles_lru_keeps_shown_users_and_enforces_normal_and_critical_caps() {
        let mut fetched = std::collections::HashMap::new();
        let mut requested = std::collections::HashSet::new();
        let mut lru = ProfileLru::default();
        for i in 1..=260u64 {
            let key = format!("profile:{i}");
            fetched.insert(key.clone(), serde_json::json!({}));
            requested.insert(key.clone());
            lru.touch(&key);
        }
        fetched.insert("profile:8:42".to_owned(), serde_json::json!({}));
        requested.insert("profile:8:42".to_owned());
        fetched.insert("pins:3".to_owned(), serde_json::json!({}));
        requested.insert("pins:3".to_owned());

        // Oldest user 7 is currently shown (e.g. BannersEverywhere / MessagePronouns / ShowBadgesInChat).
        let keep = std::collections::HashSet::from([7u64, 8u64]);
        prune_profiles_lru(
            &mut fetched,
            &mut requested,
            &mut lru,
            &keep,
            dc_state::StoreBudget::NORMAL.max_profiles,
        );
        let profile_count = fetched.keys().filter(|k| k.starts_with("profile:")).count();
        assert_eq!(profile_count, 200);
        assert!(fetched.contains_key("profile:7"));
        assert!(fetched.contains_key("profile:8"));
        assert!(fetched.contains_key("profile:8:42"));
        assert!(fetched.contains_key("profile:260"));
        assert!(!fetched.contains_key("profile:1"));
        assert!(!requested.contains("profile:1"));
        assert!(fetched.contains_key("pins:3"));

        // Under Critical pressure, keep up to 50 LRU profiles (not all-or-nothing 0), still keeping shown users.
        prune_profiles_lru(
            &mut fetched,
            &mut requested,
            &mut lru,
            &keep,
            dc_state::StoreBudget::CRITICAL.max_profiles,
        );
        let profile_count = fetched.keys().filter(|k| k.starts_with("profile:")).count();
        assert_eq!(profile_count, 50);
        assert!(fetched.contains_key("profile:7"));
        assert!(fetched.contains_key("profile:8"));
        assert!(fetched.contains_key("profile:8:42"));
        assert!(fetched.contains_key("profile:260"));
        assert!(!fetched.contains_key("profile:100"));
        assert!(!requested.contains("profile:100"));

        // When shown_users exceeds cap, every shown user still stays protected.
        let many_shown: std::collections::HashSet<dc_state::Id> = (210..=270).collect();
        for &id in &many_shown {
            fetched.insert(format!("profile:{id}"), serde_json::json!({}));
        }
        prune_profiles_lru(
            &mut fetched,
            &mut requested,
            &mut lru,
            &many_shown,
            dc_state::StoreBudget::CRITICAL.max_profiles,
        );
        for &id in &many_shown {
            assert!(fetched.contains_key(&format!("profile:{id}")));
        }
        assert!(!fetched.contains_key("profile:7"));
    }

    #[test]
    fn ephemeral_fetched_prunes_excess_while_keeping_active_entries() {
        let mut fetched = std::collections::HashMap::new();
        let mut requested = std::collections::HashSet::new();
        for i in 1..=160u64 {
            let k = format!("game-profile:{i}");
            fetched.insert(k.clone(), serde_json::json!([]));
            requested.insert(k);
        }
        for i in 1..=160u64 {
            let k = format!("presence-app:{i}");
            fetched.insert(k.clone(), serde_json::json!({}));
            requested.insert(k);
        }
        fetched.insert("pins:42".to_owned(), serde_json::json!([]));
        for i in 1..=40u64 {
            fetched.insert(format!("pins:{}", 100 + i), serde_json::json!([]));
        }
        prune_ephemeral_keys(&mut fetched, &mut requested, Some(42), false);
        assert!(!fetched.contains_key("game-profile:1"));
        assert!(!requested.contains("game-profile:1"));
        assert!(!fetched.contains_key("presence-app:1"));
        assert!(fetched.contains_key("pins:42"));
        assert!(!fetched.contains_key("pins:101"));
    }

    #[test]
    fn truncate_protects_thread_side_sidebar_chat_and_logged_messages() {
        let base_msg = dc_state::Message::from_value(&serde_json::json!({
            "id": "1",
            "channel_id": "30",
            "content": "",
            "timestamp": "2026-01-01T00:00:00+00:00",
            "author": {"id": "1", "username": "u"},
        }))
        .expect("message");
        let mut messages: Vec<dc_state::Message> = (1..=(MESSAGE_LIMIT as u64 + 5))
            .map(|id| {
                let mut msg = base_msg.clone();
                msg.id = id;
                msg
            })
            .collect();
        let shown = std::collections::HashSet::from([10u64, 20u64]);
        let empty = std::collections::HashSet::new();
        assert!(!can_truncate_channel(10, &messages, &shown, &empty));
        assert!(!can_truncate_channel(20, &messages, &shown, &empty));
        assert!(can_truncate_channel(30, &messages, &shown, &empty));

        let logged = std::collections::HashSet::from([3u64]);
        assert!(
            !can_truncate_channel(30, &messages, &shown, &logged),
            "channel with message-logger entries must not be truncated"
        );

        messages[0].flags = FLAG_EPHEMERAL;
        assert!(!can_truncate_channel(30, &messages, &shown, &empty));
        messages[0].flags = 0;
        messages[0].state = dc_state::MessageState::Sending;
        assert!(!can_truncate_channel(30, &messages, &shown, &empty));
    }

    #[test]
    fn idle_catalog_json_clears_shop_and_discover_reload_keys_while_keeping_profiles() {
        let mut fetched = std::collections::HashMap::from([
            ("shop:home".to_owned(), serde_json::json!({"blocks": [1, 2]})),
            ("shop:orbs".to_owned(), serde_json::json!({"blocks": [3]})),
            ("shop:skus:1:24".to_owned(), serde_json::json!([1, 2, 3])),
            ("shop:collections:0".to_owned(), serde_json::json!([])),
            ("shop:apps".to_owned(), serde_json::json!([])),
            ("shop:storefronts".to_owned(), serde_json::json!([])),
            ("shop:gameshop:9".to_owned(), serde_json::json!({})),
            ("shop:purchases".to_owned(), serde_json::json!([])),
            ("shop:search:99".to_owned(), serde_json::json!({})),
            ("shop:profile".to_owned(), serde_json::json!({"badges": []})),
            (
                "discover:servers:featured".to_owned(),
                serde_json::json!({"guilds": []}),
            ),
            (
                "discover:servers:search:1".to_owned(),
                serde_json::json!({"guilds": []}),
            ),
            (
                "discover:apps:collections".to_owned(),
                serde_json::json!([]),
            ),
            ("profile:42".to_owned(), serde_json::json!({"user": {}})),
        ]);
        let mut requested: std::collections::HashSet<String> = fetched.keys().cloned().collect();
        // A key previously stripped from `fetched` must still be cleared from `requested`.
        requested.insert("shop:skus:stale:1".to_owned());

        prune_idle_catalog_json(&mut fetched, &mut requested, true, true);
        for cleared in [
            "shop:home",
            "shop:orbs",
            "shop:skus:1:24",
            "shop:skus:stale:1",
            "shop:collections:0",
            "shop:apps",
            "shop:storefronts",
            "shop:gameshop:9",
            "shop:search:99",
            "discover:servers:featured",
            "discover:servers:search:1",
            "discover:apps:collections",
        ] {
            assert!(!fetched.contains_key(cleared), "fetched kept {cleared}");
            assert!(!requested.contains(cleared), "requested kept {cleared}");
        }
        assert!(!fetched.contains_key("shop:purchases"));
        assert!(requested.contains("shop:purchases"));
        assert!(fetched.contains_key("shop:profile"));
        assert!(fetched.contains_key("profile:42"));
    }

    #[test]
    fn idle_gif_search_prune_keeps_categories_and_frecency() {
        let mut fetched = std::collections::HashMap::from([
            ("gifs:trending".to_owned(), serde_json::json!({"categories": []})),
            ("gifs:trending-gifs".to_owned(), serde_json::json!([])),
            ("gifs:search:cats".to_owned(), serde_json::json!([])),
            (
                super::super::actions::FRECENCY_KEY.to_owned(),
                serde_json::json!({"settings": "abc"}),
            ),
        ]);
        prune_idle_gif_search_json(&mut fetched);
        assert!(fetched.contains_key("gifs:trending"));
        assert!(fetched.contains_key(super::super::actions::FRECENCY_KEY));
        assert!(!fetched.contains_key("gifs:trending-gifs"));
        assert!(!fetched.contains_key("gifs:search:cats"));
    }

    #[test]
    fn shop_release_idle_catalog_keeps_wishlisted_products_and_clears_batches() {
        let mut state = super::super::shop::State::default();
        let make_product = |sku: &str| super::super::shop::data::Product {
            sku_id: sku.to_owned(),
            ..Default::default()
        };
        state
            .products
            .insert("keep".to_owned(), make_product("keep"));
        state
            .products
            .insert("drop".to_owned(), make_product("drop"));
        state
            .sku_batches
            .insert("shop:skus:drop:1".to_owned(), vec!["drop".to_owned()]);
        state.absent.insert("missing".to_owned());
        state.home = std::rc::Rc::new(super::super::shop::data::Home {
            categories: vec![super::super::shop::data::Category::default()],
            ..Default::default()
        });
        state.owned_skus.insert("owned".to_owned());

        let keep = std::collections::HashSet::from(["keep".to_owned()]);
        state.release_idle_catalog(&keep);
        assert!(state.home.categories.is_empty());
        assert!(state.products.contains_key("keep"));
        assert!(!state.products.contains_key("drop"));
        assert!(state.sku_batches.is_empty());
        assert!(state.absent.is_empty());
        assert!(state.owned_skus.contains("owned"));
    }

    #[test]
    fn discover_release_idle_catalog_resets_loads_and_keeps_lurks() {
        let mut state = super::super::discover::State::default();
        state.servers.featured = super::super::discover::Load::Ready(Vec::new());
        state
            .servers
            .by_category
            .insert(1, super::super::discover::Load::Ready(Vec::new()));
        state.servers.lurked.push(77);
        state.apps.collections = super::super::discover::Load::Ready(Vec::new());
        state
            .apps
            .details
            .insert(9, super::super::discover::Load::Ready(serde_json::json!({})));

        state.release_idle_catalog();
        assert_eq!(state.servers.featured, super::super::discover::Load::Idle);
        assert!(state.servers.by_category.is_empty());
        assert_eq!(state.servers.lurked, vec![77]);
        assert_eq!(state.apps.collections, super::super::discover::Load::Idle);
        assert!(state.apps.details.is_empty());
    }

    #[test]
    fn closed_surface_evictable_respects_open_surfaces_and_byte_read_exclusions() {
        assert!(closed_surface_evictable(
            "sticker:7",
            "https://discord.com/stickers/7.json",
            false,
            true,
            true,
            true,
            true,
        ));
        assert!(!closed_surface_evictable(
            "sticker:7",
            "https://discord.com/stickers/7.json",
            true,
            false,
            false,
            false,
            false,
        ));
        assert!(!closed_surface_evictable(
            super::super::nitro::home::BACKGROUND_KEY,
            "https://cdn.discordapp.com/assets/bg.png",
            false,
            false,
            false,
            false,
            false,
        ));
        assert!(!closed_surface_evictable(
            "nitro-home:wumpus",
            "https://cdn.discordapp.com/assets/wumpus.webp",
            false,
            false,
            false,
            false,
            false,
        ));
        assert!(!closed_surface_evictable(
            super::super::quests::HERO_VIDEO_KEY,
            "https://cdn.discordapp.com/assets/hero.mp4",
            false,
            false,
            false,
            false,
            false,
        ));
        assert!(closed_surface_evictable(
            "discover:img:https://cdn.discordapp.com/discovery-splashes/1/a.jpg",
            "https://cdn.discordapp.com/discovery-splashes/1/a.jpg",
            true,
            false,
            true,
            true,
            true,
        ));
        assert!(closed_surface_evictable(
            "app_icon:3",
            "https://discord.com/assets/abc.webp",
            true,
            true,
            false,
            true,
            true,
        ));
    }

    #[test]
    fn gpui_idle_trim_waits_for_settled_window_and_dedupes() {
        let base = Instant::now();
        let route = IdleRoute::default();
        let before = base + Duration::from_secs(14);
        let at_limit = base + GPUI_IDLE_TRIM_AFTER;

        let mut state = IdleTrimState::default();
        assert!(!idle_trim_due(&mut state, 1, None, route, at_limit));

        let mut state = IdleTrimState::default();
        assert!(!idle_trim_due(&mut state, 1, Some(base), route, before));

        let mut state = IdleTrimState::default();
        assert!(idle_trim_due(&mut state, 1, Some(base), route, at_limit));
        assert!(!idle_trim_due(&mut state, 1, Some(base), route, at_limit));
        assert!(idle_trim_due(
            &mut state,
            2,
            Some(base),
            route,
            at_limit + Duration::from_secs(1)
        ));
    }

    #[test]
    fn gpui_idle_trim_fires_on_quiet_focused_ticks_and_skips_active_bursts() {
        let t0 = Instant::now();
        let friends = IdleRoute::default();
        let shop = IdleRoute {
            shop: true,
            ..IdleRoute::default()
        };
        let mut state = IdleTrimState::default();

        // First periodic sample records baseline draw count without trimming mid-startup.
        assert!(!idle_trim_due(
            &mut state,
            50,
            Some(t0 + Duration::from_secs(9)),
            friends,
            t0 + Duration::from_secs(10),
        ));

        // Next 10 s on focused Friends has 2 occasional presence/caret draws (<= 3): trims even with recent draw!
        assert!(idle_trim_due(
            &mut state,
            52,
            Some(t0 + Duration::from_secs(18)),
            friends,
            t0 + Duration::from_secs(20),
        ));

        // Continued quiet draws wait for the 30 s cooldown before trimming again.
        assert!(!idle_trim_due(
            &mut state,
            54,
            Some(t0 + Duration::from_secs(28)),
            friends,
            t0 + Duration::from_secs(30),
        ));
        assert!(!idle_trim_due(
            &mut state,
            56,
            Some(t0 + Duration::from_secs(38)),
            friends,
            t0 + Duration::from_secs(40),
        ));
        assert!(idle_trim_due(
            &mut state,
            58,
            Some(t0 + Duration::from_secs(48)),
            friends,
            t0 + Duration::from_secs(50),
        ));

        // Active typing / scrolling / Shop burst (> 3 draws in 10 s): never trims while busy.
        assert!(!idle_trim_due(
            &mut state,
            95,
            Some(t0 + Duration::from_secs(59)),
            shop,
            t0 + Duration::from_secs(60),
        ));
        // Returning to Friends during tail of burst still skips.
        assert!(!idle_trim_due(
            &mut state,
            120,
            Some(t0 + Duration::from_secs(69)),
            friends,
            t0 + Duration::from_secs(70),
        ));
        // Once Friends settles to <= 3 draws per 10 s, trims immediately without waiting 30 s.
        assert!(idle_trim_due(
            &mut state,
            123,
            Some(t0 + Duration::from_secs(79)),
            friends,
            t0 + Duration::from_secs(80),
        ));

        // Route change with only 1-2 draws triggers an immediate post-route trim on the next quiet tick.
        assert!(idle_trim_due(
            &mut state,
            125,
            Some(t0 + Duration::from_secs(89)),
            shop,
            t0 + Duration::from_secs(90),
        ));

        // Zero new draws since last trim: never trims redundantly across repeated 10 s idle ticks.
        for secs in [100, 110, 120, 130] {
            assert!(!idle_trim_due(
                &mut state,
                125,
                Some(t0 + Duration::from_secs(89)),
                shop,
                t0 + Duration::from_secs(secs),
            ));
        }
    }

    #[test]
    fn critical_pre_release_snapshot_protects_on_screen_encoded_assets() {
        let mut images = super::super::image_retry::Images::default();
        let payload = vec![0xAB; 64];
        let mut insert = |key: &str, byte: u8| -> u64 {
            let mut bytes = payload.clone();
            bytes[0] = byte;
            let image = std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Webp, bytes));
            let id = image.id;
            images.remember_url(key, &format!("https://cdn.discordapp.com/test/{byte}.webp"));
            images.insert(key.to_owned(), image);
            id
        };
        let emoji_id = insert("custom-animated:101", 1);
        let avatar_id = insert("avatar:202", 2);
        let nameplate_id = insert("nameplate:303", 3);
        let deco_id = insert("avatar-decoration:404", 4);
        let offscreen_id = insert("attachment:505", 5);

        // Moderate keeps on-screen decoded entries while dropping off-screen ones.
        let mut tracker: super::super::image_cache::Tracker<u8> =
            super::super::image_cache::Tracker::new(1024, Duration::from_secs(60));
        let now = Instant::now();
        tracker.painted(1, [(offscreen_id, 5, 16)], now);
        tracker.painted(1, [(emoji_id, 1, 16), (avatar_id, 2, 16)], now);
        assert_eq!(tracker.evict_idle(now, Duration::ZERO), vec![5]);
        assert_eq!(tracker.len(), 2);

        // Snapshot taken before Critical drops decoded images and sprite composites.
        let mut pre_release = tracker.protected_ids();
        pre_release.extend([nameplate_id, deco_id]);

        // Critical releases all decoded entries before `trim_memory_under_pressure` runs.
        assert_eq!(tracker.take_all().len(), 2);
        assert_eq!(tracker.len(), 0);
        // Simulate sprite-composite caches already cleared: merge post-release ids with the pre-release snapshot.
        let mut protected = tracker.protected_ids();
        protected.extend(pre_release);

        let at_ms = super::super::image_retry::now_ms() + 1_000_000;
        let dropped = images.evict_with_shop_idle(
            at_ms,
            &protected,
            0,
            0,
            0,
            0,
            None,
        );
        assert_eq!(dropped, vec!["attachment:505".to_owned()]);
        assert!(images.contains_key("custom-animated:101"));
        assert!(images.contains_key("avatar:202"));
        assert!(images.contains_key("nameplate:303"));
        assert!(images.contains_key("avatar-decoration:404"));

        // Without the pre-release composite ids, sprite-composite sources would be evicted under Critical pressure.
        let post_only = tracker.protected_ids();
        let mut dropped_without_snapshot =
            images.evict_with_shop_idle(at_ms, &post_only, 0, 0, 0, 0, None);
        dropped_without_snapshot.sort();
        assert_eq!(
            dropped_without_snapshot,
            vec![
                "avatar-decoration:404".to_owned(),
                "nameplate:303".to_owned(),
            ]
        );
    }
}
