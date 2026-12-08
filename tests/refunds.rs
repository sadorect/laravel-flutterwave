//! Tests for refunds.

#![allow(clippy::needless_pass_by_value)]

mod common;

use common::{ok, transaction};
use laravel::http::Method;
use laravel::http::client;
use laravel::testing::prelude::*;
use laravel_flutterwave::{CreateRefund, Currency, Flutterwave, FlutterwaveError, Money, RefundStatus};
use serde_json::json;

fn naira(amount: u64) -> Money {
    Money::major(amount, Currency::Ngn).unwrap()
}

fn refunded(tx_id: u64, amount: serde_json::Value, status: &str) -> serde_json::Value {
    ok(json!({
        "id": 8612,
        "account_id": 73362,
        "tx_id": tx_id + 4_000_000, // An internal id, unlike the transaction id.
        "flw_ref": "URF_1577867664541_3572735",
        "wallet_id": 74639,
        "amount_refunded": amount,
        "status": status,
        "destination": "payment_source",
        "created_at": "2026-12-08T09:18:37.366Z",
    }))
}

#[laravel::test(app = common::create)]
async fn a_partial_refund_sends_the_amount_in_the_main_unit(app: Application) {
    let http = client::fake()
        .with(
            "api.flutterwave.com/v3/transactions/75923/verify",
            ok(transaction(75923, "order-1", "successful", json!(10000), "NGN")),
        )
        .with(
            "api.flutterwave.com/v3/transactions/75923/refund",
            refunded(75923, json!(6900), "completed-momo"),
        )
        .prevent_stray_requests();
    let flutterwave = app.resolve::<Flutterwave>().await;

    let refund = flutterwave
        .refund(CreateRefund::partial(75923, naira(6_900)).comments("Out of stock"))
        .await
        .unwrap();

    assert_eq!(refund.amount, naira(6_900));
    assert_eq!(refund.status, RefundStatus::Completed);
    assert_eq!(refund.status_detail, "completed-momo");
    http.assert_sent(|request| {
        request.method() == Method::POST
            && request.url() == "https://api.flutterwave.com/v3/transactions/75923/refund"
            && request.data()["amount"] == json!(6900)
            && request.data()["comments"] == "Out of stock"
    });
}

#[laravel::test(app = common::create)]
async fn a_full_refund_sends_the_verified_amount(app: Application) {
    let http = client::fake()
        .with(
            "api.flutterwave.com/v3/transactions/5/verify",
            ok(transaction(5, "order-5", "successful", json!(2500.5), "NGN")),
        )
        .with(
            "api.flutterwave.com/v3/transactions/5/refund",
            refunded(5, json!(2500.5), "pending-bank-transfer"),
        );
    let flutterwave = app.resolve::<Flutterwave>().await;

    let refund = flutterwave.refund(CreateRefund::full(5)).await.unwrap();

    assert_eq!(refund.status, RefundStatus::Pending);
    assert_eq!(refund.amount, Money::parse_major("2500.50", Currency::Ngn).unwrap());
    assert_eq!(refund.transaction_id, 5);
    http.assert_sent(|request| request.data()["amount"] == json!(2500.5));
}

#[laravel::test(app = common::create)]
async fn refunds_that_cant_succeed_never_reach_the_refund_endpoint(app: Application) {
    let http = client::fake()
        .with(
            "api.flutterwave.com/v3/transactions/5/verify",
            ok(transaction(5, "order-5", "successful", json!(1000), "NGN")),
        )
        .with(
            "api.flutterwave.com/v3/transactions/6/verify",
            ok(transaction(6, "order-6", "failed", json!(1000), "NGN")),
        );
    let flutterwave = app.resolve::<Flutterwave>().await;

    let too_much = flutterwave.refund(CreateRefund::partial(5, naira(1_001))).await;
    assert!(matches!(too_much, Err(FlutterwaveError::RefundExceedsPayment { .. })));

    let too_little = flutterwave.refund(CreateRefund::partial(5, naira(50))).await;
    assert!(matches!(too_little, Err(FlutterwaveError::RefundBelowMinimum { .. })));

    let cedis = Money::major(100, Currency::Ghs).unwrap();
    let wrong_currency = flutterwave.refund(CreateRefund::partial(5, cedis)).await;
    assert!(matches!(wrong_currency, Err(FlutterwaveError::InvalidAmount(_))));

    let unpaid = flutterwave.refund(CreateRefund::full(6)).await;
    assert!(matches!(unpaid, Err(FlutterwaveError::NotPaid { .. })));

    http.assert_not_sent(|request| request.url().ends_with("/refund"));
}

#[laravel::test(app = common::create)]
async fn flutterwaves_reason_is_part_of_the_error(_app: Application) {
    let _http = client::fake()
        .with(
            "api.flutterwave.com/v3/transactions/5/verify",
            ok(transaction(5, "order-5", "successful", json!(1000), "NGN")),
        )
        .with(
            "api.flutterwave.com/v3/transactions/5/refund",
            client::response().status(400).json(
                json!({"status": "error", "message": "Some error occured", "data": "Insufficient Wallet Balance"}),
            ),
        );
    let flutterwave = laravel::resolve::<Flutterwave>().await.unwrap();

    let error = flutterwave.refund(CreateRefund::full(5)).await.unwrap_err();

    assert_eq!(
        error.to_string(),
        "Flutterwave returned 400: Some error occured: Insufficient Wallet Balance"
    );
}
