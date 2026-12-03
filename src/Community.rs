// 读取石之家签到和角色接口的业务回执。
use std::fmt;
use std::time::Duration;

use crate::Login::Site;
use chrono::Utc;
use reqwest::blocking::{RequestBuilder, Response};
use reqwest::header::{ACCEPT, COOKIE, HeaderValue, ORIGIN, REFERER, RETRY_AFTER};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

#[derive(Deserialize)]
pub(super) struct Reply {
    #[serde(rename = "code")]
    pub(super) Code: i64,
    msg: Option<String>,
    #[serde(default)]
    data: Value,
}

pub(super) enum Failure {
    Login,
    NeedsRole,
    Limited(Option<Duration>),
    Other(String),
}

impl From<reqwest::Error> for Failure {
    fn from(error: reqwest::Error) -> Self {
        Self::Other(error.without_url().to_string())
    }
}

impl From<serde_json::Error> for Failure {
    fn from(_: serde_json::Error) -> Self {
        Self::Other("石之家未返回有效的回执。".into())
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Login => f.write_str("石之家登录已过期，请重新验证账号。"),
            Self::NeedsRole => f.write_str("请先选择大区和角色，再绑定签到。"),
            Self::Limited(_) => f.write_str("石之家提示操作太快，请稍后再试。"),
            Self::Other(message) => f.write_str(message),
        }
    }
}

impl Reply {
    pub(super) fn Read(response: Response) -> Result<Self, Failure> {
        Ok(serde_json::from_slice(&response.bytes()?)?)
    }

    pub(super) fn Data(self, alsoAccepted: Option<i64>) -> Result<Value, Failure> {
        if self.Code == 10000 || Some(self.Code) == alsoAccepted {
            return Ok(self.data);
        }
        Err(match self.Code {
            10103 => Failure::NeedsRole,
            10403 => Failure::Login,
            10301 => Failure::Limited(None),
            code => Failure::Other(match self.msg.as_deref().map(str::trim) {
                Some(reason) if !reason.is_empty() => format!("{reason}（{code}）"),
                _ => format!("石之家返回 {code}"),
            }),
        })
    }
}

fn RetryAfter(header: &HeaderValue) -> Option<Duration> {
    let value = header.to_str().ok()?;
    if let Ok(seconds) = value.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let date = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    Some(Duration::from_secs(
        (date.timestamp() - Utc::now().timestamp()).max(0) as u64,
    ))
}

pub(super) fn Send(request: RequestBuilder, cookie: &str) -> Result<Response, Failure> {
    let response = request
        .query(&[("tempsuid", Uuid::new_v4().to_string())])
        .header(COOKIE, cookie)
        .header(ORIGIN, Site)
        .header(REFERER, format!("{Site}/"))
        .header(ACCEPT, "application/json")
        .header("X-Requested-With", "XMLHttpRequest")
        .send()?;
    let status = response.status();
    match status.as_u16() {
        200..=299 => Ok(response),
        401 => Err(Failure::Login),
        429 => Err(Failure::Limited(
            response.headers().get(RETRY_AFTER).and_then(RetryAfter),
        )),
        _ => Err(Failure::Other(format!("HTTP {status}"))),
    }
}
