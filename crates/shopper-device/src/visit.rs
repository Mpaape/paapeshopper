//! One piece of work on the device: open the search, read screen after
//! screen, then the links of the first offers.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use shopper_domain::devices::{Need, ReadLink, ReadOffer, Report, ReportReply, Stage, Task};
use shopper_domain::normalize::matching_key;
use shopper_domain::Money;

use crate::adb::Android;
use crate::apps::{bare, App, LinkWay};
use crate::list::{short, touchable, visible_area, Followed, List};
use crate::picture::{cut, has_content, in_text};
use crate::screen::{Screen, Trouble};

const SCREENS: usize = 7;
const OFFERS: usize = 40;
/// Reading a list never takes the device for longer than this.
const LIST_TIME: Duration = Duration::from_secs(80);
/// How many times a screen is read while the results do not come.
const WAITS: usize = 10;
/// How many times an Android without a network is asked again: one that has just
/// started, or a Wi-Fi that fell, takes a while.
const NETWORK_WAITS: usize = 20;
/// So many offers and no price in any: the application writes them in another
/// way now.
const NO_PRICE: usize = 4;

/// Where what is read goes: the shop, or the terminal of who tries it.
#[async_trait]
pub trait Reader: Send + Sync {
    async fn tell(&self, report: Report) -> anyhow::Result<ReportReply>;
}

pub struct Visit<'a> {
    pub android: &'a dyn Android,
    pub app: &'a App,
    pub reader: &'a dyn Reader,
}

type Outcome<T> = Result<T, Trouble>;

/// An offer whose link is still to be read.
struct Wanted {
    key: u32,
    title: String,
    price: Option<Money>,
    store: Option<String>,
}

impl Wanted {
    /// Two sellers may use one title and one price.
    fn is(&self, offer: &ReadOffer) -> bool {
        self.title == offer.title && self.price == offer.price && self.store == offer.official_store
    }
}

impl Visit<'_> {
    pub async fn run(&self, task: &Task) -> Outcome<()> {
        if self.android.wake().await? {
            return Err(Trouble::Need(Need::Locked));
        }
        self.network().await?;
        match task {
            Task::Search { words, links } => self.search(words, usize::from(*links)).await,
            Task::Link {
                title,
                price,
                store,
            } => {
                let wanted = vec![Wanted {
                    key: 0,
                    title: title.clone(),
                    price: price.clone(),
                    store: store.clone(),
                }];
                self.links(&short(title), wanted).await?;
                self.tell(Report {
                    stage: Stage::Done,
                    ..Report::default()
                })
                .await
                .map(|_| ())
            }
        }
    }

    /// An application opened without a network shows an error of its own, which
    /// would be taken for a screen not known and stop the store.
    async fn network(&self) -> Outcome<()> {
        for _ in 0..NETWORK_WAITS {
            if self.android.online().await? {
                return Ok(());
            }
            self.android.pause(Duration::from_millis(1500)).await;
        }
        Err(anyhow::anyhow!("o Android está sem rede; confira o Wi-Fi dele").into())
    }

    async fn tell(&self, report: Report) -> Outcome<Vec<u32>> {
        let stage = report.stage;
        let reply = self.reader.tell(report).await?;
        if !reply.go_on && stage != Stage::Done {
            return Err(Trouble::Stop);
        }
        Ok(reply.known)
    }

    /// What on this screen needs a person. The cards are left out, and so is
    /// what was `asked`, the words of the search or the title of the offer,
    /// which the application repeats: both may have any word.
    fn need(&self, screen: &Screen, asked: &str) -> Option<Need> {
        let signals = &self.app.signals;
        let mut in_cards = HashSet::new();
        for card in self.app.cards(screen) {
            in_cards.extend(card..=card + screen.inside(card).len());
        }
        let asked = bare(asked);
        let said = |ways: &[crate::apps::Where]| {
            screen
                .nodes
                .iter()
                .enumerate()
                .filter(|(at, node)| !in_cards.contains(at) && bare(&node.text) != asked)
                .any(|(_, node)| ways.iter().any(|way| way.matches(node)))
        };
        if said(&signals.challenge) {
            Some(Need::Challenge)
        } else if said(&signals.signed_out) {
            Some(Need::SignedOut)
        } else {
            None
        }
    }

    /// Opens the search and waits for its results. `None` when the
    /// application says that there are none.
    async fn results(&self, words: &str) -> Outcome<Option<Screen>> {
        let app = self.app;
        self.android
            .open(&app.search_url(words), &app.package)
            .await?;
        self.android.pause(Duration::from_millis(1000)).await;
        let process = self.android.process(&app.package).await?;
        // To read a tree takes seconds, to look takes less: the tree of a page
        // still empty, or of the list before it, is not worth reading.
        let mut emptied = false;
        for look in 0..12 {
            let content = has_content(&self.android.shot().await?);
            if content && (emptied || look >= 3) {
                break;
            }
            emptied |= !content;
            self.android.pause(Duration::from_millis(200)).await;
        }
        let mut foreign = false;
        for turn in 0..WAITS {
            let Some(screen) = self.android.screen().await? else {
                tracing::debug!(turn, "the screen could not be read");
                self.android.pause(Duration::from_millis(1500)).await;
                continue;
            };
            if let Some(need) = self.need(&screen, words) {
                return Err(Trouble::Need(need));
            }
            // A list below other words is of the search before.
            if app.is_about(&screen, words) == Some(true) {
                if !app.cards(&screen).is_empty() {
                    return Ok(Some(screen));
                }
                let empty = screen
                    .nodes
                    .iter()
                    .any(|node| app.signals.empty.iter().any(|way| way.matches(node)));
                if empty {
                    return Ok(None);
                }
            }
            foreign = !screen.is_of(&app.package);
            tracing::debug!(turn, foreign, "no results yet");
            self.android.pause(Duration::from_millis(800)).await;
        }
        let now = self.android.process(&app.package).await?;
        Err(Trouble::Need(
            if foreign || now.is_none() || now != process {
                Need::AppCloses
            } else {
                Need::UnknownScreen
            },
        ))
    }

    async fn search(&self, words: &str, links: usize) -> Outcome<()> {
        let app = self.app;
        let started = Instant::now();
        let Some(mut screen) = self.results(words).await? else {
            self.tell(Report {
                stage: Stage::Listed,
                empty: true,
                ..Report::default()
            })
            .await?;
            return self.done().await;
        };
        let mut list = List::default();
        let mut pictures: HashMap<u32, String> = HashMap::new();
        let mut wanted: Vec<Wanted> = Vec::new();
        let (mut offers, mut priced) = (0, 0);
        for number in 0..SCREENS {
            let mut followed = list.add(app, &screen);
            if followed == Followed::Still {
                // A touch may be lost, and then the cards cut by the edge are
                // not whole: a list ends when it stands still twice.
                if let Some(again) = self.next_screen(&screen, words).await? {
                    screen = again;
                    followed = list.add(app, &screen);
                }
            }
            let ended = followed == Followed::Still;
            tracing::debug!(number, ?followed, at = ?started.elapsed(), "screen read");
            // What the first screen has is told before its pictures are cut.
            let first = number == 0;
            if !first {
                let shot = self.android.shot().await?;
                self.cut_pictures(&mut list, &shot, &mut pictures);
            }
            let mut told = list.whole(app, ended);
            for one in &mut told {
                one.offer.picture = pictures.remove(&one.offer.key);
            }
            offers += told.len();
            priced += told.iter().filter(|one| one.offer.price.is_some()).count();
            if !told.is_empty() {
                let known = self
                    .tell(Report {
                        offers: told.iter().map(|one| one.offer.clone()).collect(),
                        ..Report::default()
                    })
                    .await?;
                wanted.extend(
                    told.iter()
                        .filter(|one| !known.contains(&one.offer.key))
                        .map(|one| Wanted {
                            key: one.offer.key,
                            title: one.offer.title.clone(),
                            price: one.offer.price.clone(),
                            store: one.offer.official_store.clone(),
                        }),
                );
            }
            if first {
                let offers = told.iter().map(|one| one.offer.clone()).collect();
                self.late_pictures(&mut list, offers, &mut pictures).await?;
            }
            if ended || offers >= OFFERS || number + 1 == SCREENS || started.elapsed() > LIST_TIME {
                break;
            }
            match self.next_screen(&screen, words).await? {
                Some(next) => screen = next,
                None => break,
            }
        }
        if offers >= NO_PRICE && priced == 0 {
            return Err(Trouble::Need(Need::UnknownScreen));
        }
        self.tell(Report {
            stage: Stage::Listed,
            ..Report::default()
        })
        .await?;
        wanted.truncate(links);
        if !wanted.is_empty() {
            self.links(words, wanted).await?;
        }
        self.done().await
    }

    async fn done(&self) -> Outcome<()> {
        self.tell(Report {
            stage: Stage::Done,
            ..Report::default()
        })
        .await?;
        Ok(())
    }

    fn cut_pictures(
        &self,
        list: &mut List,
        shot: &image::DynamicImage,
        pictures: &mut HashMap<u32, String>,
    ) {
        for (key, rect) in list.pictures(self.app) {
            if let Some(jpeg) = cut(shot, rect) {
                pictures.insert(key, in_text(&jpeg));
                list.pictured(key);
            }
        }
    }

    /// The pictures of the offers already told. The ones that have not come
    /// to the screen yet get a second look.
    async fn late_pictures(
        &self,
        list: &mut List,
        offers: Vec<ReadOffer>,
        pictures: &mut HashMap<u32, String>,
    ) -> Outcome<()> {
        let mut shot = self.android.shot().await?;
        self.cut_pictures(list, &shot, pictures);
        if !list.pictures(self.app).is_empty() {
            self.android.pause(Duration::from_millis(900)).await;
            shot = self.android.shot().await?;
            self.cut_pictures(list, &shot, pictures);
        }
        let offers: Vec<ReadOffer> = offers
            .into_iter()
            .filter_map(|mut offer| {
                offer.picture = Some(pictures.remove(&offer.key)?);
                Some(offer)
            })
            .collect();
        if !offers.is_empty() {
            self.tell(Report {
                offers,
                ..Report::default()
            })
            .await?;
        }
        Ok(())
    }

    /// Scrolls less than one screen, so that the two have something in common.
    /// Somebody may have taken the device meanwhile: a list below other words,
    /// or no list at all, is not the rest of this one.
    async fn next_screen(&self, screen: &Screen, words: &str) -> Outcome<Option<Screen>> {
        let Some(area) = visible_area(self.app, screen) else {
            return Ok(None);
        };
        let from = area.bottom - area.height() / 8;
        let to = (from - area.height() * 60 / 100).max(area.top + 20);
        self.android
            .swipe_up((area.left + area.right) / 2, from, to)
            .await?;
        self.android.pause(Duration::from_millis(900)).await;
        let mut strange = false;
        for _ in 0..3 {
            if let Some(next) = self.android.screen().await? {
                if let Some(need) = self.need(&next, words) {
                    return Err(Trouble::Need(need));
                }
                strange = self.app.list.find(&next).is_none()
                    || self.app.is_about(&next, words) == Some(false);
                if !strange && !self.app.cards(&next).is_empty() {
                    return Ok(Some(next));
                }
            }
            self.android.pause(Duration::from_millis(1200)).await;
        }
        if strange {
            return Err(Trouble::Need(Need::UnknownScreen));
        }
        // An Android that went away is not the end of a list.
        self.android.process(&self.app.package).await?;
        Ok(None)
    }

    // ---- links ---------------------------------------------------------------

    /// Finds each offer again by its title and price, and reads its link.
    async fn links(&self, words: &str, mut wanted: Vec<Wanted>) -> Outcome<()> {
        let Some(way) = &self.app.link else {
            return Ok(());
        };
        let Some(mut screen) = self.results(words).await? else {
            return Ok(());
        };
        for _ in 0..SCREENS {
            loop {
                let found = touchable(self.app, &screen)
                    .into_iter()
                    .find_map(|(offer, at)| {
                        let one = wanted.iter().position(|one| one.is(&offer))?;
                        Some((one, at))
                    });
                let Some((one, at)) = found else { break };
                // Tried once, whatever comes of it.
                let one = wanted.swap_remove(one);
                let address = self.link_of(way, &one.title, at).await?;
                self.tell(Report {
                    stage: Stage::Reading,
                    links: address
                        .into_iter()
                        .map(|url| ReadLink { key: one.key, url })
                        .collect(),
                    ..Report::default()
                })
                .await?;
                match self.return_to_list(way).await? {
                    Some(list) => screen = list,
                    None => return Ok(()),
                }
            }
            if wanted.is_empty() {
                break;
            }
            match self.next_screen(&screen, words).await? {
                Some(next) => screen = next,
                None => break,
            }
        }
        Ok(())
    }

    /// Opens an offer and reads the address the application would share.
    /// Every touch is on a node just seen on the screen, and only when the
    /// screen is the expected one.
    async fn link_of(&self, way: &LinkWay, title: &str, at: (i32, i32)) -> Outcome<Option<String>> {
        self.android.tap(at).await?;
        let mut screen = None;
        for _ in 0..5 {
            self.android.pause(Duration::from_millis(1500)).await;
            let Some(page) = self.android.screen().await? else {
                continue;
            };
            if let Some(need) = self.need(&page, title) {
                return Err(Trouble::Need(need));
            }
            if let Some(node) = way.page.find(&page) {
                let shown = matching_key(if node.described.is_empty() {
                    &node.text
                } else {
                    &node.described
                });
                let asked = matching_key(title);
                if !(shown.starts_with(&asked) || asked.starts_with(&shown)) || shown.is_empty() {
                    return Ok(None);
                }
                screen = Some(page);
                break;
            }
        }
        let Some(mut screen) = screen else {
            return Ok(None);
        };
        for step in &way.steps {
            if step.with.find(&screen).is_none() {
                return Ok(None);
            }
            let Some(node) = step.tap.find(&screen) else {
                return Ok(None);
            };
            self.android.tap(node.rect.center()).await?;
            self.android.pause(Duration::from_millis(1500)).await;
            match self.android.screen().await? {
                Some(next) => screen = next,
                None => return Ok(None),
            }
        }
        Ok(way
            .address
            .find(&screen)
            .and_then(|node| way.address.value(node)))
    }

    async fn return_to_list(&self, way: &LinkWay) -> Outcome<Option<Screen>> {
        for _ in 0..5 {
            self.android.back().await?;
            self.android.pause(Duration::from_millis(1000)).await;
            if let Some(screen) = self.android.screen().await? {
                // The page of an offer has cards of other offers too.
                if self.app.list.find(&screen).is_some()
                    && way.page.find(&screen).is_none()
                    && !self.app.cards(&screen).is_empty()
                {
                    return Ok(Some(screen));
                }
            }
        }
        Ok(None)
    }
}
