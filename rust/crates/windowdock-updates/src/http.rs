use std::ffi::{OsStr, c_void};
use std::io::{self, Read};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use url::{Position, Url};
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::w;

use crate::release::{MAX_CHECKSUM_BYTES, MAX_RELEASE_METADATA, check_published_digest, invalid};
use crate::win32::wide;
use crate::{ReleaseOffer, parse_checksum, write_verified_archive};

const LATEST: &str = "https://api.github.com/repos/poikilometis/WindowDock/releases/latest";
const REDIRECTS: usize = 5;

/// Blocking wire call. Run this on the desktop's update worker thread.
pub fn check_latest(current_version: &str) -> io::Result<Option<ReleaseOffer>> {
    let response = get(LATEST, Duration::from_secs(30))?;
    if response.status()? == 404 {
        return Ok(None);
    }
    response.require_success()?;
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
    response.require_success()?;
    let digest = parse_checksum(&bounded_read(response, MAX_CHECKSUM_BYTES)?, &package)?;
    check_published_digest(offer, &digest)?;

    let response = get(&offer.asset_url(&package), Duration::from_secs(180))?;
    response.require_success()?;
    if let Some(length) = response.header(WINHTTP_QUERY_CONTENT_LENGTH)?
        && length.parse::<u64>().ok() != Some(offer.package_length)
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
        let host = github_host(&url)?;
        let response = request(host, &url[Position::BeforePath..], end)?;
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

fn request(host: &str, path: &str, deadline: Instant) -> io::Result<Response> {
    let proxy = environment_proxy()?;
    let (access, proxy) = proxy
        .as_ref()
        .map_or((WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null()), |proxy| {
            (WINHTTP_ACCESS_TYPE_NAMED_PROXY, proxy.as_ptr())
        });
    let agent = wide(OsStr::new(concat!(
        "WindowDock/",
        env!("CARGO_PKG_VERSION")
    )))?;
    // SAFETY: the user agent and optional proxy are terminated UTF-16 strings.
    let session = Internet::new(unsafe { WinHttpOpen(agent.as_ptr(), access, proxy, null(), 0) })?;
    session.set(WINHTTP_OPTION_CONNECT_RETRIES, 1)?;
    session.set_timeouts(deadline, 4)?;
    let host = wide(OsStr::new(host))?;
    // SAFETY: host is a validated terminated domain and the session is retained.
    let connection = Internet::new(unsafe {
        WinHttpConnect(session.0, host.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0)
    })?;
    let path = wide(OsStr::new(path))?;
    // SAFETY: the HTTPS connection and full encoded path remain live, and the
    // optional parameters are null. No escape transformation changes asset URLs.
    let request = Internet::new(unsafe {
        WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            path.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_ESCAPE_DISABLE,
        )
    })?;
    request.set(
        WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
    )?;
    request.set(
        WINHTTP_OPTION_AUTOLOGON_POLICY,
        WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
    )?;
    request.set(
        WINHTTP_OPTION_DISABLE_FEATURE,
        WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION,
    )?;
    // SAFETY: the synchronous request is owned; no caller headers, auth, or body
    // are sent. The reserved values are null or zero.
    check(unsafe { WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) })?;
    request.set_timeouts(deadline, 1)?;
    // SAFETY: this is the same retained request and the reserved pointer is null.
    check(unsafe { WinHttpReceiveResponse(request.0, null_mut()) })?;
    Ok(Response {
        request,
        _connection: connection,
        _session: session,
        deadline,
    })
}

fn environment_proxy() -> io::Result<Option<Vec<u16>>> {
    let Some(value) = ["HTTPS_PROXY", "HTTP_PROXY"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.trim().is_empty())
    else {
        return Ok(None);
    };
    let url = if value.contains("://") {
        value
    } else {
        format!("http://{value}")
    };
    let parsed =
        Url::parse(&url).map_err(|_| invalid("The configured update proxy URL is invalid."))?;
    if parsed.scheme() != "http"
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(invalid(
            "The update proxy must be a plain HTTP host and port.",
        ));
    }
    let server = format!(
        "{}:{}",
        parsed.host_str().expect("proxy host was checked"),
        parsed
            .port_or_known_default()
            .expect("HTTP default port exists")
    );
    wide(OsStr::new(&server)).map(Some)
}

struct Response {
    request: Internet,
    _connection: Internet,
    _session: Internet,
    deadline: Instant,
}

impl Response {
    fn status(&self) -> io::Result<u32> {
        let mut status = 0u32;
        let mut length = size_of::<u32>() as u32;
        // SAFETY: the query uses a writable DWORD and the retained request.
        check(unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                (&mut status as *mut u32).cast(),
                &mut length,
                null_mut(),
            )
        })?;
        Ok(status)
    }

    fn header(&self, field: u32) -> io::Result<Option<String>> {
        let mut buffer = vec![0u16; 8192];
        let mut bytes = (buffer.len() * size_of::<u16>()) as u32;
        // SAFETY: the header buffer length is its actual writable byte length.
        let result = unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                field,
                null(),
                buffer.as_mut_ptr().cast(),
                &mut bytes,
                null_mut(),
            )
        };
        if result == 0 {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_WINHTTP_HEADER_NOT_FOUND as i32) {
                Ok(None)
            } else {
                Err(error)
            };
        }
        let ending = bytes as usize / 2;
        let value = buffer
            .get(..ending)
            .ok_or_else(|| invalid("The GitHub update header size is invalid."))?;
        String::from_utf16(value).map(Some).map_err(invalid)
    }

    fn require_success(&self) -> io::Result<()> {
        let status = self.status()?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(io::Error::other(format!("GitHub returned HTTP {status}.")))
        }
    }
}

impl Read for Response {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        self.request.set_timeouts(self.deadline, 1)?;
        let mut count = 0;
        let capacity = data.len().min(u32::MAX as usize) as u32;
        // SAFETY: the request is synchronous and the output buffer has capacity bytes.
        check(unsafe {
            WinHttpReadData(
                self.request.0,
                data.as_mut_ptr().cast(),
                capacity,
                &mut count,
            )
        })?;
        if Instant::now() >= self.deadline {
            return Err(timed_out());
        }
        Ok(count as usize)
    }
}

struct Internet(*mut c_void);

impl Internet {
    fn new(handle: *mut c_void) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }

    fn set(&self, option: u32, value: u32) -> io::Result<()> {
        // SAFETY: each option supplied here expects a DWORD value by pointer.
        check(unsafe {
            WinHttpSetOption(
                self.0,
                option,
                (&value as *const u32).cast(),
                size_of::<u32>() as u32,
            )
        })
    }

    fn set_timeouts(&self, deadline: Instant, phases: u128) -> io::Result<()> {
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .as_millis();
        if remaining == 0 {
            return Err(timed_out());
        }
        let timeout = (remaining / phases).clamp(1, 15000) as i32;
        // SAFETY: these are positive timeouts on a retained synchronous session or request.
        check(unsafe { WinHttpSetTimeouts(self.0, timeout, timeout, timeout, timeout) })
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns a successful WinHTTP handle and closes it once.
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn bounded_read(input: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid(
            "The GitHub update response exceeds its size limit.",
        ));
    }
    Ok(bytes)
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "The release download timed out.")
}

#[cfg(test)]
mod tests {
    use super::*;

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
