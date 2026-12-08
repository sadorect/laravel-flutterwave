//! Tests for banks, account lookup and transfers.

mod common;

use common::{ok, transfer};
use laravel::http::Method;
use laravel::http::client;
use laravel::testing::prelude::*;
use laravel_flutterwave::{Currency, Flutterwave, FlutterwaveError, InitiateTransfer, Money, TransferStatus};
use serde_json::json;

fn naira(amount: u64) -> Money {
    Money::major(amount, Currency::Ngn).unwrap()
}

#[laravel::test(app = common::create)]
async fn transfers_are_refused_until_enabled(app: Application) {
    let http = client::fake().prevent_stray_requests();
    let flutterwave = app.resolve::<Flutterwave>().await;

    let error = flutterwave
        .transfer(InitiateTransfer::new("044", "0690000040", naira(500), "payout-1"))
        .await
        .unwrap_err();

    assert!(matches!(error, FlutterwaveError::TransfersDisabled));
    http.assert_nothing_sent();
}

#[laravel::test(app = common::with_transfers)]
async fn a_transfer_is_sent_in_the_main_unit(app: Application) {
    let http = client::fake()
        .with(
            "api.flutterwave.com/v3/transfers",
            ok(transfer(396_432, "payout-1", "NEW", json!(500.5))),
        )
        .prevent_stray_requests();
    let flutterwave = app.resolve::<Flutterwave>().await;

    let sent = flutterwave
        .transfer(
            InitiateTransfer::new(
                "044",
                "0690000040",
                Money::parse_major("500.50", Currency::Ngn).unwrap(),
                "payout-1",
            )
            .narration("Vendor payout"),
        )
        .await
        .unwrap();

    assert_eq!(sent.id, 396_432);
    assert_eq!(sent.status, TransferStatus::New);
    assert_eq!(sent.amount, Money::parse_major("500.50", Currency::Ngn).unwrap());
    assert_eq!(sent.account_name.as_deref(), Some("Alexis Sanchez"));
    assert!(!sent.requires_approval);
    http.assert_sent(|request| {
        request.method() == Method::POST
            && request.url() == "https://api.flutterwave.com/v3/transfers"
            && request.data()["amount"] == json!(500.5)
            && request.data()["currency"] == "NGN"
            && request.data()["debit_currency"] == "NGN"
            && request.data()["account_bank"] == "044"
            && request.data()["reference"] == "payout-1"
            && request.data()["narration"] == "Vendor payout"
    });
}

#[laravel::test(app = common::with_transfers)]
async fn a_transfer_above_the_limit_never_reaches_flutterwave(app: Application) {
    let http = client::fake().prevent_stray_requests();
    let flutterwave = app.resolve::<Flutterwave>().await;

    let error = flutterwave
        .transfer(InitiateTransfer::new("044", "0690000040", naira(100_001), "payout-2"))
        .await
        .unwrap_err();

    assert!(matches!(error, FlutterwaveError::TransferLimitExceeded { .. }));
    http.assert_nothing_sent();
}

#[laravel::test(app = common::with_transfers)]
async fn bad_account_details_never_reach_flutterwave(app: Application) {
    let http = client::fake().prevent_stray_requests();
    let flutterwave = app.resolve::<Flutterwave>().await;

    for (bank, account) in [("", "0690000040"), ("044", "06900/0040"), ("044", "")] {
        let error = flutterwave
            .transfer(InitiateTransfer::new(bank, account, naira(5), "payout-3"))
            .await
            .unwrap_err();
        assert!(matches!(error, FlutterwaveError::InvalidField(_)));
    }
    http.assert_nothing_sent();
}

#[laravel::test(app = common::with_transfers)]
async fn a_response_for_another_transfer_is_refused(app: Application) {
    let _http = client::fake().with(
        "api.flutterwave.com/v3/transfers",
        ok(transfer(1, "someone-elses", "NEW", json!(500))),
    );
    let flutterwave = app.resolve::<Flutterwave>().await;

    let error = flutterwave
        .transfer(InitiateTransfer::new("044", "0690000040", naira(500), "payout-4"))
        .await
        .unwrap_err();

    assert!(matches!(error, FlutterwaveError::InvalidResponse));
}

#[laravel::test(app = common::create)]
async fn a_transfer_is_verified_by_id(app: Application) {
    let _http = client::fake().with(
        "api.flutterwave.com/v3/transfers/396432",
        ok(transfer(396_432, "payout-1", "SUCCESSFUL", json!(500))),
    );
    let flutterwave = app.resolve::<Flutterwave>().await;

    let found = flutterwave.verify_transfer(396_432).await.unwrap();

    assert_eq!(found.status, TransferStatus::Successful);
    assert!(found.status.is_final());
}

#[laravel::test(app = common::create)]
async fn banks_and_account_names_are_looked_up(app: Application) {
    let http = client::fake()
        .with(
            "api.flutterwave.com/v3/banks/NG",
            ok(json!([{ "id": 191, "code": "044", "name": "Access Bank" }])),
        )
        .with(
            "api.flutterwave.com/v3/accounts/resolve",
            ok(json!({ "account_number": "0690000032", "account_name": "Pastor Bright" })),
        )
        .prevent_stray_requests();
    let flutterwave = app.resolve::<Flutterwave>().await;

    let banks = flutterwave.banks("ng").await.unwrap();
    let account = flutterwave.resolve_account("044", "0690000032").await.unwrap();

    assert_eq!(banks[0].code, "044");
    assert_eq!(account.account_name, "Pastor Bright");
    http.assert_sent(|request| {
        request.url() == "https://api.flutterwave.com/v3/accounts/resolve" && request.data()["account_bank"] == "044"
    });
    assert!(flutterwave.banks("N/").await.is_err());
}
