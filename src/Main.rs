// 在桌面线程更新界面，在后台执行账号验证、签到和领奖。
#![allow(non_snake_case, non_upper_case_globals)]
#![windows_subsystem = "windows"]

mod CheckIn;
mod Community;
mod Desktop;
mod Login;
mod Roles;
mod Settings;

use std::cell::RefCell;
use std::env;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

use CheckIn::Today;
use Community::Failure;
use anyhow::Result;
use chrono::NaiveDate;
use native_windows_gui as nwg;
use reqwest::blocking::Client;
use single_instance::SingleInstance;
use slint::winit_030::{
    EventResult, WinitWindowAccessor, winit::event::WindowEvent, winit::window::WindowButtons,
};
use slint::{ComponentHandle, Timer, TimerMode};

enum Action {
    Login(String),
    Pushed(String),
    PhoneConfirmed,
    LoginFinished(String, Result<String>),
    Sign(bool),
    SignProgress(String),
    SignFinished(NaiveDate, Result<String, (bool, Failure)>),
    ChooseArea,
    BindRole,
    RoleFinished(Result<Roles::Selection, Failure>),
    Auto(bool),
    Startup(bool),
}

#[derive(Clone)]
struct Inbox {
    sender: Sender<Action>,
    notice: nwg::NoticeSender,
}

impl Inbox {
    fn Post(&self, action: Action) {
        if self.sender.send(action).is_ok() {
            self.notice.notice();
        }
    }
}

struct Application {
    ui: Rc<Desktop::Desktop>,
    inbox: Inbox,
    http: Client,
    settings: Settings::Settings,
    settingsDir: PathBuf,
    cookie: String,
    retryAt: Option<Instant>,
    areas: Vec<Roles::Area>,
    characters: Vec<Roles::Character>,
}

impl Application {
    fn StartLogin(&mut self, account: String) -> Result<()> {
        let account = account.trim().to_owned();
        if self.ui.Panel.get_busy() || account.is_empty() {
            return Ok(());
        }
        let inbox = self.inbox.clone();
        thread::Builder::new()
            .name("phone-login".into())
            .spawn(move || {
                let result = Login::Approve(
                    &account,
                    |code| inbox.Post(Action::Pushed(code)),
                    || inbox.Post(Action::PhoneConfirmed),
                );
                inbox.Post(Action::LoginFinished(account, result));
            })?;
        self.ui.Panel.set_editing(false);
        self.ui.Panel.set_busy(true);
        self.ui.Report("发送验证中", "正在向叨鱼发送登录请求。");
        Ok(())
    }

    fn StartSign(&mut self, manual: bool) -> Result<()> {
        let today = Today();
        if self.ui.Panel.get_busy() {
            return Ok(());
        }
        if self.cookie.is_empty() {
            if manual {
                self.ui.Panel.set_editing(true);
                self.ui.Show()?;
            }
            return Ok(());
        }
        if self.ui.Panel.get_binding() {
            if manual {
                self.ui.Panel.set_editing(false);
                self.ui.Show()?;
                if self.areas.is_empty() {
                    self.StartRoles(Roles::Request::Areas)?;
                }
            }
            return Ok(());
        }
        if !manual
            && (!self.settings.EnableAutoSignIn
                || self.settings.LastCompletedDay == Some(today)
                || self.ui.Panel.get_editing())
        {
            return Ok(());
        }
        if self.IsRateLimited(manual) {
            return Ok(());
        }
        let client = self.http.clone();
        let cookie = self.cookie.clone();
        let inbox = self.inbox.clone();
        thread::Builder::new()
            .name("checkin".into())
            .spawn(move || {
                let result = CheckIn::CheckIn::Start(today).Perform(&client, &cookie, |message| {
                    inbox.Post(Action::SignProgress(message));
                });
                inbox.Post(Action::SignFinished(today, result));
            })?;
        self.ui.Panel.set_busy(true);
        self.ui.Panel.set_editing(false);
        self.ui.Report("签到中", "正在提交签到。");
        Ok(())
    }

    fn IsRateLimited(&self, manual: bool) -> bool {
        let limited = self.retryAt.is_some_and(|until| Instant::now() < until);
        if limited && manual {
            self.ui.Report("稍后再试", "石之家仍在限制请求。");
        }
        limited
    }

    fn StartRoles(&mut self, request: Roles::Request) -> Result<()> {
        if !self.ui.Panel.get_binding() || self.ui.Panel.get_busy() || self.IsRateLimited(true) {
            return Ok(());
        }
        let headline = match &request {
            Roles::Request::Areas => "正在读取大区",
            Roles::Request::Characters(_) => "正在读取角色",
            Roles::Request::Bind(_) => "正在绑定角色",
        };
        let client = self.http.clone();
        let cookie = self.cookie.clone();
        let inbox = self.inbox.clone();
        thread::Builder::new()
            .name("character".into())
            .spawn(move || inbox.Post(Action::RoleFinished(request.Perform(&client, &cookie))))?;
        self.ui.Panel.set_busy(true);
        self.ui.Panel.set_headline(headline.into());
        Ok(())
    }

    fn SetCharacters(&mut self, prompt: &str, characters: Vec<Roles::Character>) {
        self.ui.Panel.set_characters(Desktop::Choices(
            prompt,
            characters
                .iter()
                .map(|role| format!("{} · {}", role.Name, role.World)),
        ));
        self.ui
            .Panel
            .set_character_index(i32::from(characters.len() == 1));
        self.characters = characters;
    }

    fn SelectedArea(&self) -> Option<u32> {
        let index = usize::try_from(self.ui.Panel.get_area_index() - 1).ok()?;
        self.areas.get(index).map(|area| area.Id)
    }

    fn ChooseArea(&mut self) -> Result<()> {
        self.SetCharacters("请先选择大区", Vec::new());
        if let Some(area) = self.SelectedArea() {
            self.StartRoles(Roles::Request::Characters(area))?;
        }
        Ok(())
    }

    fn ReportFailure(&mut self, headline: &str, error: Failure) -> Result<()> {
        let message = error.to_string();
        self.ui.Report(headline, &message);
        self.ui.Panel.set_expanded(true);
        match error {
            Failure::Login => {
                self.cookie.clear();
                self.settings.SavedRisingstoneCookie = None;
                self.settings.LastCompletedDay = None;
                self.ui.Panel.set_binding(false);
                self.ui.Panel.set_guest(true);
                self.ui.Notify(&message);
                let _ = self.ui.Show();
                self.settings.Save(&self.settingsDir)?;
            }
            Failure::Limited(delay) => {
                self.retryAt = Instant::now().checked_add(delay.unwrap_or(Duration::from_secs(60)));
            }
            _ => {}
        }
        Ok(())
    }

    fn FinishRoles(&mut self, result: Result<Roles::Selection, Failure>) -> Result<()> {
        self.ui.Panel.set_busy(false);
        match result {
            Ok(Roles::Selection::Areas(areas)) => {
                self.ui.Panel.set_areas(Desktop::Choices(
                    "选择大区",
                    areas.iter().map(|a| a.Name.clone()),
                ));
                self.ui.Panel.set_area_index(0);
                let headline = if areas.is_empty() {
                    "暂时没有可选大区"
                } else {
                    "选择大区和角色"
                };
                self.ui.Panel.set_headline(headline.into());
                self.areas = areas;
            }
            Ok(Roles::Selection::Characters(area, characters)) => {
                if Some(area) != self.SelectedArea() {
                    return self.ChooseArea();
                }
                let prompt = if characters.is_empty() {
                    "此大区没有可绑定的角色"
                } else {
                    "选择游戏角色"
                };
                self.SetCharacters(prompt, characters);
                self.ui.Panel.set_headline("选择大区和角色".into());
            }
            Ok(Roles::Selection::Bound(session)) => {
                self.ui.Panel.set_binding(false);
                self.ui.Report("已绑定角色", "石之家已确认角色绑定。");
                if let Some(cookie) = session {
                    self.cookie = cookie;
                    if let Err(error) = self.settings.SaveSession(&self.settingsDir, &self.cookie) {
                        self.ui.Record(&error.to_string());
                    }
                }
                self.StartSign(true)?;
            }
            Err(error) => {
                if self.characters.is_empty() {
                    self.ui.Panel.set_area_index(0);
                }
                self.ReportFailure("角色操作未完成", error)?;
            }
        }
        Ok(())
    }

    fn Handle(&mut self, action: Action) -> Result<()> {
        match action {
            Action::Login(account) => self.StartLogin(account)?,
            Action::Pushed(code) => {
                let prompt = if code.is_empty() {
                    "请在叨鱼确认".into()
                } else {
                    format!("请在叨鱼确认 · {code}")
                };
                self.ui.Report(&prompt, &prompt);
            }
            Action::PhoneConfirmed => {
                self.ui
                    .Report("正在登录石之家", "叨鱼已确认，正在登录石之家。");
            }
            Action::LoginFinished(account, result) => {
                self.ui.Panel.set_busy(false);
                let session = result.and_then(|cookie| {
                    let mut next = self.settings.clone();
                    next.Account = account;
                    next.LastCompletedDay = None;
                    next.SaveSession(&self.settingsDir, &cookie)?;
                    self.settings = next;
                    Ok(cookie)
                });
                match session {
                    Ok(cookie) => {
                        self.cookie = cookie;
                        self.ui.Panel.set_binding(false);
                        self.ui.Panel.set_guest(false);
                        self.ui
                            .Panel
                            .set_account(self.settings.Account.as_str().into());
                        self.ui
                            .Report("已登录", "叨鱼已确认，石之家已签发签到会话。");
                        self.StartSign(true)?;
                    }
                    Err(error) => {
                        self.ui.Report("登录未完成", &error.to_string());
                        self.ui.Panel.set_expanded(true);
                    }
                }
            }
            Action::Sign(manual) => self.StartSign(manual)?,
            Action::SignProgress(message) => self.ui.Report("领取奖励中", &message),
            Action::ChooseArea => self.ChooseArea()?,
            Action::BindRole => {
                if self.areas.is_empty() {
                    self.StartRoles(Roles::Request::Areas)?;
                } else if let Ok(index) = usize::try_from(self.ui.Panel.get_character_index() - 1)
                    && let Some(role) = self.characters.get(index)
                {
                    self.StartRoles(Roles::Request::Bind(role.Id.clone()))?;
                }
            }
            Action::RoleFinished(result) => self.FinishRoles(result)?,
            Action::SignFinished(day, result) => {
                self.ui.Panel.set_busy(false);
                match result {
                    Ok(message) => {
                        self.settings.LastCompletedDay = Some(day);
                        self.ui.Report("今日已签到", &message);
                        self.ui.Notify("今日签到和奖励领取已完成。");
                        self.settings.Save(&self.settingsDir)?;
                    }
                    Err((_, Failure::NeedsRole)) => {
                        self.areas.clear();
                        self.ui
                            .Panel
                            .set_areas(Desktop::Choices("选择大区", std::iter::empty()));
                        self.ui.Panel.set_area_index(0);
                        self.SetCharacters("请先选择大区", Vec::new());
                        self.ui.Panel.set_binding(true);
                        self.ui.Report("需要绑定角色", "石之家要求先绑定游戏角色。");
                        self.StartRoles(Roles::Request::Areas)?;
                    }
                    Err((signed, error)) => {
                        let headline = match &error {
                            _ if signed => "领奖未完成",
                            Failure::Login => "登录已过期",
                            Failure::Limited(_) => "稍后再试",
                            _ => "签到未完成",
                        };
                        self.ReportFailure(headline, error)?;
                    }
                }
            }
            Action::Auto(enabled) => {
                let mut next = self.settings.clone();
                next.EnableAutoSignIn = enabled;
                next.Save(&self.settingsDir)?;
                self.settings = next;
                self.ui.Panel.set_automatic(enabled);
                if enabled {
                    self.StartSign(false)?;
                }
            }
            Action::Startup(enabled) => {
                Settings::SetAutoStart(enabled)?;
                self.ui.Panel.set_startup(enabled);
            }
        }
        Ok(())
    }
}

fn main() -> Result<()> {
    let instance = SingleInstance::new(concat!(env!("CARGO_PKG_NAME"), "_SingleInstance"))?;
    if !instance.is_single() {
        return Ok(());
    }
    Desktop::RegisterNotificationName();
    nwg::init()?;
    slint::BackendSelector::new()
        .with_winit_window_attributes_hook(|attributes| {
            attributes
                .with_transparent(false)
                .with_resizable(false)
                .with_enabled_buttons(WindowButtons::CLOSE)
        })
        .select()?;

    let mut settingsDir = env::current_exe()?;
    settingsDir.pop();
    let settings = Settings::Settings::Load(&settingsDir)?;
    let ui = Rc::new(Desktop::Desktop::Create(
        settings.EnableAutoSignIn,
        Settings::IsAutoStartEnabled(),
    )?);
    let cookie = settings.ReadSession().unwrap_or_default();
    ui.Panel.set_guest(cookie.is_empty());
    ui.Panel.set_editing(cookie.is_empty());
    ui.Panel.set_account(settings.Account.as_str().into());
    ui.Panel.set_headline(
        if cookie.is_empty() {
            "未登录"
        } else if settings.LastCompletedDay == Some(Today()) {
            "今日已签到"
        } else {
            "待签到"
        }
        .into(),
    );
    let (sender, receiver) = mpsc::channel();
    let inbox = Inbox {
        sender,
        notice: ui.Shell.Notice.sender(),
    };
    let app = RefCell::new(Application {
        ui: Rc::clone(&ui),
        inbox: inbox.clone(),
        http: Login::HttpClient().build()?,
        settings,
        settingsDir,
        cookie,
        retryAt: None,
        areas: Vec::new(),
        characters: Vec::new(),
    });
    let desktop = Rc::clone(&ui);
    let commands = inbox.clone();
    let handler = nwg::full_bind_event_handler(&ui.Shell.Host.handle, move |event, _, handle| {
        use nwg::Event;
        match event {
            Event::OnNotice if handle == desktop.Shell.Notice => {
                for action in receiver.try_iter() {
                    if let Err(error) = app.borrow_mut().Handle(action) {
                        desktop.Record(&error.to_string());
                        desktop.Panel.set_expanded(true);
                    }
                }
            }
            Event::OnContextMenu if handle == desktop.Shell.Tray => {
                let (x, y) = nwg::GlobalCursor::position();
                desktop.Shell.Menu.popup(x, y);
            }
            Event::OnMousePress(nwg::MousePressEvent::MousePressLeftUp)
                if handle == desktop.Shell.Tray =>
            {
                let _ = desktop.Show();
            }
            Event::OnMenuItemSelected if handle == desktop.Shell.ShowItem => {
                let _ = desktop.Show();
            }
            Event::OnMenuItemSelected if handle == desktop.Shell.SignItem => {
                commands.Post(Action::Sign(true))
            }
            Event::OnMenuItemSelected if handle == desktop.Shell.ExitItem => {
                let _ = slint::quit_event_loop();
            }
            _ => {}
        }
    });
    let login = inbox.clone();
    ui.Panel
        .on_login(move |account| login.Post(Action::Login(account.to_string())));
    let sign = inbox.clone();
    ui.Panel.on_sign(move || sign.Post(Action::Sign(true)));
    let area = inbox.clone();
    ui.Panel
        .on_select_area(move || area.Post(Action::ChooseArea));
    let bind = inbox.clone();
    ui.Panel.on_bind_role(move || bind.Post(Action::BindRole));
    let auto = inbox.clone();
    ui.Panel
        .on_autosign(move |enabled| auto.Post(Action::Auto(enabled)));
    let startup = inbox.clone();
    ui.Panel
        .on_autostart(move |enabled| startup.Post(Action::Startup(enabled)));
    let weak = ui.Panel.as_weak();
    ui.Panel.on_dismiss(move || {
        if let Some(panel) = weak.upgrade() {
            let _ = panel.hide();
        }
    });
    ui.Panel.window().on_winit_window_event(|window, event| {
        if matches!(event, WindowEvent::Resized(_) | WindowEvent::Occluded(true))
            && window.is_minimized()
        {
            let _ = window.hide();
        }
        EventResult::Propagate
    });
    let weak = ui.Panel.as_weak();
    ui.Panel.on_drag(move || {
        if let Some(panel) = weak.upgrade() {
            let _ = panel
                .window()
                .with_winit_window(|window| window.drag_window());
        }
    });
    if !env::args_os().skip(1).any(|arg| arg == "--silent") {
        ui.Show()?;
    }
    let tick = inbox.clone();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_secs(60), move || {
        tick.Post(Action::Sign(false))
    });
    inbox.Post(Action::Sign(false));
    let result = slint::run_event_loop_until_quit();
    nwg::unbind_event_handler(&handler);
    result?;
    Ok(())
}
