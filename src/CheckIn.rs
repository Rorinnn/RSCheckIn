// 按石之家接口的回执推进每日签到和当月奖励领取。
use std::collections::VecDeque;

use crate::Community::{Failure, Reply, Send};
use crate::Login::Api;
use chrono::{NaiveDate, TimeDelta, Utc};
use reqwest::blocking::Client;
use serde::Deserialize;
use uuid::Uuid;

pub(super) fn Today() -> NaiveDate {
    (Utc::now() + TimeDelta::hours(8)).date_naive()
}

#[derive(Deserialize)]
struct Reward {
    id: u64,
    #[serde(rename = "item_name")]
    itemName: String,
    #[serde(rename = "is_get")]
    isGet: i32,
}

enum Step {
    Sign,
    Rewards,
    Claim(Reward),
}

enum Progress {
    Next(String),
    Done(String),
}

pub(super) struct CheckIn {
    pub(super) Day: NaiveDate,
    step: Step,
    remaining: VecDeque<Reward>,
}

impl CheckIn {
    pub(super) fn Start(day: NaiveDate) -> Self {
        Self {
            Day: day,
            step: Step::Sign,
            remaining: VecDeque::new(),
        }
    }

    pub(super) fn Perform(
        mut self,
        client: &Client,
        cookie: &str,
        progress: impl Fn(String),
    ) -> Result<String, (bool, Failure)> {
        loop {
            let result = self
                .Request(client, cookie)
                .and_then(|reply| self.Accept(reply));
            match result {
                Ok(Progress::Next(message)) => progress(message),
                Ok(Progress::Done(message)) => return Ok(message),
                Err(error) => return Err((!matches!(self.step, Step::Sign), error)),
            }
        }
    }

    fn Request(&self, client: &Client, cookie: &str) -> Result<Reply, Failure> {
        let nonce = Uuid::new_v4().to_string();
        let month = self.Day.format("%Y-%m").to_string();
        let base = format!("{Api}/api/home/sign");
        let request = match &self.step {
            Step::Sign => client
                .post(format!("{base}/signIn"))
                .form(&[("tempsuid", &nonce)]),
            Step::Rewards => client
                .get(format!("{base}/signRewardList"))
                .query(&[("month", &month)]),
            Step::Claim(reward) => client.post(format!("{base}/getSignReward")).form(&[
                ("id", &reward.id.to_string()),
                ("month", &month),
                ("tempsuid", &nonce),
            ]),
        };
        Reply::Read(Send(request, cookie)?)
    }

    fn Accept(&mut self, reply: Reply) -> Result<Progress, Failure> {
        let code = reply.Code;
        let data = reply.Data(matches!(self.step, Step::Sign).then_some(10001))?;

        let message = match &self.step {
            Step::Sign => {
                self.step = Step::Rewards;
                let status = if code == 10000 {
                    "签到成功"
                } else {
                    "今日已签到"
                };
                return Ok(Progress::Next(format!("{status}，正在查询本月奖励。")));
            }
            Step::Rewards => {
                let rewards: Vec<Reward> = serde_json::from_value(data)
                    .map_err(|_| Failure::Other("无法读取石之家的奖励列表。".into()))?;
                self.remaining = rewards
                    .into_iter()
                    .filter(|reward| reward.isGet == 0)
                    .collect();
                if self.remaining.is_empty() {
                    return Ok(Progress::Done("今日已签到，当前没有待领取的奖励。".into()));
                }
                format!("本月有 {} 项奖励可以领取。", self.remaining.len())
            }
            Step::Claim(reward) => format!("已领取「{}」。", reward.itemName),
        };

        match self.remaining.pop_front() {
            Some(reward) => {
                self.step = Step::Claim(reward);
                Ok(Progress::Next(message))
            }
            None => Ok(Progress::Done(message)),
        }
    }
}
