// 保存签到设置并管理当前用户的开机启动项。
use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tempfile::NamedTempFile;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

const RunKey: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const EntryName: &str = env!("CARGO_PKG_NAME");
const PreviousEntryName: &str = "FF14RisingstoneCheckIn";

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Settings {
    pub(super) Account: String,
    pub(super) SavedRisingstoneCookie: Session,
    pub(super) EnableAutoSignIn: bool,
    pub(super) LastCompletedDay: Option<NaiveDate>,
    #[serde(flatten)]
    other: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            Account: String::new(),
            SavedRisingstoneCookie: Session::Legacy(String::new()),
            EnableAutoSignIn: true,
            LastCompletedDay: None,
            other: Map::new(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub(super) enum Session {
    Legacy(String),
    Windows(Vec<u8>),
}

impl Session {
    pub(super) fn Read(&self) -> Result<String> {
        match self {
            Self::Legacy(cookie) => Ok(cookie.clone()),
            Self::Windows(data) => {
                String::from_utf8(Self::Crypt(data, false)?).context("签到会话编码有误")
            }
        }
    }

    pub(super) fn Protect(cookie: &str) -> Result<Self> {
        Ok(Self::Windows(Self::Crypt(cookie.as_bytes(), true)?))
    }

    fn Crypt(bytes: &[u8], protect: bool) -> Result<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: bytes.len().try_into()?,
            pbData: bytes.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // SAFETY: DPAPI 只读输入切片，成功后返回由 LocalFree 释放的缓冲区。
        let ok = unsafe {
            if protect {
                CryptProtectData(
                    &input,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            }
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error())
                .context("Windows 无法处理当前用户的签到会话");
        }
        // SAFETY: 成功的调用提供 cbData 个字节，复制完成后只释放一次。
        let result = unsafe {
            let data = if output.cbData == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec()
            };
            LocalFree(output.pbData.cast());
            data
        };
        Ok(result)
    }
}

impl Settings {
    pub(super) fn Load(path: &Path) -> Result<Self> {
        match File::open(path) {
            Ok(file) => serde_json::from_reader(file).context("settings.json 格式有误"),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).context("无法读取 settings.json"),
        }
    }

    pub(super) fn Save(&self, path: &Path) -> Result<()> {
        let dir = path.parent().context("找不到设置目录")?;
        let mut file = NamedTempFile::new_in(dir).context("无法在程序目录保存设置")?;
        serde_json::to_writer_pretty(file.as_file_mut(), self).context("无法写入签到设置")?;
        file.as_file().sync_all().context("无法保存签到设置")?;
        file.persist(path).context("无法更新 settings.json")?;
        Ok(())
    }
}

fn HasStartupEntry(name: &str) -> Result<bool> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let value = user
        .open_subkey(RunKey)
        .and_then(|key| key.get_value::<OsString, _>(name));
    match value {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).context("无法读取开机启动项"),
    }
}

pub(super) fn IsAutoStartEnabled() -> Result<bool> {
    if !HasStartupEntry(PreviousEntryName)? {
        return HasStartupEntry(EntryName);
    }
    SetAutoStart(true)?;
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(RunKey, KEY_SET_VALUE)?
        .delete_value(PreviousEntryName)
        .context("无法移除旧的开机启动项")?;
    Ok(true)
}

pub(super) fn SetAutoStart(enabled: bool) -> Result<()> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    if enabled {
        let exe = env::current_exe()?;
        let mut command = OsString::from("\"");
        command.push(exe);
        command.push("\" --silent");
        let (key, _) = user.create_subkey(RunKey)?;
        key.set_value(EntryName, &command)?;
        return Ok(());
    }

    match user
        .open_subkey_with_flags(RunKey, KEY_SET_VALUE)
        .and_then(|key| key.delete_value(EntryName))
    {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).context("无法关闭开机自启"),
    }
}
