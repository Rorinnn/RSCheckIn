// 用 Slint 显示签到窗口，托盘与通知由 Windows 管理。
use anyhow::{Context, Result, ensure};
use chrono::Local;
use native_windows_gui as nwg;
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, LogicalSize, ModelRc, SharedString, VecModel};
use std::rc::Rc;
use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use winreg::{RegKey, enums::HKEY_CURRENT_USER};

slint::include_modules!();

const AppId: &str = concat!("Rorinnn.", env!("CARGO_PKG_NAME"));
const DisplayName: &str = env!("CARGO_PKG_DESCRIPTION");

pub(super) fn RegisterNotificationName() -> Result<()> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = user.create_subkey(format!(r"Software\Classes\AppUserModelId\{AppId}"))?;
    key.set_value("DisplayName", &DisplayName)
        .context("无法登记通知显示名称")?;
    let id: Vec<u16> = AppId.encode_utf16().chain([0]).collect();
    // SAFETY: id 是以 NUL 结尾的 UTF-16 字符串，在系统调用返回前保持有效。
    let result = unsafe { SetCurrentProcessExplicitAppUserModelID(id.as_ptr()) };
    ensure!(result >= 0, "Windows 无法设置应用标识（{result:#010x}）。");
    Ok(())
}

pub(super) fn Choices(prompt: &str, labels: impl Iterator<Item = String>) -> ModelRc<SharedString> {
    let choices = std::iter::once(SharedString::from(prompt))
        .chain(labels.map(SharedString::from))
        .collect::<Vec<_>>();
    Rc::new(VecModel::from(choices)).into()
}

#[derive(Default)]
pub(super) struct Shell {
    pub(super) Host: nwg::Window,
    icon: nwg::Icon,
    pub(super) Tray: nwg::TrayNotification,
    pub(super) Menu: nwg::Menu,
    pub(super) ShowItem: nwg::MenuItem,
    pub(super) SignItem: nwg::MenuItem,
    pub(super) ExitItem: nwg::MenuItem,
    pub(super) Notice: nwg::Notice,
}

pub(super) struct Desktop {
    pub(super) Panel: Dashboard,
    pub(super) Shell: Shell,
    records: Rc<VecModel<LogEntry>>,
}

impl Desktop {
    pub(super) fn Create(automatic: bool, startup: bool) -> Result<Self> {
        let panel = Dashboard::new()?;
        let weak = panel.as_weak();
        panel.on_fit(move || {
            if let Some(panel) = weak.upgrade() {
                panel
                    .window()
                    .set_size(LogicalSize::new(360.0, panel.get_panelheight()));
            }
        });
        panel.set_automatic(automatic);
        panel.set_startup(startup);
        let records = Rc::new(VecModel::default());
        panel.set_records(ModelRc::from(Rc::clone(&records)));
        let mut shell = Shell::default();
        nwg::Window::builder()
            .flags(nwg::WindowFlags::empty())
            .build(&mut shell.Host)?;
        shell.icon = nwg::Icon::from_bin(include_bytes!("../icons/Check.ico"))?;
        nwg::TrayNotification::builder()
            .parent(&shell.Host)
            .icon(Some(&shell.icon))
            .tip(Some(DisplayName))
            .build(&mut shell.Tray)?;
        nwg::Menu::builder()
            .parent(&shell.Host)
            .popup(true)
            .build(&mut shell.Menu)?;
        nwg::MenuItem::builder()
            .parent(&shell.Menu)
            .text("显示主窗口")
            .build(&mut shell.ShowItem)?;
        nwg::MenuItem::builder()
            .parent(&shell.Menu)
            .text("立即签到")
            .build(&mut shell.SignItem)?;
        nwg::MenuItem::builder()
            .parent(&shell.Menu)
            .text("退出")
            .build(&mut shell.ExitItem)?;
        nwg::Notice::builder()
            .parent(&shell.Host)
            .build(&mut shell.Notice)?;
        Ok(Self {
            Panel: panel,
            Shell: shell,
            records,
        })
    }

    pub(super) fn Show(&self) {
        if let Err(error) = self.Panel.show() {
            nwg::error_message("无法显示签到窗口", &error.to_string());
            return;
        }
        self.Panel.window().set_minimized(false);
        self.Panel
            .window()
            .with_winit_window(|window| window.focus_window());
    }

    pub(super) fn Expand(&self, expanded: bool) {
        self.Panel.set_expanded(expanded);
    }

    pub(super) fn Report(&self, title: &str, message: &str) {
        self.Panel.set_headline(title.into());
        self.Record(message);
    }

    pub(super) fn Record(&self, message: &str) {
        self.records.insert(
            0,
            LogEntry {
                time: Local::now().format("%H:%M:%S").to_string().into(),
                message: message.into(),
            },
        );
    }

    pub(super) fn Notify(&self, message: &str) {
        self.Shell.Tray.show(
            message,
            Some(DisplayName),
            Some(nwg::TrayNotificationFlags::USER_ICON),
            Some(&self.Shell.icon),
        );
    }
}
