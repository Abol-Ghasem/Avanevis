use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::update::SemVer;

/// Разбирает HTTPS URL вида `https://host[:port]/path...` без использования plain HTTP.
pub fn split_https_url(url: &str) -> Result<(&str, u16, &str), String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "Поддерживаются только защищённые HTTPS-адреса".to_string())?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err("Пустое имя хоста в URL".into());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
            let port = p.parse::<u16>().map_err(|_| "Invalid URL port")?;
            (h, port)
        }
        _ => (authority, 443),
    };
    Ok((host, port, path))
}

pub fn resolve_latest_tag(_url: &str) -> Result<(String, SemVer), String> {
    // Fork: fully offline — network access removed.
    Err("network access is disabled in this fork".into())
}

pub fn download_text(_url: &str, _cancel: &AtomicBool) -> Result<String, String> {
    Err("network access is disabled in this fork".into())
}

pub fn download_file_with_progress<F>(
    url: &str,
    dest: &Path,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u64, Option<u64>),
{
    let _ = (url, dest, cancel, on_progress);
    Err("network access is disabled in this fork".into())
}

pub fn compute_file_sha256(path: &Path) -> Result<String, String> {
    imp::compute_file_sha256(path)
}

pub fn open_url_in_browser(url: &str) -> Result<(), String> {
    imp::open_url_in_browser(url)
}

pub fn reveal_file_in_file_manager(path: &Path) -> Result<(), String> {
    imp::reveal_file_in_file_manager(path)
}

pub fn downloads_dir() -> Result<PathBuf, String> {
    imp::downloads_dir()
}

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io::Read;
    use std::path::{Path, PathBuf};

    use windows::Win32::Security::Cryptography::{
        BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_OBJECT_LENGTH, BCRYPT_SHA256_ALGORITHM,
        BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash,
        BCryptGetProperty, BCryptHashData, BCryptOpenAlgorithmProvider,
    };
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath, ShellExecuteW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{PCWSTR, w};


    struct AlgGuard(BCRYPT_ALG_HANDLE);
    impl Drop for AlgGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = BCryptCloseAlgorithmProvider(self.0, 0);
            }
        }
    }

    struct HashGuard(BCRYPT_HASH_HANDLE);
    impl Drop for HashGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = BCryptDestroyHash(self.0);
            }
        }
    }

    fn wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn compute_file_sha256(path: &Path) -> Result<String, String> {
        let mut alg = BCRYPT_ALG_HANDLE::default();
        let st = unsafe {
            BCryptOpenAlgorithmProvider(
                &mut alg,
                BCRYPT_SHA256_ALGORITHM,
                PCWSTR::null(),
                Default::default(),
            )
        };
        if st.is_err() {
            return Err(format!("BCryptOpenAlgorithmProvider failed: {st:?}"));
        }
        let alg_guard = AlgGuard(alg);

        let mut obj_len: u32 = 0;
        let mut cb_result: u32 = 0;
        let mut obj_len_bytes = [0_u8; 4];
        let st = unsafe {
            BCryptGetProperty(
                alg_guard.0.into(),
                BCRYPT_OBJECT_LENGTH,
                Some(&mut obj_len_bytes),
                &mut cb_result,
                0,
            )
        };
        if st.is_err() {
            return Err(format!("BCryptGetProperty failed: {st:?}"));
        }
        obj_len = u32::from_ne_bytes(obj_len_bytes).max(obj_len);

        let mut hash_obj = vec![0_u8; obj_len as usize];
        let mut hash = BCRYPT_HASH_HANDLE::default();
        let st = unsafe { BCryptCreateHash(alg_guard.0, &mut hash, Some(&mut hash_obj), None, 0) };
        if st.is_err() {
            return Err(format!("BCryptCreateHash failed: {st:?}"));
        }
        let hash_guard = HashGuard(hash);

        let mut file =
            File::open(path).map_err(|e| format!("Failed to открыть file для SHA-256: {e}"))?;
        let mut buf = [0_u8; 64 * 1024];
        loop {
            let n = file
                .read(&mut buf)
                .map_err(|e| format!("Error чтения fileа для SHA-256: {e}"))?;
            if n == 0 {
                break;
            }
            let st = unsafe { BCryptHashData(hash_guard.0, &buf[..n], 0) };
            if st.is_err() {
                return Err(format!("BCryptHashData failed: {st:?}"));
            }
        }

        let mut digest = [0_u8; 32];
        let st = unsafe { BCryptFinishHash(hash_guard.0, &mut digest, 0) };
        if st.is_err() {
            return Err(format!("BCryptFinishHash failed: {st:?}"));
        }

        let mut hex = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write;
            let _ = write!(&mut hex, "{b:02x}");
        }
        Ok(hex)
    }

    pub fn open_url_in_browser(url: &str) -> Result<(), String> {
        let url_w = wide_null(url);
        let res = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(url_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if res.0 as isize <= 32 {
            Err("Failed to открыть страницу релиза в браузере".into())
        } else {
            Ok(())
        }
    }

    pub fn reveal_file_in_file_manager(path: &Path) -> Result<(), String> {
        // ShellExecute with the parent dir as a discrete wide string: no
        // command-line joining, so spaces/long paths can't break parsing
        // (explorer "/select,<path>" splits on spaces/commas — task fix).
        let target = path.parent().unwrap_or(path);
        let target_w = wide_null(&target.to_string_lossy());
        let res = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(target_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if res.0 as isize <= 32 {
            Err("Failed to открыть проводник".into())
        } else {
            Ok(())
        }
    }

    pub fn downloads_dir() -> Result<PathBuf, String> {
        unsafe {
            if let Ok(pwstr) = SHGetKnownFolderPath(&FOLDERID_Downloads, Default::default(), None) {
                let path_str = pwstr.to_string().ok();
                CoTaskMemFree(Some(pwstr.as_ptr() as *const c_void));
                if let Some(s) = path_str {
                    return Ok(PathBuf::from(s));
                }
            }
        }
        std::env::var_os("USERPROFILE")
            .map(|p| PathBuf::from(p).join("Downloads"))
            .ok_or_else(|| "Failed to определить папку «Загрузки»".into())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::Duration;


    const UA: &str = concat!("dictor-updater/", env!("CARGO_PKG_VERSION"));

    pub fn resolve_latest_tag(url: &str) -> Result<(String, SemVer), String> {
        let _ = split_https_url(url)?;
        let out = Command::new("/usr/bin/curl")
            .args([
                "-fsSLI",
                "--max-time",
                "15",
                "-A",
                UA,
                "-o",
                "/dev/null",
                "-w",
                "%{url_effective}",
                url,
            ])
            .output()
            .map_err(|e| format!("Failed to запустить curl: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("Failed to проверить релиз: {}", err.trim()));
        }
        let resolved = String::from_utf8_lossy(&out.stdout).trim().to_string();
        parse_release_tag_from_url(&resolved)
            .ok_or_else(|| format!("Последний релиз не является стабильным тегом vX.Y.Z: {resolved}"))
    }

    pub fn download_text(url: &str, cancel: &AtomicBool) -> Result<String, String> {
        let _ = split_https_url(url)?;
        if cancel.load(Ordering::Acquire) {
            return Err("Загрузка отменена пользователем".into());
        }
        let out = Command::new("/usr/bin/curl")
            .args(["-fsSL", "--max-time", "20", "-A", UA, url])
            .output()
            .map_err(|e| format!("Error запуска curl: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("Failed to скачать контрольные суммы: {}", err.trim()));
        }
        if out.stdout.len() > 256 * 1024 {
            return Err("Файл SHA256SUMS.txt слишком велик".into());
        }
        String::from_utf8(out.stdout)
            .map_err(|_| "SHA256SUMS.txt содержит некорректный UTF-8".into())
    }

    fn probe_content_length(url: &str) -> Option<u64> {
        let out = Command::new("/usr/bin/curl")
            .args(["-fsSLI", "--max-time", "10", "-A", UA, url])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let headers = String::from_utf8_lossy(&out.stdout);
        headers
            .lines()
            .rev()
            .find_map(|line| {
                let lower = line.to_ascii_lowercase();
                lower
                    .strip_prefix("content-length:")
                    .and_then(|v| v.trim().parse::<u64>().ok())
            })
    }

    pub fn download_file_with_progress<F>(
        url: &str,
        dest: &Path,
        cancel: &AtomicBool,
        mut on_progress: F,
    ) -> Result<(), String>
    where
        F: FnMut(u64, Option<u64>),
    {
        let _ = split_https_url(url)?;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to создать папку загрузки: {e}"))?;
        }
        let total = probe_content_length(url);
        let mut child = Command::new("/usr/bin/curl")
            .args([
                "-fsSL",
                "--connect-timeout",
                "15",
                "--max-time",
                "600",
                "-A",
                UA,
                "-o",
            ])
            .arg(dest)
            .arg(url)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to запустить загрузку через curl: {e}"))?;

        let mut last_size = 0_u64;
        loop {
            if cancel.load(Ordering::Acquire) {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(dest);
                return Err("Загрузка отменена пользователем".into());
            }
            if let Ok(meta) = fs::metadata(dest) {
                let size = meta.len();
                if size != last_size {
                    last_size = size;
                    on_progress(size, total);
                }
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    if status.success() {
                        let final_size = fs::metadata(dest).map(|m| m.len()).unwrap_or(last_size);
                        on_progress(final_size, total.or(Some(final_size)));
                        return Ok(());
                    }
                    let mut err_buf = String::new();
                    if let Some(mut stderr) = child.stderr.take() {
                        use std::io::Read;
                        let _ = stderr.read_to_string(&mut err_buf);
                    }
                    let _ = fs::remove_file(dest);
                    return Err(format!("Error скачивания fileа: {}", err_buf.trim()));
                }
                Ok(None) => thread::sleep(Duration::from_millis(120)),
                Err(e) => {
                    let _ = fs::remove_file(dest);
                    return Err(format!("Error ожидания загрузки: {e}"));
                }
            }
        }
    }

    pub fn compute_file_sha256(path: &Path) -> Result<String, String> {
        let out = Command::new("/usr/bin/shasum")
            .args(["-a", "256"])
            .arg(path)
            .output()
            .map_err(|e| format!("Failed to запустить shasum: {e}"))?;
        if !out.status.success() {
            return Err("shasum вернул ошибку при проверке fileа".into());
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let hex = stdout.split_whitespace().next().unwrap_or_default();
        if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(hex.to_ascii_lowercase())
        } else {
            Err("Некорректный формат вывода shasum".into())
        }
    }

    pub fn open_url_in_browser(url: &str) -> Result<(), String> {
        Command::new("open")
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed to открыть ссылку: {e}"))
    }

    pub fn reveal_file_in_file_manager(path: &Path) -> Result<(), String> {
        Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed to открыть Finder: {e}"))
    }

    pub fn downloads_dir() -> Result<PathBuf, String> {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Downloads"))
            .ok_or_else(|| "Failed to определить папку ~/Downloads".into())
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod imp {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicBool;

    use crate::update::SemVer;

    pub fn resolve_latest_tag(_url: &str) -> Result<(String, SemVer), String> {
        Err("Обновление поддерживается только на Windows и macOS".into())
    }
    pub fn download_text(_url: &str, _cancel: &AtomicBool) -> Result<String, String> {
        Err("Обновление поддерживается только на Windows и macOS".into())
    }
    pub fn download_file_with_progress<F>(
        _url: &str,
        _dest: &Path,
        _cancel: &AtomicBool,
        _on_progress: F,
    ) -> Result<(), String>
    where
        F: FnMut(u64, Option<u64>),
    {
        Err("Обновление поддерживается только на Windows и macOS".into())
    }
    pub fn compute_file_sha256(_path: &Path) -> Result<String, String> {
        Err("Обновление поддерживается только на Windows и macOS".into())
    }
    pub fn open_url_in_browser(_url: &str) -> Result<(), String> {
        Err("Платформа не поддерживается".into())
    }
    pub fn reveal_file_in_file_manager(_path: &Path) -> Result<(), String> {
        Err("Платформа не поддерживается".into())
    }
    pub fn downloads_dir() -> Result<PathBuf, String> {
        Err("Платформа не поддерживается".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_valid_https_urls_and_rejects_http() {
        assert_eq!(
            split_https_url("https://github.com/sefga/dictor-tinyasr/releases/latest").unwrap(),
            ("github.com", 443, "/sefga/dictor-tinyasr/releases/latest")
        );
        assert_eq!(
            split_https_url("https://example.com:8443/path?a=1").unwrap(),
            ("example.com", 8443, "/path?a=1")
        );
        assert!(split_https_url("http://github.com/test").is_err());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_bcrypt_sha256_matches_nist_vectors() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!(
            "dictor_sha_test_{}",
            crate::storage::paths::unix_time_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file_path = dir.join("abc.txt");
        {
            let mut f = std::fs::File::create(&file_path).unwrap();
            f.write_all(b"abc").unwrap();
        }
        let hex = compute_file_sha256(&file_path).expect("sha256");
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
