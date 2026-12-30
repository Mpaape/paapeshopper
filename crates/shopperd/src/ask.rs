//! `source ask`: puts one real question to every store, one or a few requests
//! each, and says which of them no longer answer the way they did when their
//! record was written. For a person to run; nothing here runs by itself.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use shopper_domain::search::SortOrder;
use shopper_domain::source::{
    AuthKind, OperationName, ReadContext, SourceAdapter, SourceQuery, SourceRegistry,
};
use shopper_domain::{ListingDraft, SourceError, ValidatedUrl};
use shopper_extract::load_manifest_str;
use shopper_sources::{
    FetchRequest, FetchResponse, Fetcher, HttpFetcher, ManifestAdapter, Registry,
};

/// Words no store sells anything by.
const NONSENSE: &str = "zzqxjvkwy";

pub struct AskOptions {
    pub sources: PathBuf,
    pub only: Vec<String>,
    /// What each store answered before.
    pub record: PathBuf,
    /// Writes what was seen now over the record.
    pub write: bool,
    /// Also asks a word nobody sells, the page of the first listing, its link
    /// and its picture.
    pub full: bool,
    pub at_once: usize,
    /// Keeps the answers themselves in this directory.
    pub keep: Option<PathBuf>,
}

/// What one store answered. Counts are of the listings of the first page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub asked: String,
    /// `answers`, or the code of what went wrong.
    pub state: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub listings: usize,
    #[serde(default)]
    pub with_price: usize,
    #[serde(default)]
    pub with_previous_price: usize,
    #[serde(default)]
    pub with_installments: usize,
    #[serde(default)]
    pub with_picture: usize,
    #[serde(default)]
    pub with_seller: usize,
    #[serde(default)]
    pub with_code: usize,
    #[serde(default)]
    pub available: usize,
    /// How it says it has nothing: `recognized`, `other listings` or a code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty: Option<String>,
    /// Reading one listing by itself: `same price`, `other price` or a code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    #[serde(default)]
    pub seen_on: String,
}

pub type Record = BTreeMap<String, Answer>;

/// What a person should look at, told by comparing two answers of one store.
pub fn changes(before: &Answer, now: &Answer) -> Vec<String> {
    let mut found = Vec::new();
    if before.state != now.state {
        found.push(format!("was \"{}\", now \"{}\"", before.state, now.state));
    }
    if now.state == ANSWERS {
        for (what, was, is) in [
            ("listings", before.listings, now.listings),
            ("prices", before.with_price, now.with_price),
            ("pictures", before.with_picture, now.with_picture),
            (
                "instalments",
                before.with_installments,
                now.with_installments,
            ),
            ("sellers", before.with_seller, now.with_seller),
            ("product codes", before.with_code, now.with_code),
        ] {
            // A count changes every day; losing nearly all of it is a page
            // that is read wrong.
            if was >= 3 && is * 5 < was {
                found.push(format!("{what}: {was} before, {is} now"));
            }
        }
    }
    for (what, was, is) in [
        ("nothing found", &before.empty, &now.empty),
        ("one listing", &before.detail, &now.detail),
        ("link", &before.link, &now.link),
        ("picture", &before.picture, &now.picture),
    ] {
        if let (Some(was), Some(is)) = (was, is) {
            let price = |text: &str| text.ends_with("price");
            if was != is && !(price(was) && price(is)) {
                found.push(format!("{what}: was \"{was}\", now \"{is}\""));
            }
        }
    }
    found
}

const ANSWERS: &str = "answers";

fn code(error: &SourceError) -> String {
    error.code.as_str().to_owned()
}

fn question(text: &str) -> SourceQuery {
    SourceQuery {
        text: text.to_owned(),
        page: 1,
        min_price: None,
        max_price: None,
        condition: None,
        category: None,
        location: None,
        order: SortOrder::Relevance,
        limit: 25,
    }
}

fn context() -> ReadContext {
    ReadContext::public(time::OffsetDateTime::now_utc(), "source ask")
}

async fn ask_one(
    adapter: &dyn SourceAdapter,
    word: &str,
    fetcher: &HttpFetcher,
    full: bool,
) -> Answer {
    let mut answer = Answer {
        asked: word.to_owned(),
        seen_on: time::OffsetDateTime::now_utc().date().to_string(),
        ..Default::default()
    };
    let page = match adapter.search(&context(), &question(word)).await {
        Ok(page) => page,
        Err(error) => {
            answer.state = code(&error);
            answer.message = error.message;
            return answer;
        }
    };
    answer.state = ANSWERS.to_owned();
    let count = |has: fn(&ListingDraft) -> bool| page.listings.iter().filter(|l| has(l)).count();
    answer.listings = page.listings.len();
    answer.with_price = count(|l| l.price.is_some());
    answer.with_previous_price = count(|l| l.previous_price.is_some());
    answer.with_installments = count(|l| l.installments.is_some());
    answer.with_picture = count(|l| l.image_url.is_some());
    answer.with_seller = count(|l| l.seller.is_some());
    answer.with_code = count(|l| l.gtin.is_some());
    answer.available = count(|l| l.availability == shopper_domain::Availability::Available);
    let Some(first) = page
        .listings
        .iter()
        .find(|l| l.price.is_some())
        .or(page.listings.first())
    else {
        answer.message = "nothing for a word it should sell".into();
        return answer;
    };
    answer.message = first.title.clone();
    if !full {
        return answer;
    }
    answer.empty = Some(
        match adapter.search(&context(), &question(NONSENSE)).await {
            Ok(page) if page.valid_empty => "recognized".into(),
            Ok(_) => "other listings".into(),
            Err(error) => code(&error),
        },
    );
    if adapter.descriptor().supports(OperationName::GetListing) {
        let detail = adapter.get_listing(&context(), &first.native_id).await;
        answer.detail = Some(match detail {
            Ok(detail) if detail.price == first.price => "same price".into(),
            Ok(_) => "other price".into(),
            Err(error) => code(&error),
        });
    }
    answer.link = Some(opens(fetcher, &first.url, "text/html").await);
    if let Some(picture) = &first.image_url {
        answer.picture = Some(opens(fetcher, picture, "image/").await);
    }
    answer
}

async fn opens(fetcher: &HttpFetcher, url: &ValidatedUrl, kind: &str) -> String {
    match fetcher.opens(url).await {
        Ok((200, found)) if found.as_deref().is_some_and(|f| f.starts_with(kind)) => "opens".into(),
        Ok((200, found)) => format!("opens as {}", found.unwrap_or_default()),
        Ok((status, _)) => status.to_string(),
        Err(error) => code(&error),
    }
}

/// Keeps every answer in a file, for whoever writes a reader or its tests.
struct Keeping {
    inner: Arc<HttpFetcher>,
    dir: PathBuf,
    next: AtomicU32,
}

#[async_trait]
impl Fetcher for Keeping {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, SourceError> {
        let host = request.url.host().unwrap_or_default();
        let response = self.inner.fetch(request).await?;
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let file = self.dir.join(format!("{host}-{n:03}.txt"));
        if let Err(error) = std::fs::write(&file, &response.body) {
            eprintln!("could not keep {}: {error}", file.display());
        }
        Ok(response)
    }
}

/// Asks the stores and prints what each one answered. Returns how many no
/// longer answer the way their record says.
pub async fn ask(options: &AskOptions) -> Result<usize> {
    let http = Arc::new(HttpFetcher::new().map_err(|e| anyhow!(e.message))?);
    let fetcher: Arc<dyn Fetcher> = match &options.keep {
        Some(dir) => {
            std::fs::create_dir_all(dir)?;
            Arc::new(Keeping {
                inner: http.clone(),
                dir: dir.clone(),
                next: AtomicU32::new(1),
            })
        }
        None => http.clone(),
    };
    let mut registry = Registry::new();
    registry
        .load_dir(&options.sources, fetcher, false)
        .map_err(|e| anyhow!(e.message))?;
    let mut record: Record = match std::fs::read_to_string(&options.record) {
        Ok(text) => serde_json::from_str(&text)
            .with_context(|| format!("{} is not a record", options.record.display()))?,
        // An installation has the program and the manifests, not the catalogue.
        Err(_) => serde_json::from_str(include_str!("../../../catalog/answers.json"))?,
    };
    let words = words(&options.sources)?;
    let stores: Vec<_> = registry
        .descriptors()
        .into_iter()
        .filter(|d| options.only.is_empty() || options.only.iter().any(|id| id == d.id.as_str()))
        .filter(|d| {
            d.policy.access_basis.permits_collection()
                && d.operation(OperationName::Search)
                    .is_some_and(|op| op.auth == AuthKind::None)
        })
        .filter_map(|d| Some((d.id.to_string(), registry.adapter(&d.id)?)))
        .collect();
    let mut answers = stream::iter(stores)
        .map(|(id, adapter)| {
            let word = words.get(&id).cloned().unwrap_or_else(|| "notebook".into());
            let http = http.clone();
            async move {
                let answer = ask_one(adapter.as_ref(), &word, &http, options.full).await;
                (id, answer)
            }
        })
        .buffer_unordered(options.at_once.clamp(1, 8));
    let (mut asked, mut changed) = (0, Vec::new());
    while let Some((id, answer)) = answers.next().await {
        asked += 1;
        println!("{}", line(&id, &answer));
        match record.get(&id) {
            Some(before) => {
                let differences = changes(before, &answer);
                if !differences.is_empty() {
                    changed.push((id.clone(), differences));
                }
            }
            None => changed.push((id.clone(), vec!["has no record yet".into()])),
        }
        record.insert(id, answer);
    }
    println!();
    if changed.is_empty() {
        println!("{asked} stores asked, all of them answer as before.");
    } else {
        println!("{asked} stores asked, {} changed:", changed.len());
        changed.sort();
        for (id, differences) in &changed {
            println!("  {id}: {}", differences.join("; "));
        }
    }
    if options.write {
        let text = serde_json::to_string_pretty(&record)? + "\n";
        std::fs::write(&options.record, text)?;
        println!("Record written to {}.", options.record.display());
    }
    Ok(changed.len())
}

fn line(id: &str, answer: &Answer) -> String {
    let mut line = format!("{id:<24} {:<22}", answer.state);
    if answer.state == ANSWERS {
        line += &format!(
            " {} listings: {} prices, {} before, {} instalments, {} pictures, {} sellers, {} codes, {} available",
            answer.listings,
            answer.with_price,
            answer.with_previous_price,
            answer.with_installments,
            answer.with_picture,
            answer.with_seller,
            answer.with_code,
            answer.available
        );
        for (what, seen) in [
            ("empty", &answer.empty),
            ("one", &answer.detail),
            ("link", &answer.link),
            ("picture", &answer.picture),
        ] {
            if let Some(seen) = seen {
                line += &format!(" | {what}: {seen}");
            }
        }
    }
    let message: String = answer.message.chars().take(70).collect();
    line + " | " + &message
}

/// The word each manifest says its store sells.
fn words(dir: &Path) -> Result<BTreeMap<String, String>> {
    let mut words = BTreeMap::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "yaml") {
            let source = load_manifest_str(&std::fs::read_to_string(&path)?)
                .map_err(|e| anyhow!("{}: {e}", path.display()))?;
            if let Some(word) = source.ask {
                words.insert(source.descriptor.id.to_string(), word);
            }
        }
    }
    Ok(words)
}

/// Answers every address with one file.
struct OneFile(String);

#[async_trait]
impl Fetcher for OneFile {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, SourceError> {
        Ok(FetchResponse {
            status: 200,
            body: self.0.clone(),
            content_type: None,
            final_url: request.url,
        })
    }
}

/// Reads a kept answer with a manifest, without the network.
pub async fn read(
    manifest: &Path,
    file: &Path,
    word: &str,
    listing: Option<&str>,
) -> Result<String> {
    let source = load_manifest_str(&std::fs::read_to_string(manifest)?)
        .map_err(|e| anyhow!("{}: {e}", manifest.display()))?;
    let body = String::from_utf8_lossy(&std::fs::read(file)?).into_owned();
    let adapter = ManifestAdapter::new(source, Arc::new(OneFile(body)));
    let seen = match listing {
        Some(id) => adapter
            .get_listing(&context(), id)
            .await
            .map(|listing| serde_json::to_string_pretty(&listing)),
        None => adapter
            .search(&context(), &question(word))
            .await
            .map(|page| serde_json::to_string_pretty(&page)),
    };
    Ok(seen.map_err(|e| anyhow!("{}: {}", e.code.as_str(), e.message))??)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(listings: usize, with_price: usize) -> Answer {
        Answer {
            state: ANSWERS.into(),
            listings,
            with_price,
            ..Default::default()
        }
    }

    #[test]
    fn a_store_changed_when_it_refuses_or_a_field_is_gone_and_not_when_counts_move() {
        let before = answer(20, 20);
        assert!(changes(&before, &answer(9, 7)).is_empty());
        assert_eq!(changes(&before, &answer(20, 0)).len(), 1);
        let refused = Answer {
            state: "policy_blocked".into(),
            ..Default::default()
        };
        assert_eq!(changes(&before, &refused).len(), 1);
        assert_eq!(changes(&refused, &refused), Vec::<String>::new());
        let (mut one, mut other) = (before.clone(), before.clone());
        one.detail = Some("same price".into());
        other.detail = Some("other price".into());
        assert!(changes(&one, &other).is_empty());
        other.detail = Some("selector_drift".into());
        assert_eq!(changes(&one, &other).len(), 1);
    }
}
