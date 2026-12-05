use std::time::Instant;

use serde_json::Value;
use url::Url;
use windowdock_http::{Method, Proxy, bounded_read, request};

const MAX_RESPONSE: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    MissingToken(&'static str),
    Http(u32),
    Unavailable,
}

pub struct Request<'a> {
    pub url: &'a Url,
    pub proxy: Proxy,
    pub method: Method,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: &'a [u8],
}

pub fn json(call: Request<'_>, deadline: Instant) -> Result<Value, Failure> {
    let response = request(
        call.url,
        call.proxy,
        call.method,
        call.headers,
        call.body,
        deadline,
    )
    .map_err(|_| Failure::Unavailable)?;
    let status = response.status().map_err(|_| Failure::Unavailable)?;
    if !(200..300).contains(&status) {
        return Err(Failure::Http(status));
    }
    if response
        .content_length()
        .map_err(|_| Failure::Unavailable)?
        .is_some_and(|length| length > MAX_RESPONSE as u64)
    {
        return Err(Failure::Unavailable);
    }
    let data = bounded_read(response, MAX_RESPONSE).map_err(|_| Failure::Unavailable)?;
    serde_json::from_slice(&data).map_err(|_| Failure::Unavailable)
}
