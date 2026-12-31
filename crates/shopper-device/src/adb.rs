//! The Android at the other end of `adb`, by a cable or an emulator.

use std::path::PathBuf;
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
    /// Whether the Android has a network at this moment.
    async fn online(&self) -> Result<bool>;
    /// Opens an address anew, whatever the application had open.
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
        bail!("valor recusado: tem caracteres inesperados");
    }
    Ok(text)
}

/// Only an Android that says it has no network is without one.
fn has_network(said: &str) -> bool {
    !said
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Active default network:"))
        .any(|network| network.trim() == "none")
}

/// Where `adb` is: on the path of the system, or where the tools of Android
/// are usually installed.
pub fn find_adb() -> String {
    let name = format!("adb{}", std::env::consts::EXE_SUFFIX);
    let folder =
        |variable: &str, rest: &str| Some(PathBuf::from(std::env::var_os(variable)?).join(rest));
    let mut places: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    places.extend(
        [
            folder("ANDROID_HOME", "platform-tools"),
            folder("LOCALAPPDATA", "Android/Sdk/platform-tools"),
            folder("HOME", "Android/Sdk/platform-tools"),
        ]
        .into_iter()
        .flatten(),
    );
    places
        .into_iter()
        .map(|place| place.join(&name))
        .find(|place| place.is_file())
        .map_or(name, |place| place.to_string_lossy().into_owned())
}

/// Name and state of each Android, as `adb devices` lists them.
fn joined(list: &str) -> Vec<(&str, &str)> {
    list.lines()
        .skip_while(|line| !line.starts_with("List of devices"))
        .skip(1)
        .filter_map(|line| line.split_once('\t'))
        .map(|(name, state)| (name.trim(), state.trim()))
        .collect()
}

/// The Android to pair, before a code is spent on it: the one asked for, or
/// the only one there is.
fn choose(list: &str, asked: Option<&str>) -> Result<String> {
    let all = joined(list);
    let names = || {
        all.iter()
            .map(|(name, _)| *name)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (name, state) = match asked {
        Some(asked) => *all
            .iter()
            .find(|(name, _)| *name == asked)
            .with_context(|| match all.is_empty() {
                true => format!("o adb não vê {asked}, nem outro Android; confira o cabo e a depuração USB"),
                false => format!("o adb não vê {asked}; ele vê: {}", names()),
            })?,
        None => match all.as_slice() {
            [] => bail!("o adb não vê nenhum Android; ligue o cabo e a depuração USB, ou inicie o Android virtual"),
            [only] => *only,
            _ => bail!("há mais de um Android; escolha um com --serial: {}", names()),
        },
    };
    match state {
        "device" => Ok(name.to_owned()),
        "unauthorized" => bail!("{name} ainda não aceita este computador; toque em Permitir na tela dele e marque Sempre permitir"),
        state if state.starts_with("no permissions") => {
            bail!("este usuário não tem acesso ao USB de {name}; veja a parte do Linux no guia")
        }
        other => bail!("{name} não está pronto ({other}); espere ele ligar e tente de novo"),
    }
}

/// Asks `adb` which Android to pair.
pub async fn android_to_pair(program: &str, asked: Option<&str>) -> Result<String> {
    let mut command = Command::new(program);
    command.arg("devices").stdin(Stdio::null());
    let done = tokio::time::timeout(Duration::from_secs(30), command.output())
        .await
        .context("o adb não respondeu a tempo")?
        .context("não encontrei o adb; instale-o ou diga onde está com --adb")?;
    choose(&String::from_utf8_lossy(&done.stdout), asked)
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
            .context("o Android não respondeu a tempo")?
            .context("não encontrei o adb; instale-o ou diga onde está com --adb")?;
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

    async fn online(&self) -> Result<bool> {
        let network = self
            .shell("dumpsys connectivity | grep 'Active default network:' || true")
            .await?;
        Ok(has_network(&network))
    }

    async fn open(&self, address: &str, package: &str) -> Result<()> {
        let address = plain(address, b":/.%-_?=&")?;
        let package = plain(package, b"._")?;
        // The address an application was started with, asked for again, only
        // brings it to the front as it was: with the error of a network that
        // was out, or with the list where it was left. With a name of its own
        // it is another request, as another search is. Android 9 and older
        // have no such name.
        let name = std::time::UNIX_EPOCH.elapsed()?.as_millis();
        self.shell(&format!(
            "[ \"$(getprop ro.build.version.sdk)\" -ge 29 ] && name='-i {name}'; \
             am start $name -a android.intent.action.VIEW -d '{address}' -p {package}"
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
            .context("o Android não entregou a foto da tela")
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

    #[test]
    fn only_a_network_said_to_be_none_is_missing() {
        assert!(!has_network("Active default network: none\r\n"));
        assert!(has_network("Active default network: 100\n"));
        assert!(has_network(""), "another Android may not say it");
    }

    #[test]
    fn the_android_is_chosen_before_a_code_is_spent() {
        let list = |lines: &str| {
            format!("* daemon started successfully\r\nList of devices attached\r\n{lines}\r\n")
        };
        let one = list("R5CT0000000\tdevice\r\n");
        assert_eq!(choose(&one, None).unwrap(), "R5CT0000000");
        assert_eq!(choose(&one, Some("R5CT0000000")).unwrap(), "R5CT0000000");
        let two = list("R5CT0000000\tdevice\r\nemulator-5554\toffline\r\n");
        assert_eq!(choose(&two, Some("R5CT0000000")).unwrap(), "R5CT0000000");
        for (list, asked, says) in [
            (list(""), None, "nenhum Android"),
            (list(""), Some("x"), "cabo"),
            (one, Some("R5CT"), "ele vê: R5CT0000000"),
            (two.clone(), None, "mais de um"),
            (two, Some("emulator-5554"), "não está pronto"),
            (list("R5\tunauthorized"), None, "Sempre permitir"),
            (
                list("R5\tno permissions (missing udev rules?); see [http://x]"),
                None,
                "Linux",
            ),
        ] {
            let error = choose(&list, asked).unwrap_err().to_string();
            assert!(error.contains(says), "{error}");
        }
    }
}
