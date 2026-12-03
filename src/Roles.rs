// 使用石之家当前登录账号的大区、游戏角色和绑定接口。
use crate::Community::{Failure, Reply, Send};
use crate::Login::Api;
use reqwest::blocking::Client;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use uuid::Uuid;

#[derive(Deserialize)]
pub(super) struct Area {
    #[serde(rename = "AreaID")]
    pub(super) Id: u32,
    #[serde(rename = "AreaName")]
    pub(super) Name: String,
}

#[derive(Deserialize)]
pub(super) struct Character {
    #[serde(rename = "character_id", deserialize_with = "ReadCharacterId")]
    pub(super) Id: String,
    #[serde(rename = "character_name")]
    pub(super) Name: String,
    #[serde(rename = "group_name")]
    pub(super) World: String,
}

fn ReadCharacterId<'de, D: Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    match Value::deserialize(input)? {
        Value::String(id) if !id.is_empty() => Ok(id),
        Value::Number(id) if id.is_u64() => Ok(id.to_string()),
        _ => Err(serde::de::Error::custom("角色标识无效")),
    }
}

pub(super) enum Request {
    Areas,
    Characters(u32),
    Bind(String),
}

pub(super) enum Selection {
    Areas(Vec<Area>),
    Characters(u32, Vec<Character>),
    Bound(Option<String>),
}

impl Request {
    pub(super) fn Perform(self, client: &Client, cookie: &str) -> Result<Selection, Failure> {
        let base = format!("{Api}/api/home/groupAndRole");
        let request = match &self {
            Self::Areas => client.get(format!("{base}/getAreaAndGroupList")),
            Self::Characters(area) => client
                .get(format!("{base}/getFF14Characters"))
                .query(&[("AreaID", area)]),
            Self::Bind(id) => client.post(format!("{base}/bindCharacterInfo")).form(&[
                ("character_id", id.as_str()),
                ("platform", "2"),
                ("tempsuid", &Uuid::new_v4().to_string()),
            ]),
        };
        let response = Send(request, cookie)?;
        match self {
            Self::Areas => {
                let data = Reply::Read(response)?.Data(Some(10002))?;
                let areas = serde_json::from_value(data)
                    .map_err(|_| Failure::Other("无法读取石之家的大区列表。".into()))?;
                Ok(Selection::Areas(areas))
            }
            Self::Characters(area) => {
                let data = Reply::Read(response)?.Data(Some(10002))?;
                let characters = serde_json::from_value(data)
                    .map_err(|_| Failure::Other("无法读取这个大区的游戏角色。".into()))?;
                Ok(Selection::Characters(area, characters))
            }
            Self::Bind(_) => {
                let session = response
                    .cookies()
                    .filter(|entry| entry.name() == "ff14risingstones")
                    .last()
                    .map(|entry| entry.value().to_owned());
                Reply::Read(response)?.Data(Some(10002))?;
                match session {
                    Some(value) if value.is_empty() => Err(Failure::Login),
                    value => Ok(Selection::Bound(
                        value.map(|v| format!("ff14risingstones={v}")),
                    )),
                }
            }
        }
    }
}
