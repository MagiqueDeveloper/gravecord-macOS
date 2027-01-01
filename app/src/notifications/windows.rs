//! WinRT toast delivery on a dedicated apartment. Capture runs never construct this worker.
use super::taskbar::Taskbar;
use super::{APP_ID, Command, Notice, Place, toast_xml};
use crate::net::Update;
use std::{
    collections::{HashMap, VecDeque},
    sync::mpsc::Receiver,
};
use tokio::sync::mpsc::UnboundedSender;
use windows::{
    Data::Xml::Dom::XmlDocument,
    Foundation::TypedEventHandler,
    UI::Notifications::{ToastNotification, ToastNotificationManager, ToastNotifier},
    Win32::System::{
        Com::CoIncrementMTAUsage,
        WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    },
    core::HSTRING,
};

fn show(
    notifier: &ToastNotifier,
    notice: Notice,
    icon: Option<&std::path::Path>,
    updates: &UnboundedSender<Update>,
) -> windows::core::Result<ToastNotification> {
    let xml = XmlDocument::new()?;
    let account_line = notice.account_line.as_deref();
    xml.LoadXml(&HSTRING::from(toast_xml(&notice.title, &notice.body, account_line, icon)))?;
    let toast = ToastNotification::CreateToastNotification(&xml)?;
    toast.SetTag(&HSTRING::from(format!("{:x}", notice.message)))?;
    let (account, channel) = notice.place();
    let group = match account {
        Some(account) => format!("{account:x}-{channel:x}"),
        None => format!("{channel:x}"),
    };
    toast.SetGroup(&HSTRING::from(group))?;
    let updates = updates.clone();
    toast.Activated(&TypedEventHandler::new(move |_, _| {
        let _ = updates.send(Update::clicked(account, channel));
        Ok(())
    }))?;
    notifier.Show(&toast)?;
    Ok(toast)
}

pub(super) fn run(
    commands: Receiver<Command>,
    updates: UnboundedSender<Update>,
    generation: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    buttons: std::sync::Arc<std::sync::Mutex<super::call_toolbar::Buttons>>,
) {
    // The activation factories are cached for the whole process. This usage keeps the apartment they live in when the
    // worker of an account ends, or the next account's worker would call freed ones.
    static APARTMENT: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    APARTMENT.get_or_init(|| {
        // SAFETY: takes no pointers; the usage is held until the process ends.
        let _ = unsafe { CoIncrementMTAUsage() };
    });
    // This thread owns its WinRT apartment and all retained toast objects.
    if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
        tracing::warn!("notification apartment initialization failed");
        return;
    }
    {
        let notifier =
            ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID)).ok();
        if notifier.is_none() {
            tracing::warn!("desktop toast notifier unavailable");
        }
        if let Ok(history) = ToastNotificationManager::History() {
            let _ = history.ClearWithId(&HSTRING::from(APP_ID));
        }
        let mut shown: HashMap<Place, VecDeque<ToastNotification>> = HashMap::new();
        let mut taskbar: Option<Taskbar> = None;
        let mut applied_generation = 0;
        for command in commands {
            let current_generation = generation.load(std::sync::atomic::Ordering::Acquire);
            if current_generation != applied_generation
                && let Some(taskbar) = &mut taskbar
            {
                match taskbar.ready() {
                    Ok(()) => applied_generation = current_generation,
                    Err(error) => {
                        tracing::warn!(code=?error.code(), "taskbar initialization failed")
                    }
                }
            }
            if let Some(taskbar) = &mut taskbar {
                let desired = *buttons.lock().unwrap();
                if let Err(error) = taskbar.call_buttons(desired) {
                    tracing::warn!(code=?error.code(), "taskbar call buttons unavailable");
                }
            }
            match command {
                Command::Window(handle) => {
                    taskbar = Some(Taskbar::new(handle));
                    applied_generation = 0;
                }
                Command::TaskbarReady | Command::CallButtonsChanged => {}
                Command::Badge(count, set) => {
                    if let Some(taskbar) = &mut taskbar
                        && let Err(error) = taskbar.set_badge(count, set)
                    {
                        tracing::warn!(code=?error.code(), "taskbar badge failed");
                    }
                }
                Command::Flash(enabled) => {
                    if let Some(taskbar) = &taskbar {
                        taskbar.flash(enabled);
                    }
                }
                Command::Show(notice, icon) => {
                    let Some(notifier) = &notifier else {
                        continue;
                    };
                    let place = notice.place();
                    match show(notifier, notice, icon.as_deref(), &updates) {
                        Ok(toast) => {
                            let queue = shown.entry(place).or_default();
                            queue.push_back(toast);
                            while queue.len() > 20 {
                                if let Some(old) = queue.pop_front() {
                                    let _ = notifier.Hide(&old);
                                }
                            }
                        }
                        Err(error) => {
                            tracing::warn!(code=?error.code(), "desktop notification failed")
                        }
                    }
                }
                Command::Clear(place) => {
                    let Some(notifier) = &notifier else {
                        continue;
                    };
                    if let Some(queue) = shown.remove(&place) {
                        for toast in queue {
                            let _ = notifier.Hide(&toast);
                        }
                    }
                }
                Command::ClearAll => {
                    let Some(notifier) = &notifier else {
                        continue;
                    };
                    for toast in shown.drain().flat_map(|(_, queue)| queue) {
                        let _ = notifier.Hide(&toast);
                    }
                }
            }
        }
    }
    unsafe { RoUninitialize() };
}
