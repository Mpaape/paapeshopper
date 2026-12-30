//! What the program does with one Android for as long as it is paired: asks
//! the shop for work, does it, and tells how the Android is. By itself it
//! never opens an application of a store.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use shopper_domain::devices::{AppState, Need, Report, ReportReply, Stage, Turn, Work, PROTOCOL};
use shopper_domain::JobId;
use tokio::sync::Mutex;

use crate::adb::Android;
use crate::apps::App;
use crate::screen::Trouble;
use crate::shop::{Removed, Shop};
use crate::visit::{Reader, Visit};

/// What this program remembers of its Android between two calls.
#[derive(Default)]
struct Health {
    locked: bool,
    /// Applications that ended themselves; tried again when the program
    /// starts again.
    closing: Vec<String>,
}

/// One device, for as long as it is paired. Whatever fails on the way is
/// tried again: the shop may be restarting, the cable may be out.
pub async fn attend(shop: &Shop, android: &dyn Android, apps: &[App], name: &str) -> Result<()> {
    let mut health = Health::default();
    let mut wait = 2;
    let mut quiet = false;
    loop {
        let turn = state(android, apps, &mut health).await;
        match shop.turn(&turn).await {
            Ok(reply) => {
                if quiet || wait > 2 {
                    tracing::info!(aparelho = %name, "ligado à loja");
                }
                (wait, quiet) = (2, false);
                if let Some(work) = reply.work {
                    perform(shop, android, apps, work, &mut health, name).await;
                } else if turn.need == Some(Need::Unplugged) {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
            Err(error) if error.is::<Removed>() => return Err(error),
            Err(error) => {
                if !quiet {
                    tracing::warn!(aparelho = %name, "{error:#}; tento de novo");
                }
                quiet = true;
                tokio::time::sleep(Duration::from_secs(wait)).await;
                wait = (wait * 2).min(60);
            }
        }
    }
}

async fn state(android: &dyn Android, apps: &[App], health: &mut Health) -> Turn {
    let installed = match android.applications().await {
        Ok(Ok(installed)) => installed,
        _ => {
            return Turn {
                protocol: PROTOCOL,
                need: Some(Need::Unplugged),
                apps: Vec::new(),
            }
        }
    };
    if health.locked {
        health.locked = android.locked().await.unwrap_or(true);
    }
    Turn {
        protocol: PROTOCOL,
        need: health.locked.then_some(Need::Locked),
        apps: apps
            .iter()
            .map(|app| AppState {
                app: app.id.clone(),
                name: app.name.clone(),
                proven: app.proven,
                need: if !installed.contains(&app.package) {
                    Some(Need::AppMissing)
                } else if health.closing.contains(&app.package) {
                    Some(Need::AppCloses)
                } else {
                    None
                },
            })
            .collect(),
    }
}

/// Tells the shop what is read, and that the device is still there between
/// one screen and the next.
struct ToShop {
    shop: Shop,
    work: JobId,
    stopped: AtomicBool,
    /// One report at a time, in the order they were read.
    turn: Mutex<()>,
}

#[async_trait]
impl Reader for ToShop {
    async fn tell(&self, report: Report) -> Result<ReportReply> {
        let _turn = self.turn.lock().await;
        let mut tries = 0;
        let reply = loop {
            match self.shop.report(&self.work, &report).await {
                Ok(reply) => break reply,
                Err(error) if tries == 3 || error.is::<Removed>() => return Err(error),
                Err(_) => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_secs(2 * tries)).await;
                }
            }
        };
        if !reply.go_on || self.stopped.load(Ordering::Relaxed) {
            self.stopped.store(true, Ordering::Relaxed);
            return Ok(ReportReply {
                go_on: false,
                ..reply
            });
        }
        Ok(reply)
    }
}

async fn perform(
    shop: &Shop,
    android: &dyn Android,
    apps: &[App],
    work: Work,
    health: &mut Health,
    name: &str,
) {
    let Some(app) = apps.iter().find(|app| app.id == work.app) else {
        return;
    };
    // The words are the person's own: they do not go to the log.
    tracing::info!(aparelho = %name, aplicativo = %app.name, "trabalho recebido");
    let reader = ToShop {
        shop: shop.clone(),
        work: work.id,
        stopped: AtomicBool::new(false),
        turn: Mutex::new(()),
    };
    let visit = Visit {
        android,
        app,
        reader: &reader,
    };
    let still_here = async {
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            let _ = reader.tell(Report::default()).await;
        }
    };
    let outcome = tokio::select! {
        outcome = visit.run(&work.task) => outcome,
        () = still_here => return,
    };
    let need = match outcome {
        Ok(()) => {
            tracing::info!(aparelho = %name, "trabalho terminado");
            return;
        }
        Err(Trouble::Stop) => {
            tracing::info!(aparelho = %name, "a loja não precisa mais deste trabalho");
            return;
        }
        Err(Trouble::Need(need)) => need,
        Err(Trouble::Failed(error)) => {
            // Without a word, the shop gives the work to another device.
            tracing::warn!(aparelho = %name, "{error:#}");
            return;
        }
    };
    tracing::warn!(aparelho = %name, "{}", need.words(&app.name));
    match need {
        Need::Locked => health.locked = true,
        Need::AppCloses => health.closing.push(app.package.clone()),
        _ => {}
    }
    let _ = reader
        .tell(Report {
            stage: Stage::Done,
            problem: Some(need),
            ..Report::default()
        })
        .await;
}
