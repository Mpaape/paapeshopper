//! Localized money and installment parsing as used by extraction transforms.
//! The exact arithmetic lives in `shopper-domain::money`; this module is the
//! extraction-facing entry point.

use shopper_domain::{
    parse_installments, parse_localized, Currency, DomainError, Installments, Money,
};

pub fn parse_money(text: &str, locale: &str, currency: &str) -> Result<Money, DomainError> {
    let currency = Currency::parse(currency)?;
    parse_localized(text, locale, &currency)
}

pub fn parse_installment_text(
    text: &str,
    locale: &str,
    currency: &str,
) -> Result<Installments, DomainError> {
    let currency = Currency::parse(currency)?;
    parse_installments(text, locale, &currency)
}

/// Plain decimal text in major units without grouping, used for query
/// parameters: 109990 BRL cents becomes `"1099.90"`.
pub fn plain_decimal(minor_units: i64, exponent: u32) -> String {
    let negative = minor_units < 0;
    let digits = minor_units.unsigned_abs().to_string();
    let exponent = exponent as usize;
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if exponent == 0 {
        out.push_str(&digits);
        return out;
    }
    if digits.len() <= exponent {
        out.push_str("0.");
        for _ in 0..(exponent - digits.len()) {
            out.push('0');
        }
        out.push_str(&digits);
    } else {
        let split = digits.len() - exponent;
        out.push_str(&digits[..split]);
        out.push('.');
        out.push_str(&digits[split..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pt_br_total_and_installments() {
        let total = parse_money("R$ 1.099,90", "pt-BR", "BRL").unwrap();
        let installments = parse_installment_text("10x de R$ 109,99", "pt-BR", "BRL").unwrap();
        assert_eq!(total.minor_units(), 109_990);
        assert_eq!(installments.count, 10);
        assert_eq!(installments.amount.minor_units(), 10_999);
        // The installment amount and the total are stored separately.
        assert_ne!(installments.amount, total);
    }

    #[test]
    fn parses_international_and_rejects_rounding() {
        let usd = parse_money("$1,299.00", "en-US", "USD").unwrap();
        assert_eq!(usd.minor_units(), 129_900);
        assert_eq!(usd.currency().code(), "USD");
        assert!(parse_money("R$ 10,999", "pt-BR", "BRL").is_err());
        assert!(parse_money("R$ -1,00", "pt-BR", "BRL").is_err());
        assert!(parse_money("R$ 1,00", "xx-XX", "BRL").is_err());
    }

    #[test]
    fn plain_decimal_has_no_grouping() {
        assert_eq!(plain_decimal(109_990, 2), "1099.90");
        assert_eq!(plain_decimal(5, 2), "0.05");
        assert_eq!(plain_decimal(1_000, 0), "1000");
    }
}
