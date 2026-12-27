use chat_hub::secure;
use serde_json::{Value, json};
use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub const RELEASES: &str = "https://github.com/Quyen0305/ChatHub/releases/latest";
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Default)]
pub struct Update {
    pending: Option<(Child, Instant, String)>,
    version: String,
    digest: String,
    stage: Option<PathBuf>,
    status: String,
}

fn dev(root: &Path) -> bool {
    root.join("Cargo.toml").exists() || root.join(".git").exists()
}

impl Update {
    pub fn snapshot(&self, root: &Path) -> Value {
        json!({"current":format!("v{VERSION}"), "latest":self.version, "status":self.status,
            "busy":self.pending.is_some(), "ready":self.pending.is_none() && self.stage.is_some(),
            "dev":dev(root)})
    }

    pub fn start(&mut self, root: &Path, action: &str) -> Result<(), String> {
        if self.pending.is_some() {
            return Err("Đang xử lý cập nhật.".into());
        }
        if action == "cancel" {
            self.clear_stage();
            self.version.clear();
            self.digest.clear();
            self.status.clear();
            return Ok(());
        }
        if self.stage.is_some() != (action == "restart") {
            return Err("Trạng thái cập nhật đã thay đổi.".into());
        }
        if action == "restart"
            && dev(root)
            && root
                .join(format!("target/ChatHub-Portable-{}", self.version))
                .exists()
        {
            return Err("Bản này đã có trong thư mục target. Hãy mở ChatHub.exe ở đó.".into());
        }
        let status = match action {
            "check" => "Đang kiểm tra GitHub Releases…",
            "manual" => "Chọn ZIP Portable và nhập SHA-256 từ GitHub Releases.",
            "download" if !self.digest.is_empty() => "Đang tải và kiểm tra SHA-256…",
            "restart" => "Đang khởi động lại…",
            _ => return Err("Chưa có gói cập nhật.".into()),
        };
        if matches!(action, "download" | "manual") {
            let id = secure::random_token_hex(12).map_err(|e| e.to_string())?;
            let stage = root.join(format!(".chathub-update-{id}"));
            fs::create_dir(&stage).map_err(|_| "Không thể ghi vào thư mục ChatHub.")?;
            self.stage = Some(stage);
        }
        let shell = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let child = Command::new(shell)
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-Command",
                include_str!("update.ps1"),
            ])
            .current_dir(root)
            .creation_flags(0x08000000)
            .env("CH_UPDATE_ACTION", action)
            .env("CH_UPDATE_ROOT", root)
            .env("CH_UPDATE_CURRENT", VERSION)
            .env("CH_UPDATE_VERSION", &self.version)
            .env("CH_UPDATE_HASH", &self.digest)
            .env("CH_UPDATE_PID", std::process::id().to_string())
            .env("CH_UPDATE_DEV", if dev(root) { "1" } else { "0" })
            .env("CH_UPDATE_STAGE", self.stage.as_deref().unwrap_or(root))
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(if action == "restart" {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .spawn();
        let Ok(child) = child else {
            if action != "restart" {
                self.clear_stage();
            }
            return Err("Không khởi chạy được Windows PowerShell.".into());
        };
        self.status = status.into();
        if action == "restart" {
            self.stage = None; // Installer owns the verified directory after shutdown.
        } else {
            self.pending = Some((child, Instant::now(), action.to_owned()));
        }
        Ok(())
    }

    pub fn poll(&mut self) -> bool {
        let Some((child, started, action)) = &mut self.pending else {
            return false;
        };
        let timeout = if action == "check" { 35 } else { 900 };
        if matches!(child.try_wait(), Ok(None)) && started.elapsed() < Duration::from_secs(timeout)
        {
            return false;
        }
        let (mut child, _, action) = self.pending.take().unwrap();
        if !matches!(child.try_wait(), Ok(Some(_))) {
            let _ = child.kill();
        }
        let result = child.wait_with_output().ok();
        let output = result
            .as_ref()
            .and_then(|r| std::str::from_utf8(&r.stdout).ok())
            .unwrap_or("")
            .trim();
        let mut fields = output.split_whitespace();
        let version = fields.next().unwrap_or("");
        let hash = fields.next().unwrap_or("");
        let valid = version.split('.').count() == 3
            && version.split('.').all(|n| {
                (1..=6).contains(&n.len())
                    && (n == "0" || !n.starts_with('0'))
                    && n.bytes().all(|b| b.is_ascii_digit())
            });
        self.digest.clear();
        self.version.clear();
        self.status = match result.as_ref().and_then(|r| r.status.code()) {
            Some(0)
                if valid
                    && action == "check"
                    && hash.len() == 64
                    && hash.bytes().all(|c| c.is_ascii_hexdigit()) =>
            {
                self.version = version.to_owned();
                self.digest = hash.to_owned();
                format!("Có bản mới ChatHub v{version} cho Windows x64.")
            }
            Some(0) if valid && action != "check" => {
                self.version = version.to_owned();
                format!("ChatHub v{version} đã được xác minh. Sẵn sàng cài đặt.")
            }
            code => {
                self.clear_stage();
                match code {
                    Some(2) if action == "manual" => "ZIP đã chọn không mới hơn bản đang dùng.".into(),
                    Some(2) => "Không có bản mới hơn.".into(),
                    Some(4) => "ZIP không hợp lệ, thiếu tệp hoặc sai mã SHA-256.".into(),
                    Some(5) => "Đã hủy chọn tệp.".into(),
                    _ => "Không truy cập được bản phát hành. Kiểm tra mạng hoặc tải ZIP từ GitHub Releases.".into(),
                }
            }
        };
        true
    }

    fn clear_stage(&mut self) {
        if let Some(path) = self.stage.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

impl Drop for Update {
    fn drop(&mut self) {
        if let Some((mut child, _, _)) = self.pending.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.clear_stage();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cannot_install_without_verified_package() {
        let mut update = Update::default();
        for op in ["download", "restart", "other"] {
            assert!(update.start(Path::new("."), op).is_err());
        }
        assert_eq!(update.snapshot(Path::new("."))["ready"], false);
    }

    #[test]
    #[ignore = "requires network access to GitHub Releases"]
    fn check_public_release() {
        let mut update = Update::default();
        let root = std::env::current_dir().unwrap();
        update.start(&root, "check").unwrap();
        assert!(update.start(&root, "check").is_err());
        while !update.poll() {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(
            update.status == "Không có bản mới hơn." || !update.digest.is_empty(),
            "{}",
            update.status
        );
    }
}
