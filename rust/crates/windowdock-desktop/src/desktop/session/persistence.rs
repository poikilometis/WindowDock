use std::{io, thread};

use windowdock_profile::{Profile, ProfileStore};

#[derive(Default)]
pub(super) struct Autosave(Option<thread::JoinHandle<io::Result<()>>>);

impl Autosave {
    pub(super) fn is_running(&self) -> bool {
        self.0.as_ref().is_some_and(|job| !job.is_finished())
    }

    pub(super) fn start(&mut self, store: ProfileStore, snapshot: Profile) -> io::Result<()> {
        debug_assert!(self.0.is_none());
        self.0 = Some(
            thread::Builder::new()
                .name("windowdock-autosave".into())
                .spawn(move || store.save(&snapshot).map_err(io::Error::other))?,
        );
        Ok(())
    }

    pub(super) fn finish(&mut self) -> io::Result<()> {
        self.0.take().map_or(Ok(()), |job| {
            job.join()
                .map_err(|_| io::Error::other("The profile writer stopped unexpectedly."))?
        })
    }
}

impl Drop for Autosave {
    fn drop(&mut self) {
        // The instance lock still exists while the last worker closes its files.
        let _ = self.finish();
    }
}
