// 读取石之家签到和角色接口的业务回执。
use std::fmt;
use std::time::Duration;

use crate::Login::Site;
use chrono::Utc;
use reqwest::blocking::{RequestBuilder, Response};
use reqwest::header::{ACCEPT, COOKIE, ORIGIN, REFERER, RETRY_AFTER};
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
        response
            .json()
            .map_err(|_| Failure::Other("石之家未返回有效的回执。".into()))
    }

    pub(super) fn Data(self, alsoAccepted: Option<i64>) -> Result<Value, Failure> {
        if self.Code == 10000 || Some(self.Code) == alsoAccepted {
            return Ok(self.data);
        }
        Err(match self.Code {
            10103 => Failure::NeedsRole,
            10403 => Failure::Login,
            10301 => Failure::Limited(None),
            code => {
                let reason = self
                    .msg
                    .as_deref()
                    .map(str::trim)
                    .filter(|msg| !msg.is_empty())
                    .unwrap_or("石之家未说明请求失败的原因");
                Failure::Other(format!("{reason}（{code}）"))
            }
        })
    }
}

pub(super) fn Send(request: RequestBuilder, cookie: &str) -> Result<Response, Failure> {
    let response = request
        .query(&[("tempsuid", Uuid::new_v4().to_string())])
        .header(COOKIE, cookie)
        .header(ORIGIN, Site)
        .header(REFERER, format!("{Site}/"))
        .header(ACCEPT, "application/json")
        .header("X-Requested-With", "XMLHttpRequest")
        .send()
        .map_err(|error| Failure::Other(format!("无法连接石之家。{}", error.without_url())))?;
    let status = response.status();
    match status.as_u16() {
        401 => return Err(Failure::Login),
        429 => {
            let delay = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|header| header.to_str().ok())
                .and_then(|value| {
                    value
                        .parse::<u64>()
                        .ok()
                        .map(Duration::from_secs)
                        .or_else(|| {
                            chrono::DateTime::parse_from_rfc2822(value)
                                .ok()
                                .map(|date| {
                                    Duration::from_secs(
                                        (date.timestamp() - Utc::now().timestamp()).max(0) as u64,
                                    )
                                })
                        })
                });
            return Err(Failure::Limited(delay));
        }
        _ if !status.is_success() => {
            return Err(Failure::Other(format!(
                "石之家返回 HTTP {}。",
                status.as_u16()
            )));
        }
        _ => {}
    }
    Ok(response)
}
