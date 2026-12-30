//! The Android at the other end of `adb`, by a cable or an emulator.

use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use image::DynamicImage;
use shopper_domain::devices::Need;
use tokio::process::Command;

use crate::screen::Screen;

/// What the program does with an Android. Nothing else is ever done to it:
/// there is no way here to type, install, or run a command.
#[async_trait]
pub trait Android: Send + Sync {
    /// The names of the applications of the person, or what is in the way.
    async fn applications(&self) -> Result<Result<Vec<String>, Need>>;
    /// Lights the screen; tells whether it is still locked.
    async fn wake(&self) -> Result<bool>;
    async fn locked(&self) -> Result<bool>;
    async fn open(&self, address: &str, package: &str) -> Result<()>;
    /// Which process the application has now: another one means that it fell.
    async fn process(&self, package: &str) -> Result<Option<String>>;
    /// `None` when the screen cannot be read at this moment.
    async fn screen(&self) -> Result<Option<Screen>>;
    async fn shot(&self) -> Result<DynamicImage>;
    async fn tap(&self, at: (i32, i32)) -> Result<()>;
    async fn swipe_up(&self, x: i32, from: i32, to: i32) -> Result<()>;
    async fn back(&self) -> Result<()>;
    async fn pause(&self, time: Duration);
}

pub struct Adb {
    program: String,
    serial: String,
}

/// A value that goes into a command of the device, and can only be a value.
fn plain<'a>(text: &'a str, also: &[u8]) -> Result<&'a str> {
    if text.is_empty()
        || !text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || also.contains(&b))
    {
        bail!("refused a value with unexpected characters");
    }
    Ok(text)
}

impl Adb {
    pub fn new(program: &str, serial: &str) -> Result<Self> {
        plain(serial, b".:_-")?;
        Ok(Self {
            program: program.to_owned(),
            serial: serial.to_owned(),
        })
    }

    async fn run(&self, args: &[&str], limit: u64) -> Result<Vec<u8>> {
        let mut command = Command::new(&self.program);
        command
            .args(["-s", &self.serial])
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // no window of its own
        let done = tokio::time::timeout(Duration::from_secs(limit), command.output())
            .await
            .context("the Android did not answer in time")?
            .context("could not start adb; tell where it is with --adb")?;
        if !done.status.success() {
            bail!(
                "adb: {}",
                String::from_utf8_lossy(&done.stderr)
                    .trim()
                    .chars()
                    .take(160)
                    .collect::<String>()
            );
        }
        Ok(done.stdout)
    }

    /// The tree of the screen as `uiautomator` writes it.
    pub async fn tree(&self) -> Result<Option<String>> {
        // It waits for the screen to be quiet, and gives up on one that never is.
        let answer = self
            .run(&["exec-out", "uiautomator dump /dev/tty"], 30)
            .await;
        Ok(answer
            .ok()
            .map(|answer| String::from_utf8_lossy(&answer).into_owned()))
    }

    async fn shell(&self, command: &str) -> Result<String> {
        let answer = self.run(&["shell", command], 30).await?;
        Ok(String::from_utf8_lossy(&answer).into_owned())
    }
}

#[async_trait]
impl Android for Adb {
    async fn applications(&self) -> Result<Result<Vec<String>, Need>> {
        let up = self.shell("getprop sys.boot_completed").await;
        if !up.is_ok_and(|up| up.trim() == "1") {
            return Ok(Err(Need::Unplugged));
        }
        let list = self.shell("pm list packages").await?;
        Ok(Ok(list
            .lines()
            .filter_map(|line| line.trim().strip_prefix("package:"))
            .map(str::to_owned)
            .collect()))
    }

    async fn wake(&self) -> Result<bool> {
        let power = self.shell("dumpsys power | grep mWakefulness=").await;
        if !power.is_ok_and(|power| power.contains("Awake")) {
            self.shell("input keyevent KEYCODE_WAKEUP").await?;
            self.pause(Duration::from_millis(800)).await;
        }
        if self.locked().await? {
            // Opens a lock without a secret; one with a secret stays.
            self.shell("wm dismiss-keyguard").await?;
            self.pause(Duration::from_millis(1200)).await;
        }
        self.locked().await
    }

    async fn locked(&self) -> Result<bool> {
        let window = self
            .shell("dumpsys window | grep -E 'isKeyguardShowing=|mDreamingLockscreen=' || true")
            .await?;
        Ok(
            window.contains("isKeyguardShowing=true")
                || window.contains("mDreamingLockscreen=true"),
        )
    }

    async fn open(&self, address: &str, package: &str) -> Result<()> {
        let address = plain(address, b":/.%-_?=&")?;
        let package = plain(package, b"._")?;
        self.shell(&format!(
            "am start -a android.intent.action.VIEW -d '{address}' -p {package}"
        ))
        .await?;
        Ok(())
    }

    async fn process(&self, package: &str) -> Result<Option<String>> {
        let package = plain(package, b"._")?;
        let answer = self.shell(&format!("pidof {package} || true")).await?;
        Ok(answer.split_whitespace().next().map(str::to_owned))
    }

    async fn screen(&self) -> Result<Option<Screen>> {
        Ok(self.tree().await?.and_then(|tree| Screen::parse(&tree)))
    }

    async fn shot(&self) -> Result<DynamicImage> {
        let png = self.run(&["exec-out", "screencap -p"], 30).await?;
        image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .context("the Android did not give a picture")
    }

    async fn tap(&self, (x, y): (i32, i32)) -> Result<()> {
        self.shell(&format!("input tap {x} {y}")).await?;
        Ok(())
    }

    async fn swipe_up(&self, x: i32, from: i32, to: i32) -> Result<()> {
        self.shell(&format!("input swipe {x} {from} {x} {to} 700"))
            .await?;
        Ok(())
    }

    async fn back(&self) -> Result<()> {
        self.shell("input keyevent KEYCODE_BACK").await?;
        Ok(())
    }

    async fn pause(&self, time: Duration) {
        tokio::time::sleep(time).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_cannot_become_a_command() {
        assert!(Adb::new("adb", "emulator-5554").is_ok());
        assert!(Adb::new("adb", "192.0.2.10:5555").is_ok());
        for hostile in ["", "a b", "x;reboot", "$(id)", "a'b"] {
            assert!(Adb::new("adb", hostile).is_err());
        }
        assert!(plain("https://store.example.org/a?b=%20c", b":/.%-_?=&").is_ok());
        assert!(plain("https://store.example.org/a'; reboot", b":/.%-_?=&").is_err());
    }
}
