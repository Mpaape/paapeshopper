//! Compares what the reader says of recorded screens with their pictures: each
//! amount beside the piece of the picture where it stands. No device takes
//! part.

use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use image::codecs::jpeg::JpegEncoder;
use image::DynamicImage;
use maud::{html, DOCTYPE};
use shopper_domain::devices::ReadOffer;
use shopper_domain::Money;

use crate::apps::App;
use crate::list::{visible_area, Followed, List};
use crate::picture::in_text;
use crate::screen::{Rect, Screen};

/// An offer as read, and the piece of a picture that shows its price.
pub struct Seen {
    pub offer: ReadOffer,
    /// JPEG. `None` when no screen shows the whole price.
    pub cut: Option<Vec<u8>>,
}

/// How much of the card is shown around the price: the price before stands
/// over it, the instalments under it.
const AROUND: i32 = 70;

/// Reads the screens of one list, in the order of their names. Each is a tree
/// (`.xml`) and a picture (`.png`) with the same name.
pub fn read_folder(app: &App, folder: &Path) -> Result<Vec<Seen>> {
    let mut trees: Vec<PathBuf> = std::fs::read_dir(folder)
        .with_context(|| format!("não pude ler {}", folder.display()))?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|kind| kind == "xml"))
        .collect();
    trees.sort();
    ensure!(!trees.is_empty(), "nenhuma tela em {}", folder.display());
    let mut list = List::default();
    // Where the list was on each screen, what of it could be seen, and the picture.
    let mut shots: Vec<(i32, Rect, DynamicImage)> = Vec::new();
    let mut told = Vec::new();
    for path in trees {
        let screen = Screen::parse(&std::fs::read_to_string(&path)?)
            .with_context(|| format!("{} não é uma tela inteira", path.display()))?;
        let area = visible_area(app, &screen)
            .with_context(|| format!("{} não mostra uma lista", path.display()))?;
        let ended = list.add(app, &screen) == Followed::Still;
        shots.push((list.down(), area, image::open(path.with_extension("png"))?));
        for one in list.whole(app, ended) {
            let place = one.price.map(|price| Rect {
                left: one.column.0,
                right: one.column.1,
                ..price.moved(list.down())
            });
            told.push((one.offer, place));
        }
    }
    told.into_iter()
        .map(|(offer, place)| {
            let cut = place
                .and_then(|place| {
                    shots.iter().find_map(|(down, area, shot)| {
                        let here = place.moved(-down);
                        let whole = here.top > area.top && here.bottom < area.bottom;
                        whole.then(|| piece(shot, here, *area))
                    })
                })
                .transpose()?;
            Ok(Seen { offer, cut })
        })
        .collect()
}

fn piece(shot: &DynamicImage, price: Rect, area: Rect) -> Result<Vec<u8>> {
    let top = (price.top - AROUND).max(area.top);
    let bottom = (price.bottom + AROUND).min(area.bottom);
    let side = |n: i32| u32::try_from(n).context("a place outside the picture");
    let cut = shot.crop_imm(
        side(price.left)?,
        side(top)?,
        side(price.width())?,
        side(bottom - top)?,
    );
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 80).encode_image(&cut.to_rgb8())?;
    Ok(jpeg)
}

/// One page with everything in it, to be read by a person.
pub fn sheet(app: &str, seen: &[Seen]) -> String {
    let money = |amount: Option<&Money>| {
        amount.map_or_else(|| "—".to_owned(), |amount| amount.format_localized("pt-BR"))
    };
    html! {
        (DOCTYPE)
        html lang="pt-BR" {
            head {
                meta charset="utf-8";
                title { (app) ": preços conferidos" }
                style { "body{font:15px system-ui;margin:16px}main{display:grid;grid-template-columns:1fr 1fr;gap:12px}div{display:flex;gap:12px;border:1px solid #bbb;padding:6px}img{width:300px;height:auto;align-self:start}p{margin:0 0 4px}b{font-size:20px}" }
            }
            body {
                h1 { (app) ": " (seen.len()) " anúncios" }
                main {
                    @for one in seen {
                        div {
                            @match &one.cut {
                                Some(jpeg) => { img alt="" src=(format!("data:image/jpeg;base64,{}", in_text(jpeg))); }
                                None => { p { "Preço fora das fotos" } }
                            }
                            section {
                                p { (one.offer.title.chars().take(60).collect::<String>()) }
                                p { b { (money(one.offer.price.as_ref())) } " " (one.offer.price_note.as_deref().unwrap_or_default()) }
                                p { "Antes: " (money(one.offer.before.as_ref())) }
                                p {
                                    "Parcelas: "
                                    @match &one.offer.installments {
                                        Some(plan) => { (plan.count) "x de " (money(Some(&plan.amount))) }
                                        None => { "—" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    .into_string()
}
