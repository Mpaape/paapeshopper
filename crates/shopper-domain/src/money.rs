//! Exact money: an integer amount in ISO 4217 minor units plus its currency.
//! Parsing never goes through floating point and never rounds: extra
//! fractional digits or malformed grouping are errors, not guesses.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::DomainError;

/// ISO 4217 currency code: three uppercase ASCII letters.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Currency(String);

impl Currency {
    pub fn parse(value: impl AsRef<str>) -> Result<Self, DomainError> {
        let value = value.as_ref();
        if value.len() == 3 && value.bytes().all(|b| b.is_ascii_uppercase()) {
            Ok(Self(value.to_owned()))
        } else {
            Err(DomainError::with_code(
                crate::error::ErrorCode::UnsupportedCurrency,
                format!("invalid currency code '{value}': expected three uppercase letters"),
            ))
        }
    }

    pub fn code(&self) -> &str {
        &self.0
    }

    /// Number of decimal places of the currency in ISO 4217.
    pub fn exponent(&self) -> u32 {
        match self.0.as_str() {
            "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF"
            | "UGX" | "UYI" | "VND" | "VUV" | "XAF" | "XOF" | "XPF" => 0,
            "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
            _ => 2,
        }
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Currency {
    type Err = DomainError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<String> for Currency {
    type Error = DomainError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl From<Currency> for String {
    fn from(value: Currency) -> Self {
        value.0
    }
}

/// An exact non-negative amount. `minor_units` is in the currency's exponent
/// (BRL centavos: R$ 1.099,90 is 109_990).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "RawMoney", into = "RawMoney")]
pub struct Money {
    currency: Currency,
    minor_units: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RawMoney {
    currency: Currency,
    minor_units: i64,
}

impl TryFrom<RawMoney> for Money {
    type Error = DomainError;
    fn try_from(raw: RawMoney) -> Result<Self, Self::Error> {
        Self::new(raw.currency, raw.minor_units)
    }
}

impl From<Money> for RawMoney {
    fn from(money: Money) -> Self {
        RawMoney {
            currency: money.currency.clone(),
            minor_units: money.minor_units,
        }
    }
}

impl Money {
    pub fn new(currency: Currency, minor_units: i64) -> Result<Self, DomainError> {
        if minor_units < 0 {
            return Err(DomainError::invalid("money amount cannot be negative"));
        }
        Ok(Self {
            currency,
            minor_units,
        })
    }

    pub fn currency(&self) -> &Currency {
        &self.currency
    }

    pub fn minor_units(&self) -> i64 {
        self.minor_units
    }

    /// Same currency comparison. Comparing different currencies is not equal
    /// unless both are the same currency; ordering across currencies returns
    /// `None` for the caller to place items honestly.
    pub fn compare_same_currency(&self, other: &Money) -> Option<std::cmp::Ordering> {
        (self.currency == other.currency).then(|| self.minor_units.cmp(&other.minor_units))
    }

    /// Formats using the locale's separators, e.g. `R$ 1.099,90`.
    pub fn format_localized(&self, locale: &str) -> String {
        let (decimal, grouping, prefix) = match locale_key(locale).as_deref() {
            Some("pt-br") => (',', '.', "R$ "),
            Some("en-us") => ('.', ',', "US$ "),
            _ => (',', '.', ""),
        };
        let exponent = self.currency.exponent() as usize;
        let digits = self.minor_units.to_string();
        let (int_part, frac_part) = if exponent == 0 {
            (digits.as_str(), String::new())
        } else if digits.len() <= exponent {
            ("0", format!("{:0>width$}", digits, width = exponent))
        } else {
            let split = digits.len() - exponent;
            (&digits[..split], digits[split..].to_owned())
        };
        let mut grouped = String::new();
        for (i, ch) in int_part.chars().enumerate() {
            if i > 0 && (int_part.len() - i) % 3 == 0 {
                grouped.push(grouping);
            }
            grouped.push(ch);
        }
        let mut out = String::from(prefix);
        out.push_str(&grouped);
        if !frac_part.is_empty() {
            out.push(decimal);
            out.push_str(&frac_part);
        }
        out.push(' ');
        out.push_str(self.currency.code());
        out
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.minor_units, self.currency)
    }
}

fn locale_key(locale: &str) -> Option<String> {
    let key = locale.trim().to_ascii_lowercase().replace('_', "-");
    match key.as_str() {
        "pt-br" | "pt" => Some("pt-br".to_owned()),
        "en-us" | "en" => Some("en-us".to_owned()),
        "de-de" => Some("de-de".to_owned()),
        _ => None,
    }
}

/// Parses a localized amount exactly. Supported locales: `pt-BR` (decimal `,`,
/// grouping `.`), `en-US` (decimal `.`, grouping `,`) and `de-DE` (decimal `,`,
/// grouping `.`).
///
/// Surrounding currency symbols, codes and words are ignored; digits,
/// separators and a sign decide the value. Negative values are rejected.
pub fn parse_localized(
    input: &str,
    locale: &str,
    currency: &Currency,
) -> Result<Money, DomainError> {
    let locale = locale_key(locale).ok_or_else(|| {
        DomainError::with_code(
            crate::error::ErrorCode::UnsupportedLocale,
            format!("unsupported money locale '{locale}'"),
        )
    })?;
    let (decimal_sep, grouping_sep) = match locale.as_str() {
        "en-us" => ('.', ','),
        _ => (',', '.'),
    };

    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(DomainError::invalid("empty money text"));
    }
    // Keep only numeric characters, separators and signs; anything else
    // (currency symbols, letters, spaces including NBSP) is decoration.
    let mut kept = String::new();
    for ch in trimmed.chars() {
        match ch {
            '0'..='9' | '.' | ',' => kept.push(ch),
            '-' | '\u{2212}' => {
                return Err(DomainError::invalid("money amount cannot be negative"))
            }
            '+' => {}
            c if c.is_whitespace() => {}
            c if c.is_alphanumeric() || c == '$' || c == '€' || c == '£' || c == '¥' => {}
            _ => {
                return Err(DomainError::invalid(format!(
                    "unexpected character in money text: '{ch}'"
                )))
            }
        }
    }
    if kept.is_empty() || !kept.bytes().any(|b| b.is_ascii_digit()) {
        return Err(DomainError::invalid("money text has no digits"));
    }

    let decimal_parts: Vec<&str> = kept.split(decimal_sep).collect();
    if decimal_parts.len() > 2 {
        return Err(DomainError::invalid(
            "money text has more than one decimal separator",
        ));
    }
    let (int_raw, frac_raw) = match decimal_parts.as_slice() {
        [int] => (*int, ""),
        [int, frac] => (*int, *frac),
        _ => unreachable!(),
    };
    // A grouping separator in the fractional part is always wrong.
    if frac_raw.contains(grouping_sep)
        || (frac_raw.is_empty() && kept.ends_with(decimal_sep) && decimal_parts.len() == 2)
    {
        return Err(DomainError::invalid(
            "malformed fractional part in money text",
        ));
    }

    let groups: Vec<&str> = int_raw.split(grouping_sep).collect();
    let mut integer_digits = String::new();
    for (index, group) in groups.iter().enumerate() {
        if group.is_empty() || !group.bytes().all(|b| b.is_ascii_digit()) {
            return Err(DomainError::invalid("malformed grouping in money text"));
        }
        // A value without any grouping separator may have any number of
        // integer digits; once separators are present every group must have
        // the standard shape (first 1..=3 digits, the rest exactly 3).
        if groups.len() > 1 {
            if index == 0 {
                if group.len() > 3 {
                    return Err(DomainError::invalid("malformed grouping in money text"));
                }
            } else if group.len() != 3 {
                return Err(DomainError::invalid("malformed grouping in money text"));
            }
        }
        integer_digits.push_str(group);
    }

    let exponent = currency.exponent() as usize;
    if frac_raw.len() > exponent {
        return Err(DomainError::invalid(format!(
            "too many decimal places for {currency}: expected at most {exponent}"
        )));
    }
    if !frac_raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(DomainError::invalid(
            "malformed fractional part in money text",
        ));
    }
    let mut all_digits = integer_digits;
    all_digits.push_str(frac_raw);
    for _ in frac_raw.len()..exponent {
        all_digits.push('0');
    }
    let minor_units: i64 = all_digits
        .parse()
        .map_err(|_| DomainError::invalid("money amount is out of range"))?;
    Money::new(currency.clone(), minor_units)
}

/// Parses an installment line such as `10x de R$ 109,99` or
/// `em até 12x R$ 99,90 sem juros`. The count is the number before `x`; the
/// amount is the first localized money after it.
pub fn parse_installments(
    input: &str,
    locale: &str,
    currency: &Currency,
) -> Result<Installments, DomainError> {
    let lower = input.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index].is_ascii_digit() {
            let start = index;
            while index < bytes.len() && bytes[index].is_ascii_digit() {
                index += 1;
            }
            let count_text = &lower[start..index];
            let mut probe = index;
            while probe < bytes.len() && bytes[probe] == b' ' {
                probe += 1;
            }
            if probe < bytes.len() && bytes[probe] == b'x' {
                // The `x` must not be part of a word.
                let after_x = probe + 1;
                if after_x >= bytes.len() || !bytes[after_x].is_ascii_alphabetic() {
                    let count: u16 = count_text
                        .parse()
                        .map_err(|_| DomainError::invalid("invalid installment count"))?;
                    if !(2..=120).contains(&count) {
                        return Err(DomainError::invalid(
                            "installment count must be between 2 and 120",
                        ));
                    }
                    let amount = parse_localized(&input[after_x..], locale, currency)?;
                    return Ok(Installments { count, amount });
                }
            }
        } else {
            index += 1;
        }
    }
    Err(DomainError::invalid("no installments found in text"))
}

/// Number of installments and the amount of each one. The installment amount
/// is never compared with a total.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installments {
    pub count: u16,
    pub amount: Money,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brl() -> Currency {
        Currency::parse("BRL").unwrap()
    }
    fn usd() -> Currency {
        Currency::parse("USD").unwrap()
    }

    #[test]
    fn rejects_invalid_currency_codes() {
        assert!(Currency::parse("brl").is_err());
        assert!(Currency::parse("BR").is_err());
        assert!(Currency::parse("BRLL").is_err());
        assert_eq!(brl().exponent(), 2);
        assert_eq!(Currency::parse("JPY").unwrap().exponent(), 0);
    }

    #[test]
    fn accepts_ungrouped_integer_parts_but_rejects_bad_groups() {
        assert_eq!(
            parse_localized("R$ 1234,56", "pt-BR", &brl())
                .unwrap()
                .minor_units(),
            123_456
        );
        assert_eq!(
            parse_localized("3824.15", "en-US", &brl())
                .unwrap()
                .minor_units(),
            382_415
        );
        assert!(parse_localized("R$ 1.2345,67", "pt-BR", &brl()).is_err());
        assert!(parse_localized("R$ 1234.56", "pt-BR", &brl()).is_err());
    }

    #[test]
    fn parses_pt_br_amounts_exactly() {
        assert_eq!(
            parse_localized("R$ 1.099,90", "pt-BR", &brl())
                .unwrap()
                .minor_units(),
            109_990
        );
        assert_eq!(
            parse_localized("R$\u{a0}1.099,90", "pt-BR", &brl())
                .unwrap()
                .minor_units(),
            109_990
        );
        assert_eq!(
            parse_localized("1.099,90", "pt-BR", &brl())
                .unwrap()
                .minor_units(),
            109_990
        );
        assert_eq!(
            parse_localized("R$ 250", "pt-BR", &brl())
                .unwrap()
                .minor_units(),
            25_000
        );
        assert_eq!(
            parse_localized("R$ 1.099", "pt-BR", &brl())
                .unwrap()
                .minor_units(),
            109_900
        );
        assert_eq!(
            parse_localized("R$ 0,05", "pt-BR", &brl())
                .unwrap()
                .minor_units(),
            5
        );
        assert_eq!(
            parse_localized("R$ 1.000.000,00", "pt-BR", &brl())
                .unwrap()
                .minor_units(),
            100_000_000
        );
    }

    #[test]
    fn parses_en_us_amounts_exactly() {
        assert_eq!(
            parse_localized("$1,099.90", "en-US", &usd())
                .unwrap()
                .minor_units(),
            109_990
        );
        assert_eq!(
            parse_localized("1,099", "en-US", &usd())
                .unwrap()
                .minor_units(),
            109_900
        );
        assert_eq!(
            parse_localized("0.99", "en-US", &usd())
                .unwrap()
                .minor_units(),
            99
        );
    }

    #[test]
    fn never_rounds_and_rejects_malformed_text() {
        assert!(parse_localized("R$ 1,099.90", "pt-BR", &brl()).is_err());
        assert!(parse_localized("R$ 1.09", "pt-BR", &brl()).is_err());
        assert!(parse_localized("R$ 10,999", "pt-BR", &brl()).is_err());
        assert!(parse_localized("R$ -10,00", "pt-BR", &brl()).is_err());
        assert!(parse_localized("R$ 10,00", "pt-BR", &brl()).is_ok());
        assert!(parse_localized("R$ 10,00", "xx-YY", &brl()).is_err());
        assert_eq!(
            parse_localized("¥ 1,000", "en-US", &Currency::parse("JPY").unwrap())
                .unwrap()
                .minor_units(),
            1000
        );
        assert_eq!(
            parse_localized("1,234.5", "en-US", &Currency::parse("KWD").unwrap())
                .unwrap()
                .minor_units(),
            1_234_500
        );
    }

    #[test]
    fn parses_pt_br_total_and_installments() {
        let total = parse_localized("R$ 1.099,90", "pt-BR", &brl()).unwrap();
        let installments = parse_installments("10x de R$ 109,99", "pt-BR", &brl()).unwrap();
        assert_eq!(total.minor_units(), 109_990);
        assert_eq!(installments.count, 10);
        assert_eq!(installments.amount.minor_units(), 10_999);
        // The installment amount is distinct from the total.
        assert_ne!(installments.amount, total);
        let other = parse_installments("em até 12x R$ 99,90 sem juros", "pt-BR", &brl()).unwrap();
        assert_eq!(other.count, 12);
        assert_eq!(other.amount.minor_units(), 9_990);
        assert!(parse_installments("à vista R$ 99,90", "pt-BR", &brl()).is_err());
    }

    #[test]
    fn money_serializes_as_currency_and_minor_units() {
        let money = parse_localized("R$ 200,00", "pt-BR", &brl()).unwrap();
        let json = serde_json::to_value(&money).unwrap();
        assert_eq!(json["currency"], "BRL");
        assert_eq!(json["minor_units"], 20_000);
        let back: Money = serde_json::from_value(json).unwrap();
        assert_eq!(back, money);
        let negative = serde_json::json!({"currency": "BRL", "minor_units": -1});
        assert!(serde_json::from_value::<Money>(negative).is_err());
    }

    #[test]
    fn compares_only_same_currency() {
        let a = Money::new(brl(), 100).unwrap();
        let b = Money::new(brl(), 200).unwrap();
        let c = Money::new(usd(), 150).unwrap();
        assert_eq!(a.compare_same_currency(&b), Some(std::cmp::Ordering::Less));
        assert_eq!(a.compare_same_currency(&c), None);
    }

    #[test]
    fn installments_compare_by_fields() {
        let one = parse_installments("10x de R$ 109,99", "pt-BR", &brl()).unwrap();
        let two = parse_installments("10x de R$ 109,99", "pt-BR", &brl()).unwrap();
        assert_eq!(one, two);
        assert_ne!(
            one.count,
            parse_installments("12x de R$ 109,99", "pt-BR", &brl())
                .unwrap()
                .count
        );
    }

    #[test]
    fn formats_localized() {
        let money = Money::new(brl(), 109_990).unwrap();
        assert_eq!(money.format_localized("pt-BR"), "R$ 1.099,90 BRL");
        let money = Money::new(brl(), 5).unwrap();
        assert_eq!(money.format_localized("pt-BR"), "R$ 0,05 BRL");
    }
}
