//! Tests for amounts and their conversion to Flutterwave's numbers.

use laravel_flutterwave::{Currency, Money, MoneyError};
use serde_json::{Number, json};

fn number(value: serde_json::Value) -> Number {
    match value {
        serde_json::Value::Number(number) => number,
        _ => unreachable!(),
    }
}

#[test]
fn api_numbers_are_read_in_the_main_unit() {
    let read = |value| Money::from_api(&number(value), Currency::Ngn);

    assert_eq!(read(json!(1000)), Ok(Money::subunit(100_000, Currency::Ngn)));
    assert_eq!(read(json!(1250.5)), Ok(Money::subunit(125_050, Currency::Ngn)));
    assert_eq!(read(json!(1250.55)), Ok(Money::subunit(125_055, Currency::Ngn)));
    assert_eq!(read(json!(100.0)), Ok(Money::subunit(10_000, Currency::Ngn)));
    assert_eq!(read(json!(0.1)), Ok(Money::subunit(10, Currency::Ngn)));
}

#[test]
fn api_numbers_with_more_precision_or_a_sign_are_refused() {
    let read = |value| Money::from_api(&number(value), Currency::Ngn);

    assert_eq!(read(json!(1.005)), Err(MoneyError::InvalidAmount));
    assert_eq!(read(json!(-5)), Err(MoneyError::InvalidAmount));
    assert_eq!(read(json!(1e30)), Err(MoneyError::InvalidAmount));
}

#[test]
fn amounts_are_sent_in_the_main_unit() {
    assert_eq!(Money::subunit(750_000, Currency::Ngn).to_api(), Number::from(7500));
    assert_eq!(Money::subunit(125_050, Currency::Ngn).to_api().to_string(), "1250.5");
    assert_eq!(Money::subunit(125_055, Currency::Ngn).to_api().to_string(), "1250.55");
    assert_eq!(Money::subunit(5, Currency::Usd).to_api().to_string(), "0.05");
}

#[test]
fn every_amount_survives_a_round_trip() {
    for subunits in (0..20_000).chain([999_999_999, 12_345_678_901]) {
        let money = Money::subunit(subunits, Currency::Kes);
        assert_eq!(Money::from_api(&money.to_api(), Currency::Kes), Ok(money), "{subunits}");
    }
}

#[test]
fn parsing_and_display_match() {
    let price: Money = "NGN 500.00".parse().unwrap();

    assert_eq!(price, Money::major(500, Currency::Ngn).unwrap());
    assert_eq!(price.to_string(), "NGN 500.00");
    assert_eq!("EUR 9.99".parse::<Money>().unwrap().to_string(), "EUR 9.99");
    assert!("XYZ 1.00".parse::<Money>().is_err());
    assert!(Money::parse_major("1,000", Currency::Ngn).is_err());
    assert!(Money::parse_major("1e3", Currency::Ngn).is_err());
    assert!(Money::parse_major("5.", Currency::Ngn).is_err());
}

#[test]
fn currencies_without_a_subunit_are_whole() {
    let price = Money::parse_major("5000", Currency::Ugx).unwrap();
    assert_eq!(price.subunits(), 5000);
    assert_eq!(price.to_string(), "UGX 5000");
    assert_eq!(price, "UGX 5000".parse().unwrap());
    assert_eq!(price.to_api(), Number::from(5000));
    assert_eq!(
        Money::from_api(&"5000.0".parse().unwrap(), Currency::Ugx).unwrap(),
        price
    );
    assert!(Money::parse_major("5000.50", Currency::Ugx).is_err());
    assert_eq!("xof".parse::<Currency>().unwrap(), Currency::Xof);
}

#[test]
fn trailing_zeros_beyond_the_decimal_places_are_accepted() {
    assert_eq!(
        Money::parse_major("100.500", Currency::Ngn).unwrap(),
        Money::subunit(10_050, Currency::Ngn)
    );
    assert!(Money::parse_major("100.505", Currency::Ngn).is_err());
}
