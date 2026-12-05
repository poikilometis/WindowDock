//! Bounded Windows HTTP transport for release and agent services.

#![cfg(windows)]

use std::ffi::c_void;
use std::io::{self, Read};
use std::ptr::{null, null_mut};
use std::time::Instant;

use url::{Position, Url};
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::w;

/// Use the configured Windows or environment proxy for cloud traffic. Bypass
/// always routes directly and is available only for the loopback transport.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Proxy {
    Configured,
    Bypass,
}

#[derive(Clone, Copy)]
pub enum Method {
    Get,
    Post,
}

/// Synchronous request with no redirect, cookie, or automatic credential handling.
/// Callers keep control of the origin and use absolute deadlines on worker threads.
pub fn request(
    url: &Url,
    proxy: Proxy,
    method: Method,
    headers: &[(&str, &str)],
    body: &[u8],
    deadline: Instant,
) -> io::Result<Response> {
    let host = url
        .host_str()
        .ok_or_else(|| invalid("The HTTP request has no host."))?;
    let secure = url.scheme() == "https";
    if !(secure || (proxy == Proxy::Bypass && url.scheme() == "http" && host == "127.0.0.1"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid(
            "HTTP services require HTTPS or a direct loopback connection.",
        ));
    }
    let port = url
        .port_or_known_default()
        .ok_or_else(|| invalid("The HTTP request has no port."))?;
    let proxy_name = match proxy {
        Proxy::Configured => environment_proxy()?,
        Proxy::Bypass => None,
    };
    let (access, proxy_pointer) = match (proxy, &proxy_name) {
        (Proxy::Bypass, _) => (WINHTTP_ACCESS_TYPE_NO_PROXY, null()),
        (_, Some(name)) => (WINHTTP_ACCESS_TYPE_NAMED_PROXY, name.as_ptr()),
        (_, None) => (WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null()),
    };
    let agent = wide(concat!("WindowDock/", env!("CARGO_PKG_VERSION")))?;
    // SAFETY: the user agent and optional proxy are terminated UTF-16 strings.
    let session =
        Internet::new(unsafe { WinHttpOpen(agent.as_ptr(), access, proxy_pointer, null(), 0) })?;
    session.set(WINHTTP_OPTION_CONNECT_RETRIES, 1)?;
    session.set_timeouts(deadline, 4)?;
    let host = wide(host)?;
    // SAFETY: host is a validated terminated domain and the session is retained.
    let connection = Internet::new(unsafe { WinHttpConnect(session.0, host.as_ptr(), port, 0) })?;
    let path = wide(&url[Position::BeforePath..])?;
    let method = match method {
        Method::Get => w!("GET"),
        Method::Post => w!("POST"),
    };
    let flags = WINHTTP_FLAG_ESCAPE_DISABLE | if secure { WINHTTP_FLAG_SECURE } else { 0 };
    // SAFETY: the connection and full encoded path remain live, and the optional
    // parameters are null. No escape transformation changes the URL.
    let request = Internet::new(unsafe {
        WinHttpOpenRequest(
            connection.0,
            method,
            path.as_ptr(),
            null(),
            null(),
            null(),
            flags,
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
    let headers = request_headers(headers)?;
    let body_len =
        u32::try_from(body.len()).map_err(|_| invalid("The HTTP request body is too large."))?;
    let header_len =
        u32::try_from(headers.len()).map_err(|_| invalid("The HTTP headers are too large."))? - 1;
    let data = if body.is_empty() {
        null()
    } else {
        body.as_ptr().cast()
    };
    // SAFETY: the owned synchronous request transmits buffers valid for these lengths.
    // The body and headers stay live through the response handshake.
    check(unsafe {
        WinHttpSendRequest(
            request.0,
            headers.as_ptr(),
            header_len,
            data,
            body_len,
            body_len,
            0,
        )
    })?;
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

fn request_headers(headers: &[(&str, &str)]) -> io::Result<Vec<u16>> {
    let mut list = String::new();
    for &(name, value) in headers {
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            || !value.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
        {
            return Err(invalid("The HTTP request contains an invalid header."));
        }
        list.push_str(name);
        list.push_str(": ");
        list.push_str(value);
        list.push_str("\r\n");
    }
    wide(&list)
}

fn wide(text: &str) -> io::Result<Vec<u16>> {
    if text.contains('\0') {
        return Err(invalid("The HTTP request contains a NUL character."));
    }
    Ok(text.encode_utf16().chain([0]).collect())
}

fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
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
    let parsed = Url::parse(&url).map_err(|_| invalid("The configured proxy URL is invalid."))?;
    if parsed.scheme() != "http"
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(invalid("The proxy must be a plain HTTP host and port."));
    }
    let server = format!(
        "{}:{}",
        parsed.host_str().expect("proxy host was checked"),
        parsed
            .port_or_known_default()
            .expect("HTTP default port exists")
    );
    wide(&server).map(Some)
}

pub struct Response {
    request: Internet,
    _connection: Internet,
    _session: Internet,
    deadline: Instant,
}

impl Response {
    pub fn content_length(&self) -> io::Result<Option<u64>> {
        self.header(WINHTTP_QUERY_CONTENT_LENGTH)?
            .map(|value| value.parse::<u64>().map_err(invalid))
            .transpose()
    }

    pub fn status(&self) -> io::Result<u32> {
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

    pub fn header(&self, field: u32) -> io::Result<Option<String>> {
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
            .ok_or_else(|| invalid("The HTTP response header size is invalid."))?;
        String::from_utf16(value).map(Some).map_err(invalid)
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
        let timeout = (remaining / phases).clamp(1, 180_000) as i32;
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

pub fn bounded_read(input: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid("The HTTP response exceeds its size limit."));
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
    io::Error::new(io::ErrorKind::TimedOut, "The HTTP request timed out.")
}
