//! Verification, staging, and rollback for portable WindowDock releases.

mod archive;
mod deployment;
#[cfg(windows)]
mod http;
#[cfg(windows)]
mod package;
#[cfg(windows)]
mod portable;
mod release;
#[cfg(windows)]
mod win32;
#[cfg(windows)]
mod worker;

pub use archive::{StagedPackage, stage_verified, valid_windows_name};
pub use deployment::{read_failure, take_notes};
#[cfg(windows)]
pub use http::{check_latest, download_release};
#[cfg(windows)]
pub use package::{package_windows, verify_windows_package};
#[cfg(windows)]
pub use portable::{is_portable, portable_cli};
pub use release::{
    MAX_ARCHIVE_BYTES, ReleaseOffer, UpdateNotes, Version, parse_checksum, verify_archive,
    write_verified_archive,
};
#[cfg(windows)]
pub use win32::{
    clear_update_ready, in_progress, legacy_probe, mark_update_ready, product_version,
};
#[cfg(windows)]
pub use worker::{
    PreparedUpdate, apply_current_worker, clean_completed_jobs, prepare_update, prepare_update_from,
};
