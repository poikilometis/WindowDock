use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use windowdock_projects::{GitRepository, expand_environment, read_projects};
use windows_sys::Win32::Foundation::HWND;

use super::{Desktop, Job};

const MAX_PENDING: usize = 4;
const MAX_CACHED: usize = 96;

#[derive(Clone, Debug)]
pub(in crate::desktop::view) struct CheckoutLabel {
    pub root: PathBuf,
    pub detail: String,
}

struct Lookup {
    valid_until: Instant,
    result: Option<CheckoutLabel>,
}

#[derive(Default)]
pub(in crate::desktop::view) struct GitIndex {
    cache: HashMap<String, Lookup>,
    pending: Vec<(String, Job<Option<CheckoutLabel>>)>,
}

impl GitIndex {
    pub fn request(&mut self, host: Option<HWND>, directory: &str) {
        let directory = PathBuf::from(expand_environment(directory.trim()));
        if self.pending.len() >= MAX_PENDING || !directory.is_absolute() {
            return;
        }
        let key = normalize(&directory);
        if self.pending.iter().any(|(path, _)| path == &key)
            || self
                .cache
                .get(&key)
                .is_some_and(|entry| entry.valid_until > Instant::now())
        {
            return;
        }
        if let Ok(job) = Job::start(host, move || {
            let checkout = GitRepository::worktrees(&directory).ok().flatten()?;
            let detail = format!("{} · {}", checkout.repository, checkout.current.label());
            Some(CheckoutLabel {
                root: checkout.current.path,
                detail,
            })
        }) {
            self.pending.push((key, job));
        }
    }

    pub fn lookup(&self, directory: &str) -> Option<&CheckoutLabel> {
        let directory = PathBuf::from(expand_environment(directory.trim()));
        self.cache.get(&normalize(&directory))?.result.as_ref()
    }

    pub fn poll(&mut self) -> bool {
        let initial = self.pending.len();
        let now = Instant::now();
        self.pending.retain_mut(|(path, task)| {
            let result = match task.poll() {
                Ok(None) => return true,
                result => result.ok().flatten().flatten(),
            };
            if self.cache.len() >= MAX_CACHED
                && let Some(oldest) = self
                    .cache
                    .iter()
                    .min_by_key(|(_, entry)| entry.valid_until)
                    .map(|(key, _)| key.clone())
            {
                self.cache.remove(&oldest);
            }
            self.cache.insert(
                path.clone(),
                Lookup {
                    valid_until: now + Duration::from_secs(if result.is_some() { 20 } else { 60 }),
                    result,
                },
            );
            false
        });
        initial != self.pending.len()
    }
}

pub(in crate::desktop::view) fn normalize(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

impl Desktop {
    pub(super) fn poll_git_index(&mut self) -> bool {
        let changed = self.tasks.git_index.borrow_mut().poll();
        if self.panes.is_empty() {
            return changed;
        }
        let projects = read_projects(&self.session.profile).unwrap_or_default();
        let mut index = self.tasks.git_index.borrow_mut();
        for panel in self.session.panels() {
            if let Some((folder, _)) = self.project_folder(panel, &projects) {
                index.request(Some(self.window), folder);
            }
        }
        changed
    }

    pub(in crate::desktop::view) fn git_labels(&self) -> HashMap<String, String> {
        let projects = read_projects(&self.session.profile).unwrap_or_default();
        let index = self.tasks.git_index.borrow();
        self.session
            .panels()
            .into_iter()
            .filter_map(|panel| {
                let (folder, _) = self.project_folder(panel, &projects)?;
                Some((panel.id.clone(), index.lookup(folder)?.detail.clone()))
            })
            .collect()
    }
}
