//! Joins the screens of a list into one long page. A card cut by the edge of
//! one screen is completed by the next, and an offer is told only once it was
//! seen from its first line to its last.

use std::collections::HashMap;

use shopper_domain::devices::ReadOffer;
use shopper_domain::{Installments, Money, PriceKind};

use crate::amount::amount;
use crate::apps::{App, Pattern, Where};
use crate::screen::{Node, Rect, Screen};

/// Two edges closer than this are the same edge.
const SLACK: i32 = 4;
/// A screen rounds each edge by itself, so one scroll may measure 998 by one
/// line and 999 by the next.
const ROUNDING: i32 = 2;

/// How a screen follows the one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Followed {
    First,
    Moved(i32),
    /// Nothing moved: the list ended.
    Still,
    /// Nothing in common: what was cut stays unread.
    Lost,
}

/// A card in the measure of the whole list, not of one screen.
#[derive(Debug, Clone)]
struct Card {
    rect: Rect,
    top_seen: bool,
    bottom_seen: bool,
    nodes: Vec<Node>,
    told: bool,
    pictured: bool,
}

impl Card {
    /// The same place of the list.
    fn meets(&self, other: &Self) -> bool {
        (self.rect.left - other.rect.left).abs() <= SLACK
            && (self.rect.right - other.rect.right).abs() <= SLACK
            && self.rect.top < other.rect.bottom - SLACK
            && other.rect.top < self.rect.bottom - SLACK
    }
}

/// An offer and where its price stands on the screen just read, so that it
/// can be compared with a picture.
#[derive(Debug, Clone, PartialEq)]
pub struct Told {
    pub offer: ReadOffer,
    pub price: Option<Rect>,
    /// The left and right edges of its card.
    pub column: (i32, i32),
}

#[derive(Debug, Default)]
pub struct List {
    /// How far down the list the top of the present screen is.
    down: i32,
    /// What the screen before had, by content and column.
    marks: Vec<Mark>,
    cards: Vec<Card>,
    started: bool,
    visible: (i32, i32),
}

/// One line or picture of a card that is whole on the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Mark {
    content: String,
    left: i32,
    right: i32,
    height: i32,
    top: i32,
}

impl Mark {
    fn is_like(&self, other: &Self) -> bool {
        self.content == other.content
            && (self.left - other.left).abs() <= ROUNDING
            && (self.right - other.right).abs() <= ROUNDING
            && (self.height - other.height).abs() <= ROUNDING
    }
}

fn marks(app: &App, screen: &Screen, area: Rect) -> Vec<Mark> {
    app.cards(screen)
        .into_iter()
        .flat_map(|card| screen.inside(card))
        .filter(|node| node.rect.top > area.top && node.rect.bottom < area.bottom)
        // An empty box says nothing: every card has the same ones.
        .filter(|node| {
            let told = !node.text.is_empty() || !node.described.is_empty();
            told || app.parts.picture.iter().any(|way| way.matches(node))
        })
        .map(|node| Mark {
            content: format!("{}|{}|{}", node.id, node.text, node.described),
            left: node.rect.left,
            right: node.rect.right,
            height: node.rect.height(),
            top: node.rect.top,
        })
        .collect()
}

/// How far the list moved between two screens. Rows of cards have one height
/// and the same labels, so a wrong distance also matches many of them: only
/// what each screen has once is heard, a long line such as a title more than
/// a short one, and one short line alone is not believed.
fn moved(before: &[Mark], now: &[Mark]) -> Option<i32> {
    fn only<'m>(marks: &'m [Mark], mark: &Mark) -> Option<&'m Mark> {
        let mut like = marks.iter().filter(|other| other.is_like(mark));
        like.next().filter(|_| like.next().is_none())
    }
    let mut votes: HashMap<i32, usize> = HashMap::new();
    for new in now {
        if let (Some(old), Some(_)) = (only(before, new), only(now, new)) {
            let weight = if new.content.chars().count() > 24 {
                3
            } else {
                1
            };
            *votes.entry(old.top - new.top).or_default() += weight;
        }
    }
    let near = |at: i32| -> usize {
        let close = votes.iter().filter(|(to, _)| (**to - at).abs() <= ROUNDING);
        close.map(|(_, weight)| *weight).sum()
    };
    let best = *votes
        .keys()
        .max_by_key(|at| (near(**at), votes[*at], **at))?;
    let weight = near(best);
    let ahead = votes
        .keys()
        .all(|other| (other - best).abs() <= 2 * ROUNDING || near(*other) < weight);
    (ahead && weight >= 2).then_some(best)
}

fn first<'n>(ways: &[Where], nodes: &[&'n Node]) -> Option<(&'n Node, Vec<String>)> {
    ways.iter().find_map(|way| {
        nodes
            .iter()
            .find_map(|node| way.parts(node).map(|parts| (*node, parts)))
    })
}

fn key(at: usize) -> u32 {
    u32::try_from(at).unwrap_or(u32::MAX)
}

fn stated(ways: &[Where], nodes: &[&Node]) -> Option<String> {
    first(ways, nodes)?.1.into_iter().next()
}

fn money(ways: &[Where], nodes: &[&Node]) -> Option<Money> {
    amount(&stated(ways, nodes)?)
}

/// What a whole card says. `None` without a title: it is not an offer.
fn read(app: &App, key: u32, nodes: &[Node]) -> Option<(ReadOffer, Option<Rect>)> {
    let parts = &app.parts;
    let mut all: Vec<&Node> = nodes.iter().collect();
    all.sort_by_key(|node| (node.rect.top, node.rect.left));
    let end = first(&parts.until, &all).map_or(i32::MAX, |(node, _)| node.rect.top);
    // Below that line the card tells of another way to buy, with another price.
    let mine: Vec<&Node> = all.into_iter().filter(|node| node.rect.top < end).collect();
    let title = stated(&parts.title, &mine)?;
    let price_node = first(&parts.price, &mine);
    let price = price_node
        .as_ref()
        .and_then(|(_, found)| amount(found.first()?));
    let price_rect = price_node.map(|(node, _)| node.rect);
    let note = stated(&parts.price_note, &mine);
    let noted = |kind: &Option<Pattern>| {
        note.as_deref()
            .is_some_and(|note| kind.as_ref().is_some_and(|kind| kind.is_in(note)))
    };
    // The price before stands over the price or beside it, never under it.
    let over: Vec<&Node> = mine
        .iter()
        .copied()
        .filter(|node| price_rect.is_some_and(|p| node.rect.top < p.bottom))
        .collect();
    let before = money(&parts.before, &over).filter(|before| {
        price.as_ref().is_some_and(|price| {
            before.currency() == price.currency() && before.minor_units() > price.minor_units()
        })
    });
    let plan = first(&parts.installments, &mine);
    let installments = plan.as_ref().and_then(|(_, found)| {
        Some(Installments {
            count: found
                .first()?
                .parse()
                .ok()
                .filter(|n| (2..=120).contains(n))?,
            amount: amount(found.get(1)?)?,
        })
    });
    let mut delivery: Vec<String> = Vec::new();
    for node in &mine {
        if let Some(said) = parts.delivery.iter().find_map(|way| way.value(node)) {
            if !delivery.contains(&said) {
                delivery.push(said);
            }
        }
    }
    let any = |ways: &[Where]| first(ways, &mine).is_some();
    let offer = ReadOffer {
        key,
        search_url: app.search_url(&short(&title)),
        price_kind: match &price {
            None => PriceKind::Unknown,
            Some(_) if noted(&parts.coupon) => PriceKind::Coupon,
            Some(_) if noted(&parts.pix) => PriceKind::Pix,
            // The least one pays, in the one way the note tells.
            Some(_) if note.is_some() => PriceKind::From,
            Some(_) => PriceKind::Fixed,
        },
        price_note: note,
        before,
        plan: plan
            .filter(|_| installments.is_some())
            .map(|(node, _)| node.text.clone())
            .filter(|text| !text.is_empty()),
        installments,
        other_price: money(&parts.other_price, &mine),
        rating: stated(&parts.rating, &mine),
        sold: stated(&parts.sold, &mine),
        official_store: stated(&parts.official_store, &mine),
        free_delivery: any(&parts.free_delivery),
        delivery: (!delivery.is_empty()).then(|| delivery.join(" · ")),
        sponsored: any(&parts.sponsored),
        picture: None,
        price,
        title,
    };
    Some((offer, price_rect))
}

/// The first words of a title: a whole one is longer than a search takes.
pub fn short(title: &str) -> String {
    let mut words = String::new();
    for word in title.split_whitespace() {
        if words.chars().count() + word.chars().count() > 80 {
            break;
        }
        if !words.is_empty() {
            words.push(' ');
        }
        words.push_str(word);
    }
    words
}

/// The part of the screen where the list can be seen and touched.
pub fn visible_area(app: &App, screen: &Screen) -> Option<Rect> {
    let mut area = app.list.find(screen)?.rect;
    for node in &screen.nodes {
        if app.covers.iter().any(|cover| cover.matches(node)) && node.rect.top > area.top {
            area.bottom = area.bottom.min(node.rect.top);
        }
    }
    Some(area)
}

impl List {
    /// Takes in the next screen of the same list.
    pub fn add(&mut self, app: &App, screen: &Screen) -> Followed {
        let Some(area) = app.list.find(screen).map(|node| node.rect) else {
            return Followed::Lost;
        };
        let now = marks(app, screen, area);
        let followed = if self.started {
            match moved(&self.marks, &now) {
                Some(moved) if moved.abs() <= ROUNDING => Followed::Still,
                Some(moved) => Followed::Moved(moved),
                None => Followed::Lost,
            }
        } else {
            Followed::First
        };
        let pieces = |down: i32, first: bool| -> Vec<Card> {
            app.cards(screen)
                .into_iter()
                .map(|at| {
                    let rect = screen.nodes[at].rect;
                    Card {
                        // At the start of the list nothing is above the first card.
                        top_seen: rect.top > area.top || first,
                        bottom_seen: rect.bottom < area.bottom,
                        rect: rect.moved(down),
                        nodes: screen
                            .inside(at)
                            .iter()
                            .map(|node| {
                                let mut node = node.clone();
                                node.rect = node.rect.moved(down);
                                node
                            })
                            .collect(),
                        told: false,
                        pictured: false,
                    }
                })
                .collect()
        };
        let down = match followed {
            Followed::Moved(moved) => self.down + moved,
            _ => self.down,
        };
        let mut fresh = pieces(down, followed == Followed::First);
        let mut followed = followed;
        if fresh.iter().any(|piece| self.contradicts(piece)) {
            followed = Followed::Lost;
        }
        if followed == Followed::Lost {
            // Never whole, never told: their place in the list is kept,
            // because it is the name the shop knows the others by.
            for card in &mut self.cards {
                card.told = true;
                card.pictured = true;
            }
            // Far from everything read so far.
            self.down += 100_000;
            fresh = pieces(self.down, false);
        } else {
            self.down = down;
        }
        self.started = true;
        self.marks = now;
        let seen = visible_area(app, screen).unwrap_or(area);
        self.visible = (seen.top + self.down, seen.bottom + self.down);
        for piece in fresh {
            self.join(piece);
        }
        followed
    }

    /// Two different lines in one place: the distance was wrong, and to join
    /// them would give the title of one offer the price of another.
    fn contradicts(&self, piece: &Card) -> bool {
        self.cards
            .iter()
            .filter(|card| card.meets(piece))
            .any(|card| {
                card.nodes.iter().any(|held| {
                    piece.nodes.iter().any(|node| {
                        // Lines one after the other may touch a little, and the
                        // distance has its rounding: of a line cut to a thread
                        // by the edge of the screen, that may be the half.
                        let shared = held.rect.bottom.min(node.rect.bottom)
                            - held.rect.top.max(node.rect.top);
                        let least = held.rect.height().min(node.rect.height());
                        let same_place = held.rect.left == node.rect.left
                            && held.class == node.class
                            // Of a line cut to a thread nothing can be said.
                            && least > 2 * SLACK
                            && (shared - SLACK) * 2 > least;
                        let lines = !held.text.is_empty() && !node.text.is_empty();
                        same_place && lines && held.text != node.text
                    })
                })
            })
    }

    fn join(&mut self, piece: Card) {
        let same = self.cards.iter_mut().find(|card| card.meets(&piece));
        let Some(card) = same else {
            self.cards.push(piece);
            return;
        };
        card.rect.top = card.rect.top.min(piece.rect.top);
        card.rect.bottom = card.rect.bottom.max(piece.rect.bottom);
        card.top_seen |= piece.top_seen;
        card.bottom_seen |= piece.bottom_seen;
        for node in piece.nodes {
            let known = card.nodes.iter_mut().find(|held| {
                held.text == node.text
                    && held.described == node.described
                    && held.id == node.id
                    && (held.rect.left - node.rect.left).abs() <= SLACK
                    && held.rect.top <= node.rect.bottom
                    && node.rect.top <= held.rect.bottom
            });
            match known {
                // The same line, cut on one of the two screens.
                Some(held) => {
                    held.rect.top = held.rect.top.min(node.rect.top);
                    held.rect.bottom = held.rect.bottom.max(node.rect.bottom);
                }
                None => card.nodes.push(node),
            }
        }
    }

    /// The offers that became whole. At the end of the list there is nothing
    /// below the last cards, so they are whole as they are.
    pub fn whole(&mut self, app: &App, ended: bool) -> Vec<Told> {
        let mut told = Vec::new();
        for at in 0..self.cards.len() {
            let card = &self.cards[at];
            if card.told || !card.top_seen || !(card.bottom_seen || ended) {
                continue;
            }
            let read = read(app, key(at), &card.nodes);
            self.cards[at].told = true;
            if let Some((offer, price)) = read {
                let rect = self.cards[at].rect;
                told.push(Told {
                    offer,
                    column: (rect.left, rect.right),
                    price: price.map(|rect| rect.moved(-self.down)),
                });
            }
        }
        told
    }

    /// How far down the list the present screen is.
    pub fn down(&self) -> i32 {
        self.down
    }

    /// The pictures the present screen shows whole, of cards that have none
    /// yet. A card may be whole only when its picture has already gone by, so
    /// this does not wait for the card.
    pub fn pictures(&self, app: &App) -> Vec<(u32, Rect)> {
        let (top, bottom) = self.visible;
        let whole = |rect: Rect| rect.top > top && rect.bottom < bottom && rect.height() > 40;
        self.cards
            .iter()
            .enumerate()
            .filter(|(_, card)| !card.pictured)
            .filter_map(|(at, card)| {
                let node = card
                    .nodes
                    .iter()
                    .find(|node| app.parts.picture.iter().any(|way| way.matches(node)))?;
                whole(node.rect).then(|| (key(at), node.rect.moved(-self.down)))
            })
            .collect()
    }

    /// The picture of this card was cut.
    pub fn pictured(&mut self, key: u32) {
        if let Some(card) = self.cards.get_mut(key as usize) {
            card.pictured = true;
        }
    }
}

/// The offers a screen shows, with the place to touch to open each. Only those whose title can be touched.
pub fn touchable(app: &App, screen: &Screen) -> Vec<(ReadOffer, (i32, i32))> {
    let Some(area) = visible_area(app, screen) else {
        return Vec::new();
    };
    app.cards(screen)
        .into_iter()
        .filter_map(|at| {
            let nodes = screen.inside(at);
            let (offer, _) = read(app, 0, nodes)?;
            let title = nodes
                .iter()
                .find(|node| app.parts.title.iter().any(|way| way.matches(node)))?;
            let inside = title.rect.top > area.top && title.rect.bottom < area.bottom;
            inside.then(|| (offer, title.rect.center()))
        })
        .collect()
}
