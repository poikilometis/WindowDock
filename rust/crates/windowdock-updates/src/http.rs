use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use url::Url;
use windowdock_http::{Method, Proxy, Response, bounded_read, request};
use windows_sys::Win32::Networking::WinHttp::WINHTTP_QUERY_LOCATION;

use crate::release::{MAX_CHECKSUM_BYTES, MAX_RELEASE_METADATA, check_published_digest, invalid};
use crate::{ReleaseOffer, parse_checksum, write_verified_archive};

const LATEST: &str = "https://api.github.com/repos/poikilometis/WindowDock/releases/latest";
const REDIRECTS: usize = 5;

/// Blocking wire call. Run this on the desktop's update worker thread.
pub fn check_latest(current_version: &str) -> io::Result<Option<ReleaseOffer>> {
    let response = get(LATEST, Duration::from_secs(30))?;
    if response.status()? == 404 {
        return Ok(None);
    }
    require_success(&response)?;
    ReleaseOffer::parse(
        &bounded_read(response, MAX_RELEASE_METADATA)?,
        current_version,
    )
}

/// Download and verify the checksum file and release ZIP with a fixed origin policy.
pub fn download_release(offer: &ReleaseOffer, destination: &Path) -> io::Result<String> {
    offer.validate()?;
    let package = offer.package_name();
    let checksum_url = offer.asset_url(&format!("{package}.sha256"));
    let response = get(&checksum_url, Duration::from_secs(30))?;
    require_success(&response)?;
    let digest = parse_checksum(&bounded_read(response, MAX_CHECKSUM_BYTES)?, &package)?;
    check_published_digest(offer, &digest)?;

    let response = get(&offer.asset_url(&package), Duration::from_secs(180))?;
    require_success(&response)?;
    if let Some(length) = response.content_length()?
        && length != offer.package_length
    {
        return Err(invalid(
            "The published update archive has an unexpected length.",
        ));
    }
    write_verified_archive(response, destination, offer, &digest)
}

fn get(input: &str, deadline: Duration) -> io::Result<Response> {
    let end = Instant::now() + deadline;
    let mut url = Url::parse(input).map_err(invalid)?;
    for redirect in 0..=REDIRECTS {
        github_host(&url)?;
        let response = request(&url, Proxy::Configured, Method::Get, &[], &[], end)?;
        if !matches!(response.status()?, 301 | 302 | 303 | 307 | 308) {
            return Ok(response);
        }
        let next = response
            .header(WINHTTP_QUERY_LOCATION)?
            .filter(|_| redirect < REDIRECTS)
            .ok_or_else(|| {
                invalid("The GitHub update redirected too many times or has no destination.")
            })?;
        url = url.join(&next).map_err(invalid)?;
    }
    unreachable!()
}

fn github_host(url: &Url) -> io::Result<&str> {
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid(
            "The update download attempted to leave GitHub HTTPS.",
        ));
    }
    match url.host_str() {
        Some(
            host @ ("api.github.com"
            | "github.com"
            | "release-assets.githubusercontent.com"
            | "objects.githubusercontent.com"),
        ) => Ok(host),
        _ => Err(invalid(
            "The update download attempted to leave GitHub HTTPS.",
        )),
    }
}

fn require_success(response: &Response) -> io::Result<()> {
    let status = response.status()?;
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(io::Error::other(format!("GitHub returned HTTP {status}.")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use url::Position;

    #[test]
    fn checked_releases_allow_only_the_expected_https_redirect_origins() {
        let url = Url::parse(LATEST).unwrap();
        assert_eq!(github_host(&url).unwrap(), "api.github.com");
        let next = url
            .join("https://release-assets.githubusercontent.com/download?sig=a%2Bb%3D")
            .unwrap();
        assert_eq!(
            github_host(&next).unwrap(),
            "release-assets.githubusercontent.com"
        );
        assert_eq!(&next[Position::BeforePath..], "/download?sig=a%2Bb%3D");
        for value in [
            "http://github.com/download",
            "https://github.com:444/download",
            "https://github.com.example.invalid/download",
            "https://github.com@127.0.0.1/download",
            "https://user:pass@github.com/download",
            "https://github.com./download",
        ] {
            assert!(github_host(&Url::parse(value).unwrap()).is_err());
        }
    }
}
