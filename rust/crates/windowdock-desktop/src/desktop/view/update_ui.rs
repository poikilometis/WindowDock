mod card;
mod notes;

use std::{
    env, io,
    ptr::null,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

use windowdock_l10n::Locale;
use windowdock_updates::{PreparedUpdate, ReleaseOffer};
use windows_sys::{
    Win32::{
        Foundation::HWND,
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::*},
    },
    core::w,
};

use super::Desktop;
use crate::desktop::{
    agents::AGENT_EVENTS,
    ui::{Button, wide},
};

pub(in crate::desktop) const UPDATE_ACTION: u32 = WM_APP + 3;
pub(super) const CHECK: u16 = 6;
pub(super) use notes::{CLOSE_NOTES, NOTES};
const CHECK_INTERVAL: Duration = Duration::from_secs(4 * 60 * 60);
const REMINDER: Duration = Duration::from_secs(24 * 60 * 60);
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub(in crate::desktop) enum UpdateAction {
    Changes = 1,
    Install = 2,
    Dismiss = 3,
}

impl UpdateAction {
    pub fn from_command(command: usize) -> Option<Self> {
        Some(match command {
            1 => Self::Changes,
            2 => Self::Install,
            3 => Self::Dismiss,
            _ => return None,
        })
    }

    fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Changes => locale.get("Update.Changelog"),
            Self::Install => locale.get("Update.Install"),
            Self::Dismiss => "×",
        }
    }
}

enum ResultEvent {
    Offer {
        result: io::Result<Option<ReleaseOffer>>,
        manual: bool,
    },
    Prepared(io::Result<PreparedUpdate>),
}

pub(super) struct UpdateUi {
    pub button: Button,
    pub notes: Option<notes::NotesPage>,
    enabled: bool,
    next_check: Instant,
    deferred: Option<(String, Instant)>,
    offer: Option<ReleaseOffer>,
    card: Option<card::UpdateCard>,
    worker: Option<Receiver<ResultEvent>>,
    install: Option<PreparedUpdate>,
}

impl UpdateUi {
    pub fn new(window: HWND, locale: Locale) -> io::Result<Self> {
        let exe = env::current_exe()?;
        Ok(Self {
            button: Button::create(window, CHECK, locale.get("Update.Button"))?,
            notes: None,
            enabled: cfg!(target_arch = "x86_64") && windowdock_updates::is_portable(&exe),
            next_check: Instant::now() + Duration::from_secs(3),
            deferred: None,
            offer: None,
            card: None,
            worker: None,
            install: None,
        })
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn busy(&self) -> bool {
        self.worker.is_some() || self.install.is_some()
    }

    pub fn hide_card(&mut self) {
        self.card.take();
    }

    fn run(
        &mut self,
        owner: HWND,
        task: impl FnOnce() -> ResultEvent + Send + 'static,
    ) -> io::Result<()> {
        let owner = owner as isize;
        let (send, receive) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("windowdock-update".into())
            .spawn(move || {
                if send.send(task()).is_ok() {
                    // SAFETY: Posts a scalar wake-up after the bounded worker returns.
                    unsafe { PostMessageW(owner as HWND, AGENT_EVENTS, 0, 0) };
                }
            })?;
        self.worker = Some(receive);
        Ok(())
    }
}

impl Desktop {
    pub(in crate::desktop) fn update_card_window(&self) -> Option<HWND> {
        self.update.card.as_ref().map(card::UpdateCard::handle)
    }

    pub(in crate::desktop) fn finish_prepared_update(&mut self) -> io::Result<()> {
        if let Some(update) = self.update.install.take() {
            update.start()?;
        }
        Ok(())
    }

    pub(in crate::desktop) fn cancel_prepared_update(&mut self) {
        self.update.install.take();
    }

    pub(super) fn restore_update_notes(&mut self) {
        if !self.update.enabled {
            return;
        }
        match windowdock_updates::take_notes(self.session.path(), VERSION) {
            Ok(Some(notes)) => match notes::NotesPage::new(
                self.window,
                self.locale,
                &self.session.profile.settings.selected_workspace,
                notes,
            ) {
                Ok(page) => {
                    self.update.notes = Some(page);
                    self.layout_dirty = true;
                }
                Err(error) => self.update_status("Update.Failed", Some(error)),
            },
            Ok(None) => {}
            Err(error) => self.update_status("Update.Failed", Some(error)),
        }
        if let Ok(Some(message)) = windowdock_updates::read_failure(self.session.path()) {
            self.update_status("Update.Failed", Some(io::Error::other(message)));
        }
        let _ = thread::Builder::new()
            .name("windowdock-update-cleanup".into())
            .spawn(|| {
                if let Ok(exe) = env::current_exe() {
                    let _ = windowdock_updates::clean_completed_jobs(&exe);
                }
            });
    }

    pub(super) fn check_updates(&mut self, manual: bool) -> io::Result<bool> {
        if !self.update.enabled || self.update.busy() {
            return Ok(false);
        }
        if manual {
            self.update.deferred = None;
            if self.update.offer.is_some() {
                self.show_update_card()?;
                return Ok(false);
            }
            self.set_status(self.locale.get("Update.Checking").to_owned());
        }
        self.update.next_check = Instant::now() + CHECK_INTERVAL;
        self.update.run(self.window, move || ResultEvent::Offer {
            result: windowdock_updates::check_latest(VERSION),
            manual,
        })?;
        Ok(false)
    }

    pub(in crate::desktop) fn poll_updates(&mut self) {
        if let Some(worker) = &self.update.worker {
            match worker.try_recv() {
                Ok(event) => {
                    self.update.worker.take();
                    if let Err(error) = self.update_result(event) {
                        self.update_status("Update.Failed", Some(error));
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.update.worker.take();
                    self.update_status("Update.CheckFailed", None);
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if self.update.enabled
            && self.update.next_check <= Instant::now()
            && let Err(error) = self.check_updates(false)
        {
            self.update_status("Update.CheckFailed", Some(error));
        }
        if self.update.card.is_none()
            && self.update.offer.is_some()
            && let Err(error) = self.show_update_card()
        {
            self.update_status("Update.CheckFailed", Some(error));
        }
    }

    fn update_result(&mut self, event: ResultEvent) -> io::Result<()> {
        match event {
            ResultEvent::Offer {
                result: Ok(offer),
                manual,
            } => {
                if self.update.offer != offer {
                    self.update.hide_card();
                }
                self.update.offer = offer;
                if manual {
                    let status = if self.update.offer.is_some() {
                        ""
                    } else {
                        self.locale.get("Update.Current")
                    };
                    self.set_status(status.to_owned());
                }
            }
            ResultEvent::Offer {
                result: Err(error),
                manual: true,
            } => {
                self.update_status("Update.CheckFailed", Some(error));
            }
            ResultEvent::Offer {
                result: Err(_),
                manual: false,
            } => {}
            ResultEvent::Prepared(Ok(update)) => {
                self.update.install = Some(update);
                // SAFETY: Close the host on its message loop once this poll call finishes.
                if unsafe { PostMessageW(self.window, WM_CLOSE, 0, 0) } == 0 {
                    self.cancel_prepared_update();
                    return Err(io::Error::last_os_error());
                }
            }
            ResultEvent::Prepared(Err(error)) => self.update_status("Update.Failed", Some(error)),
        }
        Ok(())
    }

    fn show_update_card(&mut self) -> io::Result<()> {
        let Some(offer) = &self.update.offer else {
            return Ok(());
        };
        if self.update.busy()
            || self.update.card.is_some()
            || self
                .update
                .deferred
                .as_ref()
                .is_some_and(|(version, when)| {
                    *version == offer.notes.version && *when > Instant::now()
                })
        {
            return Ok(());
        }
        self.update.card = Some(card::UpdateCard::new(
            self.window,
            self.dpi,
            self.palette,
            self.locale,
            &offer.notes.version,
        )?);
        Ok(())
    }

    pub(in crate::desktop) fn update_action(&mut self, action: UpdateAction) {
        if let Err(error) = self.handle_update_action(action) {
            self.update_status("Update.Failed", Some(error));
        }
    }

    fn handle_update_action(&mut self, action: UpdateAction) -> io::Result<()> {
        let Some(offer) = self.update.offer.clone() else {
            return Ok(());
        };
        match action {
            UpdateAction::Changes => {
                let url = wide(&offer.release_url());
                // SAFETY: The release URL is built from a strictly parsed numeric version,
                // and all strings live until the shell dispatch returns.
                let result = unsafe {
                    ShellExecuteW(
                        self.window,
                        w!("open"),
                        url.as_ptr(),
                        null(),
                        null(),
                        SW_SHOWNORMAL,
                    )
                };
                if result as isize <= 32 {
                    return Err(io::Error::other(
                        self.locale.get("Update.CheckFailed").to_owned(),
                    ));
                }
            }
            UpdateAction::Dismiss => {
                self.update.hide_card();
                self.update.deferred = Some((offer.notes.version, Instant::now() + REMINDER));
            }
            UpdateAction::Install
                if self.update.enabled && !self.update.busy() && !self.restart_for_reset =>
            {
                self.update.hide_card();
                let profile = self.session.path().to_path_buf();
                let language = self.locale.name();
                self.update.run(self.window, move || {
                    ResultEvent::Prepared(windowdock_updates::prepare_update(
                        &offer,
                        &profile,
                        Some(language),
                    ))
                })?;
                self.set_status(self.locale.get("Update.Downloading").to_owned());
            }
            UpdateAction::Install => {}
        }
        Ok(())
    }

    pub(super) fn position_update_card(&self) {
        if let Some(card) = &self.update.card {
            card.position(self.window);
        }
    }

    fn update_status(&mut self, key: &str, error: Option<io::Error>) {
        let message = self.locale.get(key);
        self.set_status(
            error.map_or_else(|| message.to_owned(), |error| format!("{message} {error}")),
        );
    }
}
