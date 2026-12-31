//! `paapeshopper-aparelho`: the program beside the Android devices.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use shopper_device::adb::{android_to_pair, find_adb, Adb, Android};
use shopper_device::apps::{shipped, App};
use shopper_device::config::{default_path, Config, PairedDevice};
use shopper_device::proof::{read_folder, sheet};
use shopper_device::screen::Screen;
use shopper_device::shop::{address, Shop};
use shopper_device::work::attend;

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
    /// Programa adb; sem isto, é procurado onde costuma estar
    #[arg(long, global = true, env = "ADB")]
    adb: Option<String>,
    /// Escreve o andamento neste arquivo, e não na tela
    #[arg(long, global = true)]
    registro: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Pareia um Android com a loja, com o código de Lojas, Aparelhos
    Parear {
        /// Endereço da loja, começando com https
        #[arg(long)]
        loja: String,
        #[arg(long)]
        codigo: String,
        /// Nome do Android em `adb devices`, quando há mais de um
        #[arg(long)]
        serial: Option<String>,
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
    /// Lê telas já guardadas, sem nenhum aparelho, e escreve uma página com
    /// cada preço lido ao lado do recorte da foto
    Conferir {
        #[arg(long, default_value = "mercado-livre")]
        aplicativo: String,
        /// Pasta com os pares guardados por `tela --pasta`, em ordem de nome
        #[arg(long)]
        telas: PathBuf,
        /// Página HTML a escrever
        #[arg(long)]
        saida: PathBuf,
    },
    /// Mostra os nomes do que está na tela agora, sem tocar em nada, para
    /// descrever outro aplicativo
    Tela {
        #[arg(long)]
        serial: String,
        /// Guarda também a árvore e a foto aqui. Podem ter nome e endereço:
        /// apague depois de conferir
        #[arg(long)]
        pasta: Option<PathBuf>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let log = tracing_subscriber::fmt().with_env_filter(
        tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| "paapeshopper_aparelho=info,shopper_device=info".into()),
    );
    match &cli.registro {
        Some(file) => {
            let file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(file)
                .with_context(|| format!("não pude escrever em {}", file.display()))?;
            log.with_ansi(false).with_writer(Mutex::new(file)).init();
        }
        None => log.with_writer(std::io::stderr).init(),
    }
    let in_file = cli.registro.is_some();
    let outcome = run(cli).await;
    if let (true, Err(error)) = (in_file, &outcome) {
        // Started by the system, it has no terminal to say why it ended.
        tracing::error!("{error:#}");
    }
    outcome
}

async fn run(cli: Cli) -> Result<()> {
    let adb = cli.adb.clone().unwrap_or_else(find_adb);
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
            // Whatever is missing here is told before the code is spent.
            let serial = android_to_pair(&adb, serial.as_deref()).await?;
            Adb::new(&adb, &serial)?;
            let shop = Shop::new(&loja, "", certificate(certificado.as_ref())?.as_deref())?;
            let paired = shop.pair(&codigo, &nome).await?;
            config.put(PairedDevice {
                device_id: paired.device_id,
                name: nome.clone(),
                serial,
                shop: address(&loja)?,
                token: paired.token,
                certificate: certificado.map(std::path::absolute).transpose()?,
            });
            config.save(&path)?;
            println!("{nome} está pareado. Agora inicie com: paapeshopper-aparelho rodar");
            println!("Depois, na página da loja, em Lojas, Aparelhos, leia os termos de cada loja e decida.");
            Ok(())
        }
        Command::Rodar => serve(&adb, Config::load(&path)?).await,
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
        Command::Conferir {
            aplicativo,
            telas,
            saida,
        } => {
            let apps = shipped()?;
            let app = apps
                .iter()
                .find(|app| app.id.as_str() == aplicativo)
                .context("aplicativo desconhecido; veja `listar`")?;
            let seen = read_folder(app, &telas)?;
            std::fs::write(&saida, sheet(&app.name, &seen))?;
            let priced = seen.iter().filter(|one| one.offer.price.is_some());
            println!(
                "{} anúncios inteiros, {} com preço, {} com recorte",
                seen.len(),
                priced.count(),
                seen.iter().filter(|one| one.cut.is_some()).count()
            );
            Ok(())
        }
        Command::Tela { serial, pasta } => {
            let android = Adb::new(&adb, &serial)?;
            let tree = android
                .tree()
                .await?
                .context("a tela não pôde ser lida agora")?;
            if let Some(folder) = &pasta {
                std::fs::create_dir_all(folder)?;
                let number = std::fs::read_dir(folder)?.count() / 2;
                let name = |kind: &str| folder.join(format!("tela-{number:02}.{kind}"));
                android.shot().await?.save(name("png"))?;
                std::fs::write(name("xml"), &tree)?;
            }
            let screen = Screen::parse(&tree).context("a tela não pôde ser lida agora")?;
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
            if let Err(error) = open(&adb, device, &apps).await {
                tracing::error!(aparelho = %name, "{error:#}");
            }
        });
    }
    tokio::select! {
        () = async { while tasks.join_next().await.is_some() {} } => bail!("nenhum aparelho pareado continua ativo"),
        _ = tokio::signal::ctrl_c() => Ok(()),
    }
}

async fn open(adb: &str, device: PairedDevice, apps: &[App]) -> Result<()> {
    let extra = certificate(device.certificate.as_ref())?;
    let shop = Shop::new(&device.shop, &device.token, extra.as_deref())?;
    let android = Adb::new(adb, &device.serial)?;
    attend(&shop, &android, apps, &device.name).await
}
