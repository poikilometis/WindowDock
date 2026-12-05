use std::{
    io,
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, mpsc},
    thread,
};

use windowdock_appearance::{Decoder, Frame};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::PostMessageW};

use super::WALLPAPER_READY;

struct Queue {
    pending: Option<Request>,
    closed: bool,
}

pub(super) enum Request {
    Open { key: u64, path: PathBuf, blur: f32 },
    Next { key: u64 },
    Clear,
}

pub(super) struct Reply {
    pub key: u64,
    pub result: io::Result<Option<Frame>>,
}

pub(super) struct WallpaperWorker {
    queue: Arc<(Mutex<Queue>, Condvar)>,
    pub replies: mpsc::Receiver<Reply>,
}

impl WallpaperWorker {
    pub fn spawn(owner: HWND) -> io::Result<Self> {
        let queue = Arc::new((
            Mutex::new(Queue {
                pending: None,
                closed: false,
            }),
            Condvar::new(),
        ));
        let input = Arc::clone(&queue);
        let (send, replies) = mpsc::sync_channel(2);
        let owner = owner as isize;
        thread::Builder::new()
            .name("windowdock-wallpaper".into())
            .spawn(move || {
                run(input, send, owner);
            })?;
        Ok(Self { queue, replies })
    }

    pub fn replace(&self, request: Request) {
        let (pending, wake) = &*self.queue;
        if let Ok(mut pending) = pending.lock() {
            pending.pending = Some(request);
            wake.notify_one();
        }
    }
}

impl Drop for WallpaperWorker {
    fn drop(&mut self) {
        let (pending, wake) = &*self.queue;
        if let Ok(mut pending) = pending.lock() {
            pending.closed = true;
            wake.notify_one();
        }
    }
}

fn run(queue: Arc<(Mutex<Queue>, Condvar)>, send: mpsc::SyncSender<Reply>, owner: isize) {
    let (pending, wake) = &*queue;
    let mut image: Option<(u64, Decoder)> = None;
    loop {
        let request = {
            let Ok(pending) = pending.lock() else { return };
            let Ok(mut pending) =
                wake.wait_while(pending, |queue| !queue.closed && queue.pending.is_none())
            else {
                return;
            };
            if pending.closed {
                return;
            }
            pending.pending.take()
        };
        let (key, result) = match request {
            Some(Request::Open { key, path, blur }) => {
                image.take();
                let result = Decoder::open(&path, 2_560, blur).and_then(|mut decoder| {
                    let frame = decoder.advance()?;
                    if frame.as_ref().is_some_and(|frame| frame.delay.is_some()) {
                        image = Some((key, decoder));
                    }
                    Ok(frame)
                });
                (key, result)
            }
            Some(Request::Next { key }) => {
                let result = match &mut image {
                    Some((current, decoder)) if *current == key => decoder.advance(),
                    _ => continue,
                };
                if !matches!(&result, Ok(Some(_))) {
                    image = None;
                }
                (key, result)
            }
            Some(Request::Clear) => {
                image = None;
                continue;
            }
            None => continue,
        };
        if send.send(Reply { key, result }).is_err() {
            return;
        }
        // SAFETY: Posts a scalar wake-up. The owner consumes only replies from its
        // own generation, and Windows rejects posts to a destroyed HWND.
        unsafe {
            PostMessageW(owner as HWND, WALLPAPER_READY, 0, 0);
        }
    }
}
