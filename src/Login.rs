// 使用盛趣叨鱼推送登录，并用石之家的服务票据取得签到会话。
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::Url;
use reqwest::blocking::{Client, ClientBuilder};
use reqwest::cookie::{CookieStore, Jar};
use reqwest::header::{LOCATION, REFERER};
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
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
}

#[derive(Deserialize)]
struct Reply {
    return_code: i64,
    #[serde(default)]
    error_type: i64,
    #[serde(default)]
    data: Option<PushData>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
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
    // 旧版石之家网页登录使用应用 6788 的服务票据，回调地址必须与换票时一致。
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
    let response = client
        .get(url)
        .timeout(timeout)
        .header(REFERER, Site)
        .send()
        .map_err(|error| error.without_url())
        .context("无法连接盛趣登录服务")?;
    ensure!(
        response.status().is_success(),
        "盛趣登录接口返回 HTTP {}。",
        response.status().as_u16()
    );
    let text = response
        .text()
        .map_err(|error| error.without_url())
        .context("未能读取盛趣回执")?;
    let body = text
        .trim()
        .trim_end_matches(';')
        .trim_end()
        .strip_prefix(callback.as_str())
        .and_then(|text| text.trim_start().strip_prefix('('))
        .and_then(|text| text.strip_suffix(')'))
        .context("盛趣未返回有效的登录回执。")?;
    serde_json::from_str(body).context("无法读取盛趣登录结果")
}

fn CommunitySession(client: &Client, jar: &Jar, ticket: &str) -> Result<String> {
    let scope = Url::parse(&format!("{Api}/api/home/sign/signIn"))?;
    let mut url = Url::parse(Service)?;
    url.query_pairs_mut().append_pair("ticket", ticket);
    let mut redirects = 0;
    loop {
        let response = client
            .get(url.clone())
            .header(REFERER, Site)
            .send()
            .map_err(|error| error.without_url())
            .context("无法兑换石之家登录票据")?;
        let status = response.status();
        ensure!(
            status.is_success() || status.is_redirection(),
            "石之家登录接口返回 HTTP {}。",
            status.as_u16()
        );
        if status.is_success() {
            break;
        }
        redirects += 1;
        ensure!(redirects <= 20, "石之家登录跳转次数过多。");
        let location = response
            .headers()
            .get(LOCATION)
            .context("石之家未返回登录跳转地址")?
            .to_str()?;
        url = url
            .join(location)
            .map_err(|_| anyhow!("石之家返回的登录地址无效。"))?;
        ensure!(
            url.scheme() == "https"
                && url
                    .host_str()
                    .is_some_and(|host| host.ends_with(".sdo.com") || host == "sdo.com")
                && url.username().is_empty()
                && url.password().is_none(),
            "石之家返回了非盛趣登录地址。"
        );
    }
    #[derive(Deserialize)]
    struct LoginStatus {
        code: i64,
    }
    let response = client
        .get(format!("{Api}/api/home/GHome/isLogin"))
        .query(&[("tempsuid", uuid::Uuid::new_v4().to_string())])
        .header(REFERER, format!("{Site}/"))
        .send()
        .map_err(|error| error.without_url())
        .context("无法确认石之家登录状态")?;
    ensure!(
        response.status().is_success(),
        "石之家会话验证返回 HTTP {}。",
        response.status().as_u16()
    );
    let status: LoginStatus = response
        .json()
        .map_err(|_| anyhow!("石之家未返回有效的登录状态。"))?;
    ensure!(
        matches!(status.code, 10000 | 10002 | 10103 | 10104),
        "叨鱼已确认，但石之家未接受本次登录（{}）。",
        status.code
    );
    let cookies = jar.cookies(&scope).context("石之家没有签发签到会话。")?;
    cookies
        .to_str()?
        .split(';')
        .map(str::trim)
        .find(|part| {
            part.strip_prefix("ff14risingstones=")
                .is_some_and(|value| !value.is_empty())
        })
        .map(str::to_owned)
        .context("石之家没有签发签到会话。")
}

pub(super) fn Approve(
    account: &str,
    pushed: impl FnOnce(String),
    confirmed: impl FnOnce(),
) -> Result<String> {
    let jar = Arc::new(Jar::default());
    let client = HttpClient().cookie_provider(Arc::clone(&jar)).build()?;
    let timeout = Duration::from_secs(20);
    Call(&client, "checkAccountType", account, None, timeout)
        .context("未能检查盛趣账号")?
        .IntoData()?;
    let push = Call(&client, "sendPushMessage", account, None, timeout)
        .context("未能读取叨鱼推送回执")?
        .IntoData()?;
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
        )
        .context("未能查询叨鱼确认结果")?;
        if reply.Code() == Pending {
            continue;
        }
        let data = reply.IntoData()?;
        confirmed();
        let ticket = data
            .ticket
            .filter(|ticket| !ticket.is_empty())
            .context("叨鱼已确认，但盛趣没有签发石之家登录票据。")?;
        return CommunitySession(&client, &jar, &ticket).context("叨鱼已确认，未能登录石之家");
    }
}
