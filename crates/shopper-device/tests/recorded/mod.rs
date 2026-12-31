//! An Android that plays recorded screens, for the tests of the program and of
//! the whole shop. It counts what is done to it.

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use image::DynamicImage;
use shopper_device::adb::Android;
use shopper_device::screen::Screen;
use shopper_domain::devices::Need;

pub fn recorded(name: &str) -> String {
    let path = format!(
        "{}/../shopper-device/tests/telas/{name}.xml",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(path).unwrap()
}

/// An Android that has these screens, one below the other.
pub struct Recorded {
    pub opened: Mutex<Vec<String>>,
    pub done: Mutex<Vec<String>>,
    /// Shown after the search opens, before the list.
    pub before: Mutex<Vec<String>>,
    pub list: Vec<String>,
    pub at: Mutex<usize>,
    /// The page of an offer and what opens over it.
    pub over: Mutex<usize>,
    pub locked: bool,
    /// How many times it says that it has no network yet.
    pub offline: Mutex<usize>,
    /// How many of the next swipes do nothing.
    pub lost: Mutex<usize>,
}

impl Recorded {
    pub fn new(before: &[&str], list: &[&str]) -> Self {
        Self {
            opened: Mutex::default(),
            done: Mutex::default(),
            before: Mutex::new(before.iter().rev().map(ToString::to_string).collect()),
            list: list.iter().map(|name| recorded(name)).collect(),
            at: Mutex::new(0),
            over: Mutex::new(0),
            locked: false,
            offline: Mutex::new(0),
            lost: Mutex::new(0),
        }
    }

    fn did(&self, what: impl Into<String>) {
        self.done.lock().unwrap().push(what.into());
    }
}

#[async_trait]
impl Android for Recorded {
    async fn applications(&self) -> anyhow::Result<Result<Vec<String>, Need>> {
        Ok(Ok(vec!["com.mercadolibre".into()]))
    }
    async fn wake(&self) -> anyhow::Result<bool> {
        Ok(self.locked)
    }
    async fn locked(&self) -> anyhow::Result<bool> {
        Ok(self.locked)
    }
    async fn online(&self) -> anyhow::Result<bool> {
        let mut offline = self.offline.lock().unwrap();
        let online = *offline == 0;
        *offline = offline.saturating_sub(1);
        Ok(online)
    }
    async fn open(&self, address: &str, _: &str) -> anyhow::Result<()> {
        self.opened.lock().unwrap().push(address.to_owned());
        *self.at.lock().unwrap() = 0;
        Ok(())
    }
    async fn process(&self, _: &str) -> anyhow::Result<Option<String>> {
        Ok(Some("1".into()))
    }
    async fn screen(&self) -> anyhow::Result<Option<Screen>> {
        let mut before = self.before.lock().unwrap();
        // The last one stays when there is no list to come.
        let shown = if self.list.is_empty() && before.len() == 1 {
            before[0].clone()
        } else if let Some(shown) = before.pop() {
            shown
        } else {
            match *self.over.lock().unwrap() {
                0 => self.list[*self.at.lock().unwrap()].clone(),
                1 => recorded("oferta"),
                2 => recorded("compartilhar"),
                _ => recorded("endereco"),
            }
        };
        Ok(Screen::parse(&shown))
    }
    async fn shot(&self) -> anyhow::Result<DynamicImage> {
        let mut shot = image::RgbImage::new(1080, 2400);
        for (x, y, pixel) in shot.enumerate_pixels_mut() {
            *pixel = image::Rgb([(x / 5) as u8, (y / 10) as u8, 90]);
        }
        Ok(shot.into())
    }
    async fn tap(&self, (x, y): (i32, i32)) -> anyhow::Result<()> {
        self.did(format!("tap {x} {y}"));
        *self.over.lock().unwrap() += 1;
        Ok(())
    }
    async fn swipe_up(&self, _: i32, from: i32, to: i32) -> anyhow::Result<()> {
        assert!(from > to && from < 2187, "inside the list");
        let mut lost = self.lost.lock().unwrap();
        if *lost > 0 {
            *lost -= 1;
            return Ok(());
        }
        let mut at = self.at.lock().unwrap();
        *at = (*at + 1).min(self.list.len() - 1);
        Ok(())
    }
    async fn back(&self) -> anyhow::Result<()> {
        self.did("back");
        let mut over = self.over.lock().unwrap();
        // The two sheets close together.
        *over = if *over > 1 { 1 } else { 0 };
        Ok(())
    }
    async fn pause(&self, _: Duration) {}
}
