//! `paapeshopper-aparelho`: the program beside the Android devices.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use clap::{Parser, Subcommand};
use shopper_device::adb::{Adb, Android};
use shopper_device::apps::{shipped, App};
use shopper_device::config::{default_path, Config, PairedDevice};
use shopper_device::screen::Trouble;
use shopper_device::shop::{address, Removed, Shop};
use shopper_device::visit::{Reader, Visit};
use shopper_domain::devices::{
    AppState, Need, Report, ReportReply, Stage, Task, Turn, Work, PROTOCOL,
};
use shopper_domain::JobId;
use tokio::sync::Mutex;

#[derive(Parser)]
#[command(
    name = "paapeshopper-aparelho",
    version,
    about = "Liga aparelhos Android deste computador à sua loja PaapeShopper"
)]
struct Cli {
    /// Arquivo com os aparelhos pareados
    #[arg(long, global = true, env = "PAAPESHOPPER_APARELHOS")]
    configuracao: Option<PathBuf>,
    /// Programa adb
    #[arg(long, global = true, env = "ADB", default_value = "adb")]
    adb: String,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Pareia um Android com a loja, com o código de Lojas, Aparelhos
    Parear {
        /// Endereço da loja, como https://shopper.example.org
        #[arg(long)]
        loja: String,
        #[arg(long)]
        codigo: String,
        /// Nome do Android em `adb devices`
        #[arg(long)]
        serial: String,
        /// Nome que aparece na loja
        #[arg(long)]
        nome: String,
        /// Certificado PEM da loja, se o sistema não o conhece
        #[arg(long)]
        certificado: Option<PathBuf>,
    },
    /// Atende a loja com todos os aparelhos pareados, até ser encerrado
    Rodar,
    /// Lista os aparelhos pareados e os aplicativos conhecidos
    Listar,
    /// Faz uma busca em um Android e mostra o que leu, sem falar com a loja
    Ler {
        #[arg(long)]
        serial: String,
        #[arg(long, default_value = "mercado-livre")]
        aplicativo: String,
        /// Quantos anúncios têm o link lido
        #[arg(long, default_value_t = 0)]
        links: u8,
        /// Pasta onde guardar a foto de cada tela, para conferir os preços
        #[arg(long)]
        provas: Option<PathBuf>,
        palavras: String,
    },
    /// Mostra os nomes do que está na tela, para descrever outro aplicativo
    Tela {
        #[arg(long)]
        serial: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "paapeshopper_aparelho=info,shopper_device=info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let path = match &cli.configuracao {
        Some(path) => path.clone(),
        None => default_path()?,
    };
    match cli.command {
        Command::Parear {
            loja,
            codigo,
            serial,
            nome,
            certificado,
        } => {
            let mut config = Config::load(&path)?;
            Adb::new(&cli.adb, &serial)?;
            let shop = Shop::new(&loja, "", certificate(certificado.as_ref())?.as_deref())?;
            let paired = shop.pair(&codigo, &nome).await?;
            config.put(PairedDevice {
                device_id: paired.device_id,
                name: nome.clone(),
                serial,
                shop: address(&loja)?,
                token: paired.token,
                certificate: certificado,
            });
            config.save(&path)?;
            println!("{nome} está pareado. Inicie com: paapeshopper-aparelho rodar");
            Ok(())
        }
        Command::Rodar => serve(&cli.adb, Config::load(&path)?).await,
        Command::Listar => {
            for device in Config::load(&path)?.devices {
                println!("{}  {}  {}", device.name, device.serial, device.shop);
            }
            for app in shipped()? {
                let state = if app.proven { "provado" } else { "em prova" };
                println!("{}  {state}", app.name);
            }
            Ok(())
        }
        Command::Ler {
            serial,
            aplicativo,
            links,
            provas,
            palavras,
        } => {
            let apps = shipped()?;
            let app = apps
                .iter()
                .find(|app| app.id.as_str() == aplicativo)
                .context("aplicativo desconhecido; veja `listar`")?;
            if let Some(folder) = &provas {
                std::fs::create_dir_all(folder)?;
            }
            let android = Adb::new(&cli.adb, &serial)?;
            let visit = Visit {
                android: &android,
                app,
                reader: &Terminal,
                proof: provas,
            };
            let task = Task::Search {
                words: palavras,
                links,
            };
            match visit.run(&task).await {
                Ok(()) | Err(Trouble::Stop) => Ok(()),
                Err(Trouble::Need(need)) => bail!("{}", need.words(&app.name)),
                Err(Trouble::Failed(error)) => Err(error),
            }
        }
        Command::Tela { serial } => {
            let screen = Adb::new(&cli.adb, &serial)?
                .screen()
                .await?
                .context("a tela não pôde ser lida agora")?;
            for node in &screen.nodes {
                if !(node.id.is_empty() && node.text.is_empty() && node.described.is_empty()) {
                    println!(
                        "{}{} id={:?} text={:?} described={:?} {:?}",
                        "  ".repeat(node.within.len()),
                        node.class,
                        node.id,
                        node.text,
                        node.described,
                        node.rect
                    );
                }
            }
            Ok(())
        }
    }
}

fn certificate(path: Option<&PathBuf>) -> Result<Option<Vec<u8>>> {
    path.map(|path| std::fs::read(path).with_context(|| format!("não pude ler {}", path.display())))
        .transpose()
}

/// Shows what is read instead of sending it. Pictures are only counted.
struct Terminal;

#[async_trait]
impl Reader for Terminal {
    async fn tell(&self, mut report: Report) -> Result<ReportReply> {
        for offer in &mut report.offers {
            offer.picture = offer
                .picture
                .take()
                .map(|text| format!("{} bytes", text.len() * 3 / 4));
        }
        println!("{}", serde_json::to_string(&report)?);
        Ok(ReportReply {
            go_on: true,
            known: Vec::new(),
        })
    }
}

// ---------------------------------------------------------------------------
// Serving the shop
// ---------------------------------------------------------------------------

async fn serve(adb: &str, config: Config) -> Result<()> {
    if config.devices.is_empty() {
        bail!("nenhum aparelho pareado; use `parear` com o código de Lojas, Aparelhos");
    }
    let apps = Arc::new(shipped()?);
    let mut tasks = tokio::task::JoinSet::new();
    for device in config.devices {
        let (adb, apps) = (adb.to_owned(), Arc::clone(&apps));
        tasks.spawn(async move {
            let name = device.name.clone();
            if let Err(error) = attend(&adb, device, &apps).await {
                tracing::error!(aparelho = %name, "{error:#}");
            }
        });
    }
    tokio::select! {
        () = async { while tasks.join_next().await.is_some() {} } => bail!("nenhum aparelho pareado continua ativo"),
        _ = tokio::signal::ctrl_c() => Ok(()),
    }
}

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
async fn attend(adb: &str, device: PairedDevice, apps: &[App]) -> Result<()> {
    let extra = certificate(device.certificate.as_ref())?;
    let shop = Shop::new(&device.shop, &device.token, extra.as_deref())?;
    let android = Adb::new(adb, &device.serial)?;
    let mut health = Health::default();
    let mut wait = 2;
    let mut quiet = false;
    loop {
        let turn = state(&android, apps, &mut health).await;
        match shop.turn(&turn).await {
            Ok(reply) => {
                if quiet || wait > 2 {
                    tracing::info!(aparelho = %device.name, "ligado à loja");
                }
                (wait, quiet) = (2, false);
                if let Some(work) = reply.work {
                    perform(&shop, &android, apps, work, &mut health, &device.name).await;
                } else if turn.need == Some(Need::Unplugged) {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
            Err(error) if error.is::<Removed>() => return Err(error),
            Err(error) => {
                if !quiet {
                    tracing::warn!(aparelho = %device.name, "{error:#}; tento de novo");
                }
                quiet = true;
                tokio::time::sleep(Duration::from_secs(wait)).await;
                wait = (wait * 2).min(60);
            }
        }
    }
}

async fn state(android: &Adb, apps: &[App], health: &mut Health) -> Turn {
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
    android: &Adb,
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
        proof: None,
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
