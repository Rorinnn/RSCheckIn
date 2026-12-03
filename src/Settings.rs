// 保存签到设置并管理当前用户的开机启动项。
use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::Path;

use anyhow::Result;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

const SettingsFile: &str = "settings.json";
const RunKey: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const EntryName: &str = env!("CARGO_PKG_NAME");

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Settings {
    pub(super) Account: String,
    pub(super) SavedRisingstoneCookie: Option<Vec<u8>>,
    pub(super) EnableAutoSignIn: bool,
    pub(super) LastCompletedDay: Option<NaiveDate>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            Account: String::new(),
            SavedRisingstoneCookie: None,
            EnableAutoSignIn: true,
            LastCompletedDay: None,
        }
    }
}

impl Settings {
    pub(super) fn ReadSession(&self) -> Result<String> {
        let Some(data) = &self.SavedRisingstoneCookie else {
            return Ok(String::new());
        };
        Ok(String::from_utf8(Self::Crypt(data, false)?)?)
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
            return Err(io::Error::last_os_error().into());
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

    pub(super) fn Load(dir: &Path) -> Result<Self> {
        match File::open(dir.join(SettingsFile)) {
            Ok(file) => Ok(serde_json::from_reader(file)?),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn Save(&self, dir: &Path) -> Result<()> {
        let mut file = NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(file.as_file_mut(), self)?;
        file.as_file().sync_all()?;
        file.persist(dir.join(SettingsFile))?;
        Ok(())
    }

    pub(super) fn SaveSession(&mut self, dir: &Path, cookie: &str) -> Result<()> {
        self.SavedRisingstoneCookie = Some(Self::Crypt(cookie.as_bytes(), true)?);
        self.Save(dir)
    }
}

pub(super) fn IsAutoStartEnabled() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RunKey)
        .and_then(|key| key.get_raw_value(EntryName))
        .is_ok()
}

pub(super) fn SetAutoStart(enabled: bool) -> io::Result<()> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    if enabled {
        let exe = env::current_exe()?;
        let mut command = OsString::from("\"");
        command.push(exe);
        command.push("\" --silent");
        let (key, _) = user.create_subkey(RunKey)?;
        return key.set_value(EntryName, &command);
    }

    match user
        .open_subkey_with_flags(RunKey, KEY_SET_VALUE)
        .and_then(|key| key.delete_value(EntryName))
    {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
