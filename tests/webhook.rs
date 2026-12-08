//! Tests for the webhook route.

mod common;

use common::{WEBHOOK, WEBHOOK_HASH, charge_completed, legacy_charge, ok, transaction};
use laravel::event::{self, Event};
use laravel::http::client;
use laravel::testing::prelude::*;
use laravel_flutterwave::{ChargeSucceeded, Currency, Money, WebhookReceived};
use serde_json::json;

const PING: &str = r#"{"event":"transfer.completed","data":{"id":33286,"status":"SUCCESSFUL"}}"#;

#[laravel::test(app = common::create)]
async fn a_webhook_with_the_right_hash_is_accepted(app: Application) {
    let events = event::fake();

    app.post(WEBHOOK)
        .header("content-type", "application/json")
        .header("verif-hash", WEBHOOK_HASH)
        .body(PING)
        .await
        .assert_ok();

    events.assert_dispatched_where::<WebhookReceived>(|event| {
        event.event.as_deref() == Some("transfer.completed") && event.data["id"] == 33286
    });
}

#[laravel::test(app = common::create)]
async fn a_missing_or_wrong_hash_is_rejected(app: Application) {
    let events = event::fake();

    app.post(WEBHOOK).body(PING).await.assert_unauthorized();
    app.post(WEBHOOK)
        .header("verif-hash", "wrong")
        .body(PING)
        .await
        .assert_unauthorized();
    app.post(WEBHOOK)
        .header("verif-hash", &WEBHOOK_HASH[..WEBHOOK_HASH.len() - 1])
        .body(PING)
        .await
        .assert_unauthorized();

    events.assert_nothing_dispatched();
}

#[laravel::test(app = common::create)]
async fn a_replayed_webhook_is_acknowledged_but_processed_once(app: Application) {
    let events = event::fake();

    for _ in 0..3 {
        app.post(WEBHOOK)
            .header("verif-hash", WEBHOOK_HASH)
            .body(PING)
            .await
            .assert_ok();
    }

    events.assert_dispatched_times::<WebhookReceived>(1);
}

#[laravel::test(app = common::create)]
async fn a_body_without_data_is_passed_whole(app: Application) {
    // Refund webhooks have no `event` or `data`.
    let events = event::fake();
    let refund = r#"{"id":99025,"AmountRefunded":100,"status":"completed","FlwRef":"4687213286"}"#;

    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body(refund)
        .await
        .assert_ok();

    events.assert_dispatched_where::<WebhookReceived>(|event| event.event.is_none() && event.data["id"] == 99025);
}

#[laravel::test(app = common::create)]
async fn oversized_and_malformed_bodies_are_rejected(app: Application) {
    let huge = format!(r#"{{"event":"x","data":"{}"}}"#, "a".repeat(300_000));

    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body(huge)
        .await
        .assert_status(413);
    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body("not json")
        .await
        .assert_status(400);
}

#[laravel::test(app = common::create)]
async fn a_charge_is_dispatched_only_after_the_api_confirms_it(app: Application) {
    let events = event::fake();
    let http = client::fake()
        .with(
            "api.flutterwave.com/v3/transactions/9001/verify",
            ok(transaction(9001, "order-1042", "successful", json!(5000), "NGN")),
        )
        .prevent_stray_requests();
    let body = charge_completed(9001, "order-1042", "successful", json!(5000), "NGN");

    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body(body)
        .await
        .assert_ok();

    http.assert_sent_count(1);
    events.assert_dispatched_where::<ChargeSucceeded>(|event| {
        event.transaction.id == 9001
            && event.transaction.reference == "order-1042"
            && event.transaction.amount == Money::major(5_000, Currency::Ngn).unwrap()
    });
}

#[laravel::test(app = common::create)]
async fn a_webhook_that_disagrees_with_the_api_is_ignored(app: Application) {
    let events = event::fake();
    // The webhook claims ₦5,000, but Flutterwave says ₦50 was paid.
    let _http = client::fake().with(
        "api.flutterwave.com/v3/transactions/9001/verify",
        ok(transaction(9001, "order-1042", "successful", json!(50), "NGN")),
    );
    let body = charge_completed(9001, "order-1042", "successful", json!(5000), "NGN");

    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body(body)
        .await
        .assert_ok();

    events.assert_dispatched::<WebhookReceived>();
    events.assert_not_dispatched::<ChargeSucceeded>();
}

#[laravel::test(app = common::create)]
async fn a_webhook_for_another_reference_is_ignored(app: Application) {
    let events = event::fake();
    let _http = client::fake().with(
        "api.flutterwave.com/v3/transactions/9001/verify",
        ok(transaction(9001, "someone-else", "successful", json!(5000), "NGN")),
    );
    let body = charge_completed(9001, "order-1042", "successful", json!(5000), "NGN");

    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body(body)
        .await
        .assert_ok();

    events.assert_not_dispatched::<ChargeSucceeded>();
}

#[laravel::test(app = common::create)]
async fn a_failed_charge_is_not_verified_or_dispatched(app: Application) {
    let events = event::fake();
    let http = client::fake();
    let body = charge_completed(9002, "order-1043", "failed", json!(5000), "NGN");

    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body(body)
        .await
        .assert_ok();

    http.assert_nothing_sent();
    events.assert_not_dispatched::<ChargeSucceeded>();
}

#[laravel::test(app = common::create)]
async fn a_transaction_flutterwave_doesnt_know_is_ignored_without_retries(app: Application) {
    let events = event::fake();
    let _http = client::fake().with(
        "api.flutterwave.com/*",
        client::response()
            .status(400)
            .json(json!({ "status": "error", "message": "No transaction was found for this id", "data": null })),
    );
    let body = charge_completed(1, "forged", "successful", json!(5000), "NGN");

    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body(body)
        .await
        .assert_ok();

    events.assert_not_dispatched::<ChargeSucceeded>();
}

#[laravel::test(app = common::create)]
async fn when_flutterwave_is_down_the_webhook_fails_and_can_be_retried(app: Application) {
    let events = event::fake();
    let body = charge_completed(9001, "order-1042", "successful", json!(5000), "NGN");

    {
        let _http = client::fake().with("api.flutterwave.com/*", client::failed_connection());
        app.post(WEBHOOK)
            .header("verif-hash", WEBHOOK_HASH)
            .body(body.clone())
            .await
            .assert_status(503);
    }
    events.assert_not_dispatched::<ChargeSucceeded>();

    let _http = client::fake().with(
        "api.flutterwave.com/v3/transactions/9001/verify",
        ok(transaction(9001, "order-1042", "successful", json!(5000), "NGN")),
    );
    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body(body)
        .await
        .assert_ok();

    events.assert_dispatched_times::<ChargeSucceeded>(1);
}

#[laravel::test(app = a_failing_listener_lets_flutterwave_retry_app)]
async fn a_failing_listener_lets_flutterwave_retry(app: Application) {
    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body(PING)
        .await
        .assert_server_error();
    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body(PING)
        .await
        .assert_server_error();
}

#[laravel::test(app = without_a_hash_there_is_no_webhook_route_app)]
async fn without_a_hash_there_is_no_webhook_route(app: Application) {
    app.post(WEBHOOK).body(PING).await.assert_not_found();
}

fn a_failing_listener_lets_flutterwave_retry_app() -> Application {
    common::configure()
        .with_events(|events, _| {
            events.listen(async |_event: Event<WebhookReceived>| -> laravel::Result<()> { Err(laravel::abort(500)) });
        })
        .create()
}

fn without_a_hash_there_is_no_webhook_route_app() -> Application {
    common::configure()
        .with_envs([("FLUTTERWAVE_WEBHOOK_HASH", "")])
        .create()
}

#[laravel::test(app = common::create)]
async fn a_legacy_format_charge_is_confirmed_and_dispatched(app: Application) {
    let events = event::fake();
    let http = client::fake()
        .with(
            "api.flutterwave.com/v3/transactions/10661987/verify",
            ok(transaction(10_661_987, "demo-abc", "successful", json!(100), "NGN")),
        )
        .prevent_stray_requests();

    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body(legacy_charge(10_661_987, "demo-abc", "successful", json!(100), "NGN"))
        .await
        .assert_ok();

    http.assert_sent_count(1);
    events.assert_dispatched_where::<WebhookReceived>(|event| {
        event.event.as_deref() == Some("CARD_TRANSACTION") && event.data["txRef"] == "demo-abc"
    });
    events.assert_dispatched_where::<ChargeSucceeded>(|event| {
        event.transaction.id == 10_661_987 && event.transaction.reference == "demo-abc"
    });
}

#[laravel::test(app = common::create)]
async fn a_legacy_format_charge_that_disagrees_with_the_api_is_ignored(app: Application) {
    let events = event::fake();
    let _http = client::fake().with(
        "api.flutterwave.com/v3/transactions/10661987/verify",
        ok(transaction(10_661_987, "demo-abc", "successful", json!(100), "NGN")),
    );

    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body(legacy_charge(
            10_661_987,
            "demo-abc",
            "successful",
            json!(99_999),
            "NGN",
        ))
        .await
        .assert_ok();

    events.assert_not_dispatched::<ChargeSucceeded>();
}

#[laravel::test(app = common::create)]
async fn a_forged_charge_does_not_block_the_genuine_webhook(app: Application) {
    let events = event::fake();
    let _http = client::fake().with(
        "api.flutterwave.com/v3/transactions/9001/verify",
        ok(transaction(9001, "order-1042", "successful", json!(5000), "NGN")),
    );

    // Someone with the hash sends a wrong amount first: ignored, and not remembered.
    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body(charge_completed(9001, "order-1042", "successful", json!(1), "NGN"))
        .await
        .assert_ok();
    events.assert_not_dispatched::<ChargeSucceeded>();

    // Flutterwave's genuine webhook for the same transaction is still processed.
    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body(charge_completed(9001, "order-1042", "successful", json!(5000), "NGN"))
        .await
        .assert_ok();
    events.assert_dispatched_times::<ChargeSucceeded>(1);
}
