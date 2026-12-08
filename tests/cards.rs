//! Tests for saved cards.

mod common;

use common::{ok, transaction};
use laravel::http::client;
use laravel::testing::prelude::*;
use laravel_flutterwave::{ChargeSavedCard, Currency, Flutterwave, FlutterwaveError, Money, Secret, TransactionStatus};
use serde_json::{Value, json};

const TOKEN: &str = "flw-t1nf-f9b3bf384cd30d6fca42b6df9d27bd2f-m03k";

fn card_payment(id: u64, status: &str) -> Value {
    let mut paid = transaction(id, "order-1", status, json!(100), "NGN");
    paid["card"] = json!({
        "first_6digits": "553188", "last_4digits": "2950", "issuer": "MASTERCARD  CREDIT",
        "country": "NG", "type": "MASTERCARD", "token": TOKEN, "expiry": "09/32",
    });
    paid
}

#[laravel::test(app = common::create)]
async fn the_token_comes_only_from_saved_card(app: Application) {
    let _http = client::fake().with(
        "api.flutterwave.com/v3/transactions/77/verify",
        ok(card_payment(77, "successful")),
    );
    let flutterwave = app.resolve::<Flutterwave>().await;

    let transaction = flutterwave.verify(77).await.unwrap();
    let saved = flutterwave.saved_card(77).await.unwrap();

    // The transaction, which events carry, has the card's details but not its token.
    let card = transaction.card.clone().unwrap();
    assert_eq!(card.last_four.as_deref(), Some("2950"));
    assert!(!serde_json::to_string(&transaction).unwrap().contains(TOKEN));
    assert!(!format!("{transaction:?}").contains(TOKEN));

    assert_eq!(saved.token.expose(), TOKEN);
    assert_eq!(saved.email, "ada@example.com");
    assert!(!format!("{saved:?}").contains(TOKEN));
}

#[laravel::test(app = common::create)]
async fn an_unpaid_transaction_has_no_saved_card(app: Application) {
    let _http = client::fake().with(
        "api.flutterwave.com/v3/transactions/78/verify",
        ok(card_payment(78, "failed")),
    );
    let flutterwave = app.resolve::<Flutterwave>().await;

    assert!(matches!(
        flutterwave.saved_card(78).await,
        Err(FlutterwaveError::NotPaid { .. })
    ));
}

#[laravel::test(app = common::create)]
async fn a_saved_card_is_charged_without_checkout(app: Application) {
    let mut charged = card_payment(90, "successful");
    charged["tx_ref"] = json!("renewal-1");
    let http = client::fake().with("api.flutterwave.com/v3/tokenized-charges", ok(charged));
    let flutterwave = app.resolve::<Flutterwave>().await;
    let price = Money::major(100, Currency::Ngn).unwrap();

    let charged = flutterwave
        .charge_saved_card(ChargeSavedCard::new(
            Secret::new(TOKEN),
            "ada@example.com",
            price,
            "renewal-1",
            "https://shop.example.com/cards",
        ))
        .await
        .unwrap();

    assert_eq!(charged.transaction.status, TransactionStatus::Successful);
    assert_eq!(charged.authorization_url, None);
    charged.transaction.ensure_paid(price).unwrap();
    http.assert_sent(|request| {
        request.data()["token"] == TOKEN
            && request.data()["tx_ref"] == "renewal-1"
            && request.data()["amount"] == json!(100)
            && request.data()["currency"] == "NGN"
            && request.data()["narration"].is_string()
            && request.data()["redirect_url"] == "https://shop.example.com/cards"
    });
}

#[laravel::test(app = common::create)]
async fn a_charge_needing_authentication_returns_flutterwaves_page(app: Application) {
    let mut pending = card_payment(91, "pending");
    pending["tx_ref"] = json!("renewal-2");
    pending["meta"] = json!({ "authorization": { "mode": "redirect", "redirect": "https://ravesandboxapi.flutterwave.com/mockvbvpage?ref=x" } });
    let mut phished = card_payment(92, "pending");
    phished["tx_ref"] = json!("renewal-3");
    phished["meta"] = json!({ "authorization": { "mode": "redirect", "redirect": "https://evil.example/pay" } });
    let _http = client::fake()
        .with("api.flutterwave.com/v3/tokenized-charges", ok(pending))
        .with("api.flutterwave.com/v3/tokenized-charges", ok(phished));
    let flutterwave = app.resolve::<Flutterwave>().await;
    let price = Money::major(100, Currency::Ngn).unwrap();
    let charge = |reference: &str| {
        ChargeSavedCard::new(
            Secret::new(TOKEN),
            "ada@example.com",
            price,
            reference,
            "https://shop.example.com/cards",
        )
    };

    let charged = flutterwave.charge_saved_card(charge("renewal-2")).await.unwrap();
    assert_eq!(charged.transaction.status, TransactionStatus::Pending);
    assert!(
        charged
            .authorization_url
            .unwrap()
            .starts_with("https://ravesandboxapi.flutterwave.com/")
    );

    // A page anywhere but Flutterwave is never handed back to send a customer to.
    assert!(matches!(
        flutterwave.charge_saved_card(charge("renewal-3")).await,
        Err(FlutterwaveError::InvalidResponse)
    ));
}
