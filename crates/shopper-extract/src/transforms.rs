//! Whitelisted transforms of the manifest DSL. Every transform is compiled
//! and validated before activation; nothing evaluates scripts or free URLs.

use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use shopper_domain::{
    parse_installments, parse_localized, Availability, Condition, Currency, Installments, Money,
    ValidatedUrl,
};
use time::format_description::well_known::{Rfc2822, Rfc3339};
use time::macros::format_description;
use time::OffsetDateTime;
use unicode_normalization::UnicodeNormalization;

use crate::manifest::{ManifestError, Path};

pub const MAX_REGEX_LEN: usize = 200;
pub const MAX_REPLACEMENT_LEN: usize = 200;

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum RawTransform {
    Named(String),
    Object(RawTransformObject),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawTransformObject {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub pattern: Option<String>,
    #[serde(default)]
    pub replacement: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateFormat {
    Rfc3339,
    Rfc2822,
    DateOnly,
}

#[derive(Debug, Clone)]
pub enum Transform {
    Trim,
    CollapseWhitespace,
    DecodeHtml,
    /// The text of a piece of HTML, without its tags.
    HtmlText,
    Nfc,
    Nfkc,
    Lowercase,
    RegexReplace {
        regex: Regex,
        replacement: String,
    },
    StripPrefix(String),
    StripSuffix(String),
    /// The first group of the pattern; a text without it is not a value.
    RegexExtract {
        regex: Regex,
    },
    Money {
        locale: String,
        currency: Currency,
    },
    /// An amount the store writes in cents.
    MoneyMinor {
        currency: Currency,
    },
    Installments {
        locale: String,
        currency: Currency,
    },
    Date {
        format: DateFormat,
    },
    Condition,
    Availability,
    AbsoluteUrl,
}

impl Transform {
    /// A terminal transform produces a typed value; no string transform may
    /// follow it.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Money { .. }
                | Self::MoneyMinor { .. }
                | Self::Installments { .. }
                | Self::Date { .. }
                | Self::Condition
                | Self::Availability
                | Self::AbsoluteUrl
        )
    }
}

fn unsupported_locale(locale: &str) -> bool {
    !matches!(
        locale
            .trim()
            .to_ascii_lowercase()
            .replace('_', "-")
            .as_str(),
        "pt-br" | "pt" | "en-us" | "en" | "de-de"
    )
}

fn compile_one(raw: &RawTransform, path: &Path) -> Result<Transform, ManifestError> {
    match raw {
        RawTransform::Named(name) => compile_named(name, path),
        RawTransform::Object(obj) => compile_object(obj, path),
    }
}

fn compile_named(name: &str, path: &Path) -> Result<Transform, ManifestError> {
    match name {
        "trim" => Ok(Transform::Trim),
        "collapse_whitespace" => Ok(Transform::CollapseWhitespace),
        "decode_html" => Ok(Transform::DecodeHtml),
        "html_text" => Ok(Transform::HtmlText),
        "nfc" => Ok(Transform::Nfc),
        "nfkc" => Ok(Transform::Nfkc),
        "lowercase" => Ok(Transform::Lowercase),
        "absolute_url" => Ok(Transform::AbsoluteUrl),
        "condition" => Ok(Transform::Condition),
        "availability" => Ok(Transform::Availability),
        "date" => Ok(Transform::Date {
            format: DateFormat::Rfc3339,
        }),
        other => Err(ManifestError::new(
            path.clone(),
            format!("unknown transform '{other}'"),
        )),
    }
}

fn compile_object(obj: &RawTransformObject, path: &Path) -> Result<Transform, ManifestError> {
    let kind = obj.kind.as_str();
    let forbid = |allowed: &[&str], path: &Path| -> Result<(), ManifestError> {
        // Reject parameters that do not belong to this transform so a typo or
        // a smuggled option fails loudly.
        let present = [
            ("locale", obj.locale.is_some()),
            ("currency", obj.currency.is_some()),
            ("pattern", obj.pattern.is_some()),
            ("replacement", obj.replacement.is_some()),
            ("value", obj.value.is_some()),
            ("format", obj.format.is_some()),
        ];
        for (name, is_present) in present {
            if is_present && !allowed.contains(&name) {
                return Err(ManifestError::new(
                    path.clone(),
                    format!("transform '{kind}' does not accept '{name}'"),
                ));
            }
        }
        Ok(())
    };
    match kind {
        "money_minor" => {
            forbid(&["currency"], path)?;
            let code = obj
                .currency
                .as_deref()
                .ok_or_else(|| ManifestError::new(path.clone(), "money_minor requires currency"))?;
            let currency = Currency::parse(code)
                .map_err(|e| ManifestError::new(path.clone(), e.to_string()))?;
            Ok(Transform::MoneyMinor { currency })
        }
        "regex_extract" => {
            forbid(&["pattern"], path)?;
            let pattern = obj.pattern.as_deref().unwrap_or("");
            if pattern.is_empty() || pattern.len() > MAX_REGEX_LEN {
                return Err(ManifestError::new(
                    path.clone(),
                    format!("regex pattern must have 1 to {MAX_REGEX_LEN} bytes"),
                ));
            }
            let regex = RegexBuilder::new(pattern)
                .size_limit(1 << 20)
                .build()
                .map_err(|e| ManifestError::new(path.clone(), format!("invalid regex: {e}")))?;
            if regex.captures_len() != 2 {
                return Err(ManifestError::new(
                    path.clone(),
                    "regex_extract takes a pattern with one group",
                ));
            }
            Ok(Transform::RegexExtract { regex })
        }
        "regex_replace" => {
            forbid(&["pattern", "replacement"], path)?;
            let pattern = obj.pattern.as_deref().ok_or_else(|| {
                ManifestError::new(path.clone(), "regex_replace requires pattern")
            })?;
            let replacement = obj.replacement.as_deref().unwrap_or("");
            if pattern.is_empty() || pattern.len() > MAX_REGEX_LEN {
                return Err(ManifestError::new(
                    path.clone(),
                    format!("regex pattern must have 1 to {MAX_REGEX_LEN} bytes"),
                ));
            }
            if replacement.len() > MAX_REPLACEMENT_LEN {
                return Err(ManifestError::new(
                    path.clone(),
                    format!("regex replacement is longer than {MAX_REPLACEMENT_LEN} bytes"),
                ));
            }
            let regex = RegexBuilder::new(pattern)
                .size_limit(1 << 20)
                .build()
                .map_err(|e| ManifestError::new(path.clone(), format!("invalid regex: {e}")))?;
            Ok(Transform::RegexReplace {
                regex,
                replacement: replacement.to_owned(),
            })
        }
        "strip_prefix" | "strip_suffix" => {
            forbid(&["value"], path)?;
            let value = obj.value.as_deref().ok_or_else(|| {
                ManifestError::new(path.clone(), format!("{kind} requires value"))
            })?;
            if value.is_empty() || value.len() > 64 {
                return Err(ManifestError::new(
                    path.clone(),
                    format!("{kind} value must have 1 to 64 bytes"),
                ));
            }
            if kind == "strip_prefix" {
                Ok(Transform::StripPrefix(value.to_owned()))
            } else {
                Ok(Transform::StripSuffix(value.to_owned()))
            }
        }
        "money" | "installments" => {
            forbid(&["locale", "currency"], path)?;
            let locale = obj.locale.as_deref().ok_or_else(|| {
                ManifestError::new(path.clone(), format!("{kind} requires locale"))
            })?;
            if unsupported_locale(locale) {
                return Err(ManifestError::new(
                    path.clone(),
                    format!("unsupported locale '{locale}'"),
                ));
            }
            let currency_text = obj.currency.as_deref().ok_or_else(|| {
                ManifestError::new(path.clone(), format!("{kind} requires currency"))
            })?;
            let currency = Currency::parse(currency_text)
                .map_err(|e| ManifestError::new(path.clone(), e.to_string()))?;
            if kind == "money" {
                Ok(Transform::Money {
                    locale: locale.to_owned(),
                    currency,
                })
            } else {
                Ok(Transform::Installments {
                    locale: locale.to_owned(),
                    currency,
                })
            }
        }
        "date" => {
            forbid(&["format"], path)?;
            let format = match obj.format.as_deref().unwrap_or("rfc3339") {
                "rfc3339" => DateFormat::Rfc3339,
                "rfc2822" => DateFormat::Rfc2822,
                "date" => DateFormat::DateOnly,
                other => {
                    return Err(ManifestError::new(
                        path.clone(),
                        format!("unknown date format '{other}'"),
                    ))
                }
            };
            Ok(Transform::Date { format })
        }
        "condition" => {
            forbid(&[], path)?;
            Ok(Transform::Condition)
        }
        "availability" => {
            forbid(&[], path)?;
            Ok(Transform::Availability)
        }
        other => Err(ManifestError::new(
            path.clone(),
            format!("unknown transform '{other}'"),
        )),
    }
}

pub fn compile_pipeline(
    raw: &[RawTransform],
    path: &Path,
) -> Result<Vec<Transform>, ManifestError> {
    if raw.len() > 8 {
        return Err(ManifestError::new(
            path.clone(),
            "a field accepts at most 8 transforms",
        ));
    }
    let mut compiled = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let step_path = path.index(index);
        let transform = compile_one(item, &step_path)?;
        if let Some(previous) = compiled.last() {
            let previous: &Transform = previous;
            if previous.is_terminal() {
                return Err(ManifestError::new(
                    step_path,
                    "no transform may follow a typed transform",
                ));
            }
        }
        compiled.push(transform);
    }
    Ok(compiled)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractedValue {
    Text(String),
    Money(Money),
    Installments(Installments),
    Date(OffsetDateTime),
    Condition(Condition),
    Availability(Availability),
    Url(ValidatedUrl),
}

/// Runs a compiled pipeline on one raw string. Errors carry a short reason
/// without echoing the raw page text.
pub fn apply_pipeline(
    raw: &str,
    transforms: &[Transform],
    base_url: &ValidatedUrl,
) -> Result<ExtractedValue, String> {
    let mut text = raw.trim().to_owned();
    let mut typed: Option<ExtractedValue> = None;
    for transform in transforms {
        if typed.is_some() {
            return Err("transform after a typed value".into());
        }
        match transform {
            Transform::Trim => text = text.trim().to_owned(),
            Transform::CollapseWhitespace => {
                text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            }
            Transform::DecodeHtml => {
                text = html_escape::decode_html_entities(&text).into_owned();
            }
            Transform::HtmlText => text = crate::execute::html_text(&text),
            Transform::Nfc => text = text.nfc().collect(),
            Transform::Nfkc => text = text.nfkc().collect(),
            Transform::Lowercase => text = text.to_lowercase(),
            Transform::RegexReplace { regex, replacement } => {
                text = regex.replace_all(&text, replacement.as_str()).into_owned();
            }
            Transform::RegexExtract { regex } => {
                text = regex
                    .captures(&text)
                    .and_then(|found| found.get(1))
                    .map(|group| group.as_str().to_owned())
                    .ok_or("the pattern was not found")?;
            }
            Transform::StripPrefix(prefix) => {
                if let Some(rest) = text.strip_prefix(prefix.as_str()) {
                    text = rest.to_owned();
                }
            }
            Transform::StripSuffix(suffix) => {
                if let Some(rest) = text.strip_suffix(suffix.as_str()) {
                    text = rest.to_owned();
                }
            }
            Transform::Money { locale, currency } => {
                typed = Some(ExtractedValue::Money(
                    parse_localized(&text, locale, currency).map_err(|e| e.to_string())?,
                ));
            }
            Transform::MoneyMinor { currency } => {
                let cents = text.trim().parse().map_err(|_| "not a whole amount")?;
                typed = Some(ExtractedValue::Money(
                    Money::new(currency.clone(), cents).map_err(|e| e.to_string())?,
                ));
            }
            Transform::Installments { locale, currency } => {
                typed = Some(ExtractedValue::Installments(
                    parse_installments(&text, locale, currency).map_err(|e| e.to_string())?,
                ));
            }
            Transform::Date { format } => {
                let value = parse_date(&text, *format).map_err(|e| e.to_string())?;
                typed = Some(ExtractedValue::Date(value));
            }
            Transform::Condition => {
                typed = Some(ExtractedValue::Condition(parse_condition(&text)));
            }
            Transform::Availability => {
                typed = Some(ExtractedValue::Availability(parse_availability(&text)));
            }
            Transform::AbsoluteUrl => {
                let url = base_url
                    .join(&text)
                    .map_err(|_| "invalid or unsupported URL".to_owned())?;
                typed = Some(ExtractedValue::Url(url));
            }
        }
    }
    Ok(typed.unwrap_or(ExtractedValue::Text(text.trim().to_owned())))
}

pub fn parse_condition(text: &str) -> Condition {
    Condition::parse_canonical(&text.trim().to_ascii_lowercase())
        .unwrap_or_else(|| Condition::from_raw_label(text))
}

pub fn parse_availability(text: &str) -> Availability {
    let key = text.trim().to_ascii_lowercase();
    Availability::parse_canonical(&key).unwrap_or_else(|| Availability::from_raw_label(text))
}

fn parse_date(text: &str, format: DateFormat) -> Result<OffsetDateTime, String> {
    let text = text.trim();
    match format {
        DateFormat::Rfc3339 => OffsetDateTime::parse(text, &Rfc3339)
            .map_err(|_| "unparseable RFC 3339 date".to_owned()),
        DateFormat::Rfc2822 => OffsetDateTime::parse(text, &Rfc2822)
            .map_err(|_| "unparseable RFC 2822 date".to_owned()),
        DateFormat::DateOnly => {
            let date = time::Date::parse(text, format_description!("[year]-[month]-[day]"))
                .map_err(|_| "unparseable date (expected YYYY-MM-DD)".to_owned())?;
            Ok(date.midnight().assume_utc())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> ValidatedUrl {
        ValidatedUrl::parse("https://example.invalid/busca?q=1").unwrap()
    }

    #[test]
    fn pipelines_fold_text_without_touching_other_data() {
        let pipeline = vec![
            Transform::Trim,
            Transform::CollapseWhitespace,
            Transform::DecodeHtml,
            Transform::Nfc,
        ];
        let out = apply_pipeline("  Console &amp;  jogos\n usado ", &pipeline, &base()).unwrap();
        assert_eq!(out, ExtractedValue::Text("Console & jogos usado".into()));
    }

    #[test]
    fn money_and_installment_transforms_are_typed() {
        let brl = Currency::parse("BRL").unwrap();
        let out = apply_pipeline(
            "R$ 1.099,90",
            &[Transform::Money {
                locale: "pt-BR".into(),
                currency: brl.clone(),
            }],
            &base(),
        )
        .unwrap();
        match out {
            ExtractedValue::Money(m) => assert_eq!(m.minor_units(), 109_990),
            other => panic!("expected money, got {other:?}"),
        }
        let out = apply_pipeline(
            "10x de R$ 109,99",
            &[Transform::Installments {
                locale: "pt-BR".into(),
                currency: brl,
            }],
            &base(),
        )
        .unwrap();
        match out {
            ExtractedValue::Installments(i) => {
                assert_eq!(i.count, 10);
                assert_eq!(i.amount.minor_units(), 10_999);
            }
            other => panic!("expected installments, got {other:?}"),
        }
    }

    #[test]
    fn absolute_url_resolves_against_the_request_url_and_keeps_https() {
        let pipeline = vec![Transform::AbsoluteUrl];
        let out = apply_pipeline("/item/42?x=1", &pipeline, &base()).unwrap();
        assert_eq!(
            out,
            ExtractedValue::Url(
                ValidatedUrl::parse("https://example.invalid/item/42?x=1").unwrap()
            )
        );
        assert!(apply_pipeline("javascript:alert(1)", &pipeline, &base()).is_err());
    }

    #[test]
    fn regex_replace_is_bounded_and_literal_safe() {
        let regex = RegexBuilder::new(r"\s+")
            .size_limit(1 << 20)
            .build()
            .unwrap();
        let pipeline = vec![Transform::RegexReplace {
            regex,
            replacement: " ".into(),
        }];
        assert_eq!(
            apply_pipeline("a   b\t c", &pipeline, &base()).unwrap(),
            ExtractedValue::Text("a b c".into())
        );
    }

    #[test]
    fn condition_and_availability_transforms_map_known_labels_only() {
        let out = apply_pipeline("Usado", &[Transform::Condition], &base()).unwrap();
        assert_eq!(out, ExtractedValue::Condition(Condition::Used));
        let out = apply_pipeline("for_parts", &[Transform::Condition], &base()).unwrap();
        assert_eq!(out, ExtractedValue::Condition(Condition::ForParts));
        let out = apply_pipeline("em estoque", &[Transform::Availability], &base()).unwrap();
        assert_eq!(out, ExtractedValue::Availability(Availability::Available));
        let out = apply_pipeline("talvez", &[Transform::Availability], &base()).unwrap();
        assert_eq!(out, ExtractedValue::Availability(Availability::Unknown));
    }

    #[test]
    fn dates_parse_in_declared_formats() {
        let out = apply_pipeline(
            "2026-12-20",
            &[Transform::Date {
                format: DateFormat::DateOnly,
            }],
            &base(),
        )
        .unwrap();
        match out {
            ExtractedValue::Date(d) => {
                assert_eq!(d, time::macros::datetime!(2026-12-20 00:00 UTC));
            }
            other => panic!("expected date, got {other:?}"),
        }
        assert!(apply_pipeline(
            "20/12/2026",
            &[Transform::Date {
                format: DateFormat::DateOnly
            }],
            &base()
        )
        .is_err());
    }
}
