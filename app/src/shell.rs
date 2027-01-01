//! The window's root view. It owns the login: which screen shows (the login screen or the main view), where the token
//! lives (the OS credential store), and the network session of the main view. Signing in starts a session without a
//! restart; signing out, a dead token and a gateway close 4004 all end it and bring the login screen back.

use crate::login_art;
use crate::net::{self, Update};
use crate::tray::Action;
use crate::ui::login::{Art, LoginEvent, LoginView};
use crate::ui::{Root, RootEvent};
#[cfg(target_os = "macos")]
use dc_auth::credentials::CredentialError;
use dc_auth::credentials::{ACTIVE, Store};
use dc_proto::identity::Identity;
use dc_proto::secrets::Token;
use gpui::{
    AnyElement, Context, Entity, IntoElement, Render, Subscription, Task, Window, div, prelude::*,
};
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

/// How the app starts.
pub enum Start {
    /// A token was found (the credential store; in capture builds also `secrets.toml`).
    Token(Token),
    Login,
    #[cfg(target_os = "macos")]
    #[cfg_attr(feature = "capture", allow(dead_code))]
    CredentialProblem(CredentialError),
    /// A capture of one login state, with no network: `--login <state>` (capture builds only).
    #[cfg_attr(not(feature = "capture"), allow(dead_code))]
    Preview(String),
}

enum Screen {
    Empty,
    Login(Entity<LoginView>),
    Main(Entity<Root>),
    #[cfg(target_os = "macos")]
    CredentialProblem(CredentialError),
}

pub struct Shell {
    handle: Handle,
    store: Store,
    screen: Screen,
    /// The running session's network task; aborting it closes the gateway (`net::run` shuts it down on drop).
    session: Option<tokio::task::JoinHandle<()>>,
    token: Option<Token>,
    _pump: Option<Task<()>>,
    _art: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
    /// Capture builds never touch the credential store: a run with a test account must not drop the user's login.
    persist: bool,
    /// The next session replaces another account's: its main view announces the switch.
    switched: bool,
    #[cfg(target_os = "macos")]
    credential_load: Option<Task<()>>,
    /// The accounts beside the open one that are listened to for notifications.
    others: crate::other_accounts::Sessions,
    /// Where the running session's updates go.
    updates: Option<mpsc::UnboundedSender<Update>>,
    /// Keeps the window's size and place for the next start (`window_state.rs`).
    _bounds: Subscription,
    /// Mirrors `tray::State::hidden` for the Linux icon's click and first menu item.
    #[cfg(target_os = "linux")]
    window_hidden: bool,
}

impl Shell {
    pub fn new(
        handle: Handle,
        start: Start,
        cached: Option<crate::ui::start_cache::Cached>,
        session: Option<net::Session>,
        #[cfg_attr(not(target_os = "linux"), allow(unused_variables))] hidden: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            handle,
            store: Store::app(),
            screen: Screen::Empty,
            session: None,
            token: None,
            _pump: None,
            _art: None,
            _subscriptions: Vec::new(),
            persist: !cfg!(feature = "capture"),
            switched: false,
            #[cfg(target_os = "macos")]
            credential_load: None,
            others: Default::default(),
            updates: None,
            _bounds: crate::window_state::watch(window, cx),
            #[cfg(target_os = "linux")]
            window_hidden: hidden,
        };
        let shell = cx.entity().downgrade();
        let for_pressure = shell.clone();
        crate::ui::memory_release::watch_pressure(
            move |cx| for_pressure.upgrade().and_then(|shell| shell.read(cx).root()),
            cx,
        );
        // Closing the window hides it to the tray while a tray shows the icon and "Minimize Discord to System Tray" is
        // on: from the desktop's close button and from gravecord's own. On Wayland, `hide_window` unmaps the
        // xdg_toplevel so the window leaves the taskbar while the app stays running in the tray; X11 falls back to
        // minimizing.
        #[cfg(target_os = "linux")]
        {
            let for_close = shell.clone();
            // Plasma logs out only once every Wayland window it closes is gone, so a window that hides would hold the
            // logout, restart or shutdown up. The question goes out off the main thread and the app quits on a yes.
            window.on_window_should_close(cx, move |window, cx| {
                let closes = hide_to_tray(&for_close, window, cx);
                if !closes {
                    cx.spawn(async move |cx| {
                        if cx
                            .background_spawn(async { crate::tray::session_ends() })
                            .await
                        {
                            cx.update(|cx| cx.quit());
                        }
                    })
                    .detach();
                }
                closes
            });
            let for_request = shell.clone();
            window.on_close_request(move |window, cx| hide_to_tray(&for_request, window, cx));
            // Restores from the taskbar, notifications or elsewhere clear the tray's hidden state.
            cx.observe_window_activation(window, |shell: &mut Self, window, cx| {
                if window.is_window_active() {
                    shell.set_hidden(false, cx);
                }
            })
            .detach();
        }
        match start {
            Start::Token(token) => {
                crate::ui::plugin_hooks::passcode_lock::lock_at_start();
                this.start_session(token, cached, session, window, cx);
            }
            Start::Login => this.show_login(false, window, cx),
            #[cfg(target_os = "macos")]
            Start::CredentialProblem(error) => this.screen = Screen::CredentialProblem(error),
            Start::Preview(state) => {
                this.show_login(true, window, cx);
                if let Screen::Login(login) = &this.screen {
                    login.update(cx, |login, cx| login.preview(&state, cx));
                }
            }
        }
        this
    }

    #[cfg(target_os = "linux")]
    fn set_hidden(&mut self, hidden: bool, cx: &mut Context<Self>) {
        self.window_hidden = hidden;
        if let Screen::Main(root) = &self.screen {
            root.update(cx, |root, _| root.set_tray_hidden(hidden));
        }
    }

    /// The main view, while there is one (the capture harness drives it).
    #[cfg_attr(not(feature = "capture"), allow(dead_code))]
    pub fn root(&self) -> Option<Entity<Root>> {
        match &self.screen {
            Screen::Main(root) => Some(root.clone()),
            _ => None,
        }
    }

    #[cfg(target_os = "macos")]
    pub fn open_settings(&self, cx: &mut gpui::App) {
        if let Some(root) = self.root() {
            root.update(cx, |root, cx| root.open_settings_if_closed(cx));
        }
    }

    #[cfg(target_os = "macos")]
    pub fn close_active_tab(&self, cx: &mut gpui::App) -> bool {
        self.root()
            .is_some_and(|root| root.update(cx, |root, cx| root.close_active_tab_for_mac(cx)))
    }

    /// Whether the screen is drawn completely enough to capture.
    #[cfg_attr(not(feature = "capture"), allow(dead_code))]
    pub fn ready(&self, cx: &gpui::App) -> bool {
        match &self.screen {
            Screen::Main(root) => root.read(cx).ready_for_capture(),
            Screen::Login(login) => login.read(cx).has_art(),
            _ => false,
        }
    }

    /// Opens a `discord://` or discord.com link in the main view. False while there is no main view yet or it is
    /// still starting: the caller tries again.
    pub fn open_link(&mut self, url: &str, cx: &mut Context<Self>) -> bool {
        match &self.screen {
            Screen::Main(root) if root.update(cx, |root, _| root.passcode_hold_link(url)) => true,
            Screen::Main(root) if root.read(cx).ready_for_capture() => {
                let root = root.clone();
                root.update(cx, |root, cx| root.open_deep_link(url, cx));
                true
            }
            _ => false,
        }
    }

    /// What reaches the main view from the network task. Returns `false` when the session or app ended.
    fn route(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // Quit is not a main-view matter: the tray menu and the installer's quit request must work from the login
        // screen and while a session is still starting, where the main view does not exist to act on it.
        if quits_from_any_screen(&update) {
            cx.quit();
            return false;
        }
        if matches!(update, Update::Tray(Action::Restart)) {
            return match crate::relaunch::start_successor() {
                Ok(()) => {
                    cx.quit();
                    false
                }
                Err(error) => {
                    tracing::warn!(%error, "restart: could not start a new copy");
                    true
                }
            };
        }
        // The "Hide gravecord" menu item hides the window whatever has focus; the tray icon's click only hides a
        // focused window (see `tray_toggle_hides`).
        #[cfg(target_os = "linux")]
        if let Update::Tray(Action::Hide) = update {
            window.hide_window();
            self.set_hidden(true, cx);
            return true;
        }
        #[cfg(target_os = "linux")]
        if let Update::Tray(Action::Toggle) = update {
            if tray_toggle_hides(
                self.window_hidden,
                window.visibility() == gpui::WindowVisibility::Hidden,
                window.is_window_active(),
                crate::tray::hides_on_close(),
            ) {
                window.hide_window();
                self.set_hidden(true, cx);
            } else {
                window.activate_window();
                self.set_hidden(false, cx);
            }
            return true;
        }
        if matches!(update, Update::Tray(Action::Show)) {
            window.activate_window();
            #[cfg(target_os = "linux")]
            self.set_hidden(false, cx);
            return true;
        }
        // Whether the start cache's key (the account read from the login) is READY's account. Only the answer is
        // kept, never the id: a token of another shape would make every start a cold one without this saying so.
        if let Update::Dispatch { name, data } = &update
            && name == "READY"
        {
            let keyed = self
                .token
                .as_ref()
                .and_then(|token| crate::ui::start_cache::token_account(token.expose()));
            let live = data["user"]["id"].as_str().and_then(|id| id.parse().ok());
            crate::start_trace::mark(if keyed.is_some() && keyed == live {
                "cache_key_matches"
            } else {
                "cache_key_differs"
            });
        }
        if let Update::System(event) = &update {
            self.others.system(*event);
        }
        match (update, &self.screen) {
            (Update::AuthFailed, Screen::Main(root)) => {
                debug!("the stored login is dead");
                root.update(cx, |root, cx| root.leave_for_logout(cx));
                self.end_session(false, window, cx);
                false
            }
            (Update::TokenRenewed(token), Screen::Main(_)) => {
                self.adopt_token(token);
                true
            }
            (Update::Tray(action), Screen::Main(root)) => {
                root.update(cx, |root, cx| {
                    root.update(Update::Tray(action), cx);
                    if root.tray_action_opened_dialog(action) {
                        crate::notifications::restore_window(window);
                    }
                });
                true
            }
            (update, Screen::Main(root)) => {
                if matches!(
                    &update,
                    Update::NotificationClicked(_)
                        | Update::OtherAccountClicked { .. }
                        | Update::Rpc(dc_rpc::Event::InviteBrowser { .. })
                ) {
                    crate::notifications::restore_window(window);
                }
                root.update(cx, |root, cx| root.update(update, cx));
                true
            }
            _ => true,
        }
    }

    fn start_session(
        &mut self,
        token: Token,
        preloaded: Option<crate::ui::start_cache::Cached>,
        session: Option<net::Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(target_os = "macos")]
        self.credential_load.take();
        crate::ui::leave_login_theme();
        // A start with a stored login began its session before the window (`main.rs`); a sign in starts it here.
        let net::Session {
            updates: hook_tx,
            mut update_rx,
            requests: request_tx,
            task,
        } = session.unwrap_or_else(|| net::Session::start(&self.handle, token.clone()));
        let account = crate::ui::start_cache::token_account(token.expose());
        let cached = preloaded
            .filter(|cached| cached.account() == account)
            .or_else(|| crate::ui::start_cache::load(account, |_| {}));
        self.session = Some(task);
        self.token = Some(token);
        self.updates = Some(hook_tx.clone());
        let mut cached = cached;
        let pictures = cached
            .as_mut()
            .map(|cached| std::mem::take(&mut cached.pictures))
            .unwrap_or_default();
        // With nothing kept from the last run there is nothing true to draw before READY: the connecting screen
        // covers the window as the official's does (module 596339 `NU`), its bundled spinner decoded off the UI thread.
        // Capture builds: `GRAVECORD_NO_CONNECTING=1` starts as the build before the connecting screen did (a recording
        // run keeps the screen's work out of the server times it records), `GRAVECORD_NO_SPINNER=1` shows the screen
        // without decoding its clip.
        let switch =
            |name: &str| cfg!(feature = "capture") && std::env::var(name).as_deref() == Ok("1");
        let connecting = cached.is_none() && !switch("GRAVECORD_NO_CONNECTING");
        if connecting && !switch("GRAVECORD_NO_SPINNER") {
            let spinner_tx = hook_tx.clone();
            self.handle.spawn_blocking(move || {
                if let Some(clip) = crate::spinner::load_cached() {
                    let _ = spinner_tx.send(net::Update::Spinner(std::sync::Arc::new(clip)));
                }
            });
        }
        let root = cx.new(|cx| Root::new(request_tx, hook_tx, cx));
        root.update(cx, |root, cx| {
            root.update_image_scale(window);
            // The cached pictures start decoding first, on the background threads, while the rest of the cache is
            // applied here: the first frame has them decoded.
            root.add_start_pictures(pictures);
            root.decode_start_pictures(window, cx);
            match cached {
                Some(cached) => root.apply_cache(cached, cx),
                None if connecting => root.show_connecting_screen(),
                None => {}
            }
        });
        if std::mem::take(&mut self.switched) {
            root.update(cx, |root, _| root.announce_switch());
        }
        crate::ui::bind_focus(&root, window, cx);
        crate::ui::memory_trim::start(&root, cx);
        crate::ui::mem_report::start(&root, cx);
        self._subscriptions = vec![
            cx.subscribe_in(&root, window, |this, _, event, window, cx| match event {
                RootEvent::AccountSeen(id) => this.keep_account_token(*id),
                RootEvent::AccountRemoved(id) => this.forget_account_token(*id),
                RootEvent::SwitchAccount(id) => {
                    this.switch_account(*id, None, window, cx);
                }
                RootEvent::WatchAccounts { accounts, delay } => {
                    this.watch_accounts(accounts, *delay);
                }
                RootEvent::OpenInAccount { account, channel } => {
                    this.switch_account(*account, Some(*channel), window, cx);
                }
                RootEvent::AddAccount => this.add_account(window, cx),
                RootEvent::LogOut => {
                    if !crate::inert::skip("log out") {
                        crate::ui::start_cache::forget();
                        if let Some(account) = this
                            .token
                            .as_ref()
                            .and_then(|token| crate::ui::start_cache::token_account(token.expose()))
                        {
                            crate::ui::forget_search_history(account);
                        }
                        this.end_session(true, window, cx);
                    }
                }
            }),
        ];
        // A main view that opens while the window is hidden (a start in the tray, another account) says so in its menu.
        #[cfg(target_os = "linux")]
        root.update(cx, |root, _| root.set_tray_hidden(self.window_hidden));
        self.screen = Screen::Main(root);
        self._pump = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some(first) = update_rx.recv().await {
                let mut batch = Vec::with_capacity(16);
                batch.push(first);
                while batch.len() < 64 {
                    match update_rx.try_recv() {
                        Ok(next) => batch.push(next),
                        Err(_) => break,
                    }
                }
                if this
                    .update_in(cx, |this, window, cx| {
                        for update in batch {
                            if !this.route(update, window, cx) {
                                break;
                            }
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
        }));
        cx.notify();
    }

    /// Ends the session and shows the login screen. `server`: the user asked to log out, so the token is retired at
    /// Discord too; a token Discord already refused is only dropped here.
    fn end_session(&mut self, server: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_account_session(cx);
        if let Some(session) = self.session.take() {
            session.abort();
        }
        self._pump = None;
        let token = self.token.take();
        if self.persist {
            let store = self.store.clone();
            self.handle.spawn_blocking(move || {
                if let Err(error) = store.forget(ACTIVE) {
                    warn!("the stored login could not be removed: {error:?}");
                }
            });
        }
        if server && let Some(token) = token {
            self.handle.spawn(async move {
                if let Ok(api) = dc_auth::api::AuthApi::pinned(Identity::new()) {
                    let _ = api.logout(&token).await;
                }
            });
        }
        self.show_login(false, window, cx);
    }

    /// `offline` (a `--login <state>` capture) starts no controller: nothing reaches the network, and the state shown
    /// is the one the preview set.
    fn show_login(&mut self, offline: bool, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        self.credential_load.take();
        // The reused window may still name a private conversation in the Window menu.
        window.set_window_title(crate::branding::PRODUCT_NAME);
        crate::ui::enter_login_theme();
        let login = self.new_login(offline, cx);
        login.update(cx, |login, cx| login.focus_first(window, cx));
        self._subscriptions =
            vec![
                cx.subscribe_in(&login, window, |this, _, event, window, cx| match event {
                    LoginEvent::Success(token) => this.signed_in(token.clone(), window, cx),
                }),
            ];
        self.load_art(&login, cx);
        self.screen = Screen::Login(login);
        self._pump = None;
        cx.notify();
    }

    /// The login screen's pictures (the artwork, the QR code's logo): from the CDN once, then from disk.
    fn load_art(&mut self, login: &Entity<LoginView>, cx: &mut Context<Self>) {
        let (art_tx, mut art_rx) = mpsc::unbounded_channel();
        if let Ok(client) = dc_http::Client::new(Token::new(""), Identity::new()) {
            self.handle.spawn(async move {
                let _ = art_tx.send(login_art::load(&client).await);
            });
        }
        let view = login.downgrade();
        self._art = Some(cx.spawn(async move |_, cx| {
            if let Some(bytes) = art_rx.recv().await {
                let art = Art::from_bytes(bytes);
                let _ = view.update(cx, |login, cx| login.set_art(art, cx));
            }
        }));
    }

    /// A login screen with its own auth controller and avatar fetcher. `offline` starts no controller.
    fn new_login(&mut self, offline: bool, cx: &mut Context<Self>) -> Entity<LoginView> {
        // The controller spawns its tasks on the current runtime.
        if !offline {
            // What the login page's profile carries from earlier launches: its installation id and Discord's cookies.
            crate::net::load_installation_id();
            if let Some(dir) = crate::storage::data_dir() {
                dc_http::chromium::keep_cookies_in(dir.join("cookies.json"));
            }
        }
        let guard = self.handle.enter();
        let started = (!offline).then(|| dc_auth::spawn(dc_auth::Config::pinned()));
        drop(guard);
        let (commands, events) = match started {
            Some(Ok(pair)) => pair,
            other => {
                if let Some(Err(error)) = other {
                    warn!("the login controller did not start: {error}");
                }
                let (commands, _) = mpsc::unbounded_channel();
                let (_, events) = mpsc::unbounded_channel();
                (commands, events)
            }
        };
        let (avatar_request_tx, mut avatar_request_rx) =
            mpsc::unbounded_channel::<(String, String)>();
        let (avatar_tx, avatar_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let client = dc_http::Client::new(Token::new(""), Identity::new())
            .ok()
            .map(std::sync::Arc::new);
        if let Some(client) = client {
            self.handle.spawn(async move {
                while let Some((user, hash)) = avatar_request_rx.recv().await {
                    if let Some(bytes) = login_art::avatar(&client, &user, &hash).await {
                        let _ = avatar_tx.send(bytes);
                    }
                }
            });
        }
        cx.new(|cx| LoginView::new(commands, events, Some((avatar_request_tx, avatar_rx)), cx))
    }

    /// The Add Account dialog opened (module 365225): a login screen drawn inside it. Its success switches to the new
    /// account as `switchAccountToken` does: this session ends without retiring its token (kept under its account
    /// for Switch Accounts), and one opens with the new token. An inert run makes the form with no controller, so
    /// nothing it does reaches Discord.
    fn add_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Main(root) = &self.screen else {
            return;
        };
        let root = root.clone();
        let login = self.new_login(crate::inert::on(), cx);
        login.update(cx, |login, _| login.embed());
        self.load_art(&login, cx);
        self._subscriptions.push(
            cx.subscribe_in(&login, window, |this, _, event, window, cx| match event {
                LoginEvent::Success(token) => this.added_account(token.clone(), window, cx),
            }),
        );
        root.update(cx, |root, cx| root.set_add_account_login(login, cx));
    }

    /// The Add Account dialog signed in: the new account's session replaces this one.
    fn added_account(&mut self, token: Token, window: &mut Window, cx: &mut Context<Self>) {
        if crate::inert::skip("add account") {
            return;
        }
        self.close_account_session(cx);
        if let Some(session) = self.session.take() {
            session.abort();
        }
        self._pump = None;
        crate::ui::start_cache::forget();
        self.switched = true;
        self.signed_in(token, window, cx);
    }

    /// Listens to these accounts beside the open one, and to no other. A harness run has no stored logins.
    fn watch_accounts(&mut self, accounts: &[u64], delay: std::time::Duration) {
        if !self.persist || crate::inert::on() {
            info!("would listen to {} other accounts", accounts.len());
            return;
        }
        let Some(updates) = &self.updates else {
            return;
        };
        self.others.keep(accounts, delay, |account, delay| {
            crate::other_accounts::Session::start(
                &self.handle,
                account,
                self.store.clone(),
                updates.clone(),
                delay,
            )
        });
    }

    /// The account session of the main view ends (`LOGOUT`): its call ends, its rings and every other looping sound
    /// stop, and none of them can start again under the next session. The accounts beside it are closed too: the next
    /// session says which it wants, once it is open.
    fn close_account_session(&mut self, cx: &mut Context<Self>) {
        self.others.end();
        self.updates = None;
        if let Screen::Main(root) = &self.screen {
            root.update(cx, |root, cx| root.end_account_session(cx));
        }
        crate::sounds::end_session();
    }

    /// The signed in account's token goes into its own credential entry, so Switch Accounts can come back to it.
    fn keep_account_token(&self, id: u64) {
        let (true, Some(token)) = (self.persist, self.token.clone()) else {
            return;
        };
        let store = self.store.clone();
        let entry = dc_auth::credentials::account_entry(&id.to_string());
        self.handle.spawn_blocking(move || {
            if let Err(error) = store.save(&entry, &token) {
                warn!("the account's login could not be kept: {error:?}");
            }
        });
    }

    fn forget_account_token(&self, id: u64) {
        crate::ui::forget_search_history(id);
        if !self.persist {
            return;
        }
        let store = self.store.clone();
        let entry = dc_auth::credentials::account_entry(&id.to_string());
        self.handle.spawn_blocking(move || {
            if let Err(error) = store.forget(&entry) {
                warn!("the account's login could not be removed: {error:?}");
            }
        });
    }

    /// Switch Accounts: the session of the account in use ends without retiring its token, and a session opens with
    /// the chosen account's stored one. Defer a notification's channel until Keychain has finished.
    fn switch_account(&mut self, id: u64, channel: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.persist || crate::inert::skip("switch account") {
            info!("would connect with account {id}");
            return;
        }
        let entry = dc_auth::credentials::account_entry(&id.to_string());
        #[cfg(target_os = "macos")]
        self.load_credential(entry, window, cx, move |this, result, window, cx| {
            if let Err(error) = result {
                warn!(?error, "could not read the account login from Keychain");
                if let Screen::Main(root) = &this.screen {
                    root.update(cx, |root, cx| {
                        root.switch_credential_failed(credential_message(error), cx);
                    });
                }
            } else {
                this.finish_switch(id, channel, result.ok().flatten(), window, cx);
            }
        });
        #[cfg(not(target_os = "macos"))]
        self.finish_switch(id, channel, self.store.load(&entry).ok().flatten(), window, cx);
    }

    fn finish_switch(
        &mut self,
        id: u64,
        channel: Option<u64>,
        token: Option<Token>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(token) = token else {
            warn!("account {id} has no stored login, staying signed in");
            if let Screen::Main(root) = &self.screen {
                root.update(cx, |root, cx| root.switch_failed(cx));
            }
            return;
        };
        self.close_account_session(cx);
        if let Some(session) = self.session.take() {
            session.abort();
        }
        self._pump = None;
        crate::ui::start_cache::forget();
        self.switched = true;
        self.signed_in(token, window, cx);
        if let Some(channel) = channel
            && let Screen::Main(root) = &self.screen
        {
            root.update(cx, |root, _| root.open_when_known(channel));
        }
    }

    #[cfg(target_os = "macos")]
    fn load_credential(
        &mut self,
        entry: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        loaded: impl FnOnce(&mut Self, Result<Option<Token>, CredentialError>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let store = self.store.clone();
        let read = self.handle.spawn_blocking(move || store.load(&entry));
        self.credential_load = Some(cx.spawn_in(window, async move |this, cx| {
            let result = read.await.unwrap_or(Err(CredentialError::Unavailable));
            let _ = this.update_in(cx, |this, window, cx| {
                this.credential_load.take();
                loaded(this, result, window, cx);
            });
        }));
        cx.notify();
    }

    #[cfg(target_os = "macos")]
    fn retry_saved_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.credential_load.is_some() {
            return;
        }
        self.load_credential(ACTIVE.to_owned(), window, cx, |this, result, window, cx| {
            match result {
                Ok(Some(token)) => this.start_session(token, None, None, window, cx),
                Ok(None) => this.show_login(false, window, cx),
                Err(error) => {
                    warn!(?error, "could not read the saved login from Keychain");
                    this.screen = Screen::CredentialProblem(error);
                    cx.notify();
                }
            }
        });
    }

    #[cfg(target_os = "macos")]
    fn credential_problem(&self, error: CredentialError, cx: &mut Context<Self>) -> AnyElement {
        use crate::ui::color;
        use gpui::px;

        let checking = self.credential_load.is_some();
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(color("--background-base-lowest"))
            .text_color(color("--text-default"))
            .child(
                div()
                    .w(px(400.))
                    .max_w_full()
                    .p(px(24.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(div().text_xl().child("Saved login unavailable"))
                    .child(credential_message(error))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(16.))
                            .child(
                                div()
                                    .id("retry-saved-login")
                                    .rounded(px(8.))
                                    .px(px(12.))
                                    .py(px(8.))
                                    .bg(color("--brand-500"))
                                    .text_color(gpui::white())
                                    .when(!checking, |button| button.cursor_pointer())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.retry_saved_login(window, cx);
                                    }))
                                    .child(if checking { "Checking Keychain…" } else { "Try again" }),
                            )
                            .child(
                                div()
                                    .id("continue-to-sign-in")
                                    .cursor_pointer()
                                    .hover(|style| style.underline())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.show_login(false, window, cx);
                                    }))
                                    .child("Sign in"),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// The account's token was renewed (a password change): the stored login and the one kept for this run switch
    /// to it, so the next start does not find a dead token. The value is never logged.
    fn adopt_token(&mut self, token: Token) {
        if self.persist {
            let store = self.store.clone();
            let saved = token.clone();
            self.handle.spawn_blocking(move || {
                if let Err(error) = store.save(ACTIVE, &saved) {
                    warn!("the renewed login could not be stored: {error:?}");
                }
            });
        }
        self.token = Some(token);
    }

    fn signed_in(&mut self, token: Token, window: &mut Window, cx: &mut Context<Self>) {
        debug!("signed in from the login screen, starting the session");
        if self.persist {
            let store = self.store.clone();
            let saved = token.clone();
            self.handle.spawn_blocking(move || {
                if let Err(error) = store.save(ACTIVE, &saved) {
                    warn!("the login could not be stored, it lasts for this run only: {error:?}");
                }
            });
        }
        self.start_session(token, None, None, window, cx);
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "windows")]
        if !matches!(self.screen, Screen::Main(_)) {
            crate::ui::sync_opaque_window(window, cx);
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let _ = cx;
        let screen: AnyElement = match &self.screen {
            Screen::Empty => div().into_any_element(),
            Screen::Login(login) => login.clone().into_any_element(),
            Screen::Main(root) => root.clone().into_any_element(),
            #[cfg(target_os = "macos")]
            Screen::CredentialProblem(error) => self.credential_problem(*error, cx),
        };
        let content = div()
            .size_full()
            // Ctrl+Q quits on Linux, as the official client's application menu does there.
            .capture_key_down(|event, _, cx| {
                if cfg!(target_os = "linux") && quits(&event.keystroke) {
                    cx.stop_propagation();
                    cx.quit();
                }
            })
            .child(screen)
            .into_any_element();
        crate::window_frame::frame(content, window)
    }
}

#[cfg(target_os = "macos")]
fn credential_message(error: CredentialError) -> &'static str {
    match error {
        CredentialError::Invalid => "Your saved login is invalid. Sign in again to replace it.",
        CredentialError::TimedOut => "Keychain did not respond in time. Unlock your login keychain and try again.",
        CredentialError::NoStore | CredentialError::Unavailable => {
            "gravecord could not read your saved login. Unlock your login keychain and allow gravecord access if prompted."
        }
    }
}

/// Ctrl+Q alone, whatever the layout calls the key.
fn quits(keystroke: &gpui::Keystroke) -> bool {
    let modifiers = &keystroke.modifiers;
    keystroke.key.eq_ignore_ascii_case("q")
        && modifiers.control
        && !(modifiers.alt || modifiers.shift || modifiers.platform || modifiers.function)
}

/// Updates that end the app whatever screen is showing.
fn quits_from_any_screen(update: &Update) -> bool {
    matches!(update, Update::Tray(Action::Quit))
}

/// Hides the window to the tray on a close request, returning whether the close should go on.
#[cfg(target_os = "linux")]
fn hide_to_tray(shell: &gpui::WeakEntity<Shell>, window: &mut Window, cx: &mut gpui::App) -> bool {
    if !crate::tray::hides_on_close() {
        return true;
    }
    window.hide_window();
    let _ = shell.update(cx, |shell, cx| shell.set_hidden(true, cx));
    false
}

/// Whether a click on the Linux tray icon should hide the window: only when it is shown, focused and hiding to the
/// tray is on. A shown but unfocused window (behind another app) is brought to the front instead of being hidden.
/// The platform's own visibility catches a window minimized outside of gravecord, where `window_hidden` stays
/// false (X11 does not always report `WM_CHANGE_STATE` as a visibility change).
#[cfg(target_os = "linux")]
fn tray_toggle_hides(hidden: bool, platform_hidden: bool, focused: bool, hides_on_close: bool) -> bool {
    focused && !(hidden || platform_hidden) && hides_on_close
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "capture")]
    #[gpui::test]
    fn login_clears_the_previous_conversation_title(cx: &mut gpui::TestAppContext) {
        // The login screen suspends theme overrides for the whole process.
        let _themes = crate::themes::test_theme_lock();
        struct RestoreOverrides;
        impl Drop for RestoreOverrides {
            fn drop(&mut self) {
                crate::ui::leave_login_theme();
            }
        }
        let _restore = RestoreOverrides;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let cx = cx.add_empty_window();
        let _shell = cx.update(|window, cx| {
            window.set_window_title("Private conversation - gravecord");
            cx.new(|cx| {
                Shell::new(
                    runtime.handle().clone(),
                    Start::Preview("login".into()),
                    None,
                    None,
                    false,
                    window,
                    cx,
                )
            })
        });
        assert_eq!(
            cx.window_title().as_deref(),
            Some(crate::branding::PRODUCT_NAME)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tray_click_toggles_between_shown_and_hidden() {
        assert!(tray_toggle_hides(false, false, true, true));
        assert!(!tray_toggle_hides(false, false, false, true));
        assert!(!tray_toggle_hides(true, false, true, true));
        assert!(!tray_toggle_hides(false, true, true, true));
        assert!(!tray_toggle_hides(false, false, true, false));
    }

    #[test]
    fn ctrl_q_alone_quits() {
        let key = |text: &'static str| gpui::Keystroke::parse(text).unwrap();
        assert!(quits(&key("ctrl-q")));
        assert!(!quits(&key("ctrl-shift-q")));
        assert!(!quits(&key("q")));
        assert!(!quits(&key("ctrl-w")));
    }

    #[test]
    fn tray_quit_is_handled_before_the_screen_is_consulted() {
        assert!(quits_from_any_screen(&Update::Tray(Action::Quit)));
        assert!(!quits_from_any_screen(&Update::Tray(Action::Mute)));
        assert!(!quits_from_any_screen(&Update::AuthFailed));
    }
}
