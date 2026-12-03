// 使用盛趣叨鱼推送登录，并用石之家的服务票据取得签到会话。
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use reqwest::Url;
use reqwest::blocking::{Client, ClientBuilder, RequestBuilder, Response};
use reqwest::cookie::{CookieStore, Jar};
use reqwest::header::REFERER;
use reqwest::redirect::Policy;
use serde::Deserialize;

pub(super) const Site: &str = "https://ff14risingstones.web.sdo.com";
pub(super) const Api: &str = "https://apiff14risingstones.web.sdo.com";
const Service: &str = "https://apiff14risingstones.web.sdo.com/api/home/GHome/login?redirectUrl=https://ff14risingstones.web.sdo.com/pc/index.html";
const Pending: i64 = -10516808;

pub(super) fn HttpClient() -> ClientBuilder {
    Client::builder()
        .user_agent(concat!(
            env!("CARGO_PKG_NAME"),
            "/",
            env!("CARGO_PKG_VERSION")
        ))
        .referer(false)
        .redirect(Policy::custom(|attempt| {
            let target = attempt.url();
            // 只有换票请求跟随盛趣站内的 HTTPS 跳转。
            if attempt
                .previous()
                .first()
                .is_some_and(|url| url.path() == "/api/home/GHome/login")
                && target.scheme() == "https"
                && target
                    .domain()
                    .is_some_and(|host| host == "sdo.com" || host.ends_with(".sdo.com"))
                && target.username().is_empty()
                && target.password().is_none()
            {
                Policy::limited(20).redirect(attempt)
            } else {
                attempt.stop()
            }
        }))
        .timeout(Duration::from_secs(20))
}

fn Send(request: RequestBuilder) -> Result<Response> {
    let response = request.send().map_err(reqwest::Error::without_url)?;
    let status = response.status();
    ensure!(status.is_success(), "HTTP {status}");
    Ok(response)
}

#[derive(Deserialize)]
struct Reply {
    return_code: i64,
    #[serde(default)]
    error_type: i64,
    data: Option<PushData>,
}

#[derive(Default, Deserialize)]
struct PushData {
    pushMsgSerialNum: Option<serde_json::Value>,
    pushMsgSessionKey: Option<String>,
    mappedErrorCode: Option<i64>,
    ticket: Option<String>,
}

impl Reply {
    fn Code(&self) -> i64 {
        self.data
            .as_ref()
            .and_then(|d| d.mappedErrorCode)
            .filter(|&c| c != 0)
            .unwrap_or(if self.return_code != 0 {
                self.return_code
            } else {
                self.error_type
            })
    }

    fn IntoData(self) -> Result<PushData> {
        match self.Code() {
            0 => Ok(self.data.unwrap_or_default()),
            -14001710 => bail!("请先打开手机叨鱼，再发送验证。"),
            code => bail!("盛趣未接受本次登录（{code}）。"),
        }
    }
}

fn Call(
    client: &Client,
    method: &str,
    account: &str,
    key: Option<&str>,
    timeout: Duration,
) -> Result<Reply> {
    // 盛趣为应用 6788 签发的票据绑定了换票时使用的回调地址。
    let mut url = Url::parse(&format!("https://w.cas.sdo.com/authen/{method}.jsonp"))?;
    let callback = format!("{method}_JSONPMethod");
    {
        let mut params = url.query_pairs_mut();
        params.extend_pairs([
            ("callback", callback.as_str()),
            ("inputUserId", account),
            ("appId", "6788"),
            ("areaId", "1"),
            ("serviceUrl", Service),
            ("productVersion", "v5"),
            ("frameType", "3"),
            ("locale", "zh_CN"),
            ("version", "21"),
            ("tag", "20"),
            ("authenSource", "2"),
            ("productId", "2"),
            ("scene", "login"),
            ("usage", "aliCode"),
            ("bizType", ""),
            ("source", "pc"),
        ]);
        params.append_pair("_", &chrono::Utc::now().timestamp_millis().to_string());
        if let Some(key) = key {
            params.append_pair("pushMsgSessionKey", key);
        }
    }
    let response = Send(client.get(url).timeout(timeout).header(REFERER, Site))?;
    let text = response.text().map_err(reqwest::Error::without_url)?;
    let body = text
        .trim()
        .trim_end_matches(';')
        .trim_end()
        .strip_prefix(callback.as_str())
        .and_then(|text| text.trim_start().strip_prefix('('))
        .and_then(|text| text.strip_suffix(')'))
        .context("盛趣未返回有效的登录回执。")?;
    Ok(serde_json::from_str(body)?)
}

fn CommunitySession(client: &Client, jar: &Jar, ticket: &str) -> Result<String> {
    let scope = Url::parse(&format!("{Api}/api/home/sign/signIn"))?;
    Send(
        client
            .get(Service)
            .query(&[("ticket", ticket)])
            .header(REFERER, Site),
    )?;
    #[derive(Deserialize)]
    struct LoginStatus {
        code: i64,
    }
    let response = Send(
        client
            .get(format!("{Api}/api/home/GHome/isLogin"))
            .query(&[("tempsuid", uuid::Uuid::new_v4().to_string())])
            .header(REFERER, format!("{Site}/")),
    )?;
    let body = response.bytes().map_err(reqwest::Error::without_url)?;
    let status: LoginStatus = serde_json::from_slice(&body)?;
    ensure!(
        matches!(status.code, 10000 | 10002 | 10103 | 10104),
        "叨鱼已确认，但石之家未接受本次登录（{}）。",
        status.code
    );
    if let Some(cookies) = jar.cookies(&scope)
        && let Some(cookie) = cookies.to_str()?.split(';').map(str::trim).find(|part| {
            part.strip_prefix("ff14risingstones=")
                .is_some_and(|value| !value.is_empty())
        })
    {
        return Ok(cookie.to_owned());
    }
    bail!("石之家没有签发签到会话。")
}

pub(super) fn Approve(
    account: &str,
    pushed: impl FnOnce(String),
    confirmed: impl FnOnce(),
) -> Result<String> {
    let jar = Arc::new(Jar::default());
    let client = HttpClient().cookie_provider(Arc::clone(&jar)).build()?;
    let timeout = Duration::from_secs(20);
    Call(&client, "checkAccountType", account, None, timeout)?.IntoData()?;
    let push = Call(&client, "sendPushMessage", account, None, timeout)?.IntoData()?;
    let serial = match push.pushMsgSerialNum {
        Some(serde_json::Value::String(value)) => value,
        Some(serde_json::Value::Number(value)) => value.to_string(),
        _ => String::new(),
    };
    pushed(serial);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        thread::sleep(Duration::from_secs(1));
        let remaining = deadline.saturating_duration_since(Instant::now());
        ensure!(!remaining.is_zero(), "叨鱼确认已超时，可重新发送。");
        let reply = Call(
            &client,
            "pushMessageLogin",
            account,
            push.pushMsgSessionKey.as_deref(),
            remaining.min(timeout),
        )?;
        if reply.Code() == Pending {
            continue;
        }
        let data = reply.IntoData()?;
        confirmed();
        let ticket = data
            .ticket
            .filter(|ticket| !ticket.is_empty())
            .context("叨鱼已确认，但盛趣没有签发石之家登录票据。")?;
        return CommunitySession(&client, &jar, &ticket);
    }
}
