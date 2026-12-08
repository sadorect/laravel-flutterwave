//! Tests for Cashier-style billing with stored subscriptions.

#![cfg(feature = "billable")]

mod common;

use common::{WEBHOOK, WEBHOOK_HASH, ok, transaction};
use laravel::http::client::{self, HttpFake};
use laravel::testing::prelude::*;
use laravel_flutterwave::billable::INCOMPLETE;
use laravel_flutterwave::{Billable, BillingError, Flutterwave, FlutterwaveSubscription};
use serde_json::{Value, json};

const PLAN: u64 = 52045;

struct User {
    id: i64,
    email: String,
}

impl Billable for User {
    const BILLABLE_TYPE: &'static str = "users";

    fn billable_id(&self) -> i64 {
        self.id
    }

    fn billing_email(&self) -> String {
        self.email.clone()
    }
}

fn ada() -> User {
    User {
        id: 1,
        email: "Ada@Example.com".into(),
    }
}

fn plan(status: &str) -> Value {
    ok(json!({
        "id": PLAN, "name": "Pro", "amount": 5000, "interval": "monthly", "duration": 0,
        "status": status, "currency": "NGN", "plan_token": "rpp_x", "created_at": "2026-12-08T09:00:00.000Z",
    }))
}

fn subscription(id: u64, status: &str) -> Value {
    json!({ "id": id, "amount": 5000, "customer": { "id": 1, "customer_email": "ada@example.com" },
            "plan": PLAN, "status": status, "created_at": "2026-12-08T10:00:00.000Z" })
}

/// The API as checkout and the first payment's confirmation need it.
fn flutterwave_api(reference_paid: &str, amount: u64) -> HttpFake {
    let mut paid = transaction(9100, reference_paid, "successful", json!(amount), "NGN");
    paid["customer"]["email"] = json!("ada@example.com");
    client::fake()
        .with("api.flutterwave.com/v3/payment-plans/52045", plan("active"))
        .with(
            "api.flutterwave.com/v3/payments",
            ok(json!({ "link": "https://checkout.flutterwave.com/v3/hosted/pay/x" })),
        )
        .with("api.flutterwave.com/v3/transactions/9100/verify", ok(paid))
}

async fn deliver(app: &Application, body: Value) {
    app.post(WEBHOOK)
        .header("verif-hash", WEBHOOK_HASH)
        .body(body.to_string())
        .await
        .assert_ok();
}

fn charge(id: u64, reference: &str, amount: u64, plan: Option<u64>) -> Value {
    json!({
        "event": "charge.completed",
        "data": {
            "id": id, "tx_ref": reference, "amount": amount, "currency": "NGN", "status": "successful",
            "payment_plan": plan, "customer": { "email": "ada@example.com" },
        },
    })
}

/// Start a checkout, and return the reference it was given.
async fn checkout(app: &Application) -> String {
    let flutterwave = app.resolve::<Flutterwave>().await;
    ada()
        .billing()
        .subscribe("default", PLAN)
        .checkout(&flutterwave, "https://shop.example.com/billing")
        .await
        .unwrap()
        .reference
}

#[laravel::test(app = common::create)]
async fn checkout_stores_an_incomplete_subscription_that_the_first_payment_activates(app: Application) {
    // The reference is random, so the confirmation is faked once it's known.
    let http = flutterwave_api("unknown-yet", 5000);
    let reference = checkout(&app).await;

    let stored = ada().billing().subscription("default").await.unwrap().unwrap();
    assert_eq!(stored.status, INCOMPLETE);
    assert_eq!(stored.email, "ada@example.com");
    assert_eq!(stored.price().unwrap().to_string(), "NGN 5000.00");
    assert!(!ada().billing().subscribed("default").await.unwrap());
    http.assert_sent(|request| {
        request.data()["payment_plan"] == json!(PLAN) && request.data()["tx_ref"] == reference.as_str()
    });

    let _http = flutterwave_api(&reference, 5000);
    deliver(&app, charge(9100, &reference, 5000, Some(PLAN))).await;

    let stored = ada().billing().subscription("default").await.unwrap().unwrap();
    assert!(stored.valid());
    assert_eq!(stored.last_transaction_id, Some(9100));
    assert!(ada().billing().subscribed_to_plan("default", PLAN).await.unwrap());
}

#[laravel::test(app = common::create)]
async fn a_first_payment_below_the_plans_price_doesnt_activate(app: Application) {
    let _http = flutterwave_api("unknown-yet", 5000);
    let reference = checkout(&app).await;

    let _http = flutterwave_api(&reference, 50);
    deliver(&app, charge(9100, &reference, 50, Some(PLAN))).await;

    assert!(!ada().billing().subscribed("default").await.unwrap());
}

#[laravel::test(app = common::create)]
async fn a_second_subscription_with_the_same_name_is_refused(app: Application) {
    let _http = flutterwave_api("unknown-yet", 5000);
    let reference = checkout(&app).await;
    let _http = flutterwave_api(&reference, 5000);
    deliver(&app, charge(9100, &reference, 5000, Some(PLAN))).await;
    let flutterwave = app.resolve::<Flutterwave>().await;

    let error = ada()
        .billing()
        .subscribe("default", PLAN)
        .checkout(&flutterwave, "https://shop.example.com/billing")
        .await
        .unwrap_err();

    assert!(matches!(error, BillingError::AlreadySubscribed(_)));
}

#[laravel::test(app = common::create)]
async fn an_inactive_plan_cant_be_subscribed_to(app: Application) {
    let _http = client::fake().with("api.flutterwave.com/v3/payment-plans/52045", plan("cancelled"));
    let flutterwave = app.resolve::<Flutterwave>().await;

    let error = ada()
        .billing()
        .subscribe("default", PLAN)
        .checkout(&flutterwave, "https://shop.example.com/billing")
        .await
        .unwrap_err();

    assert!(matches!(error, BillingError::InactivePlan));
}

#[laravel::test(app = common::create)]
async fn renewals_are_recorded_only_for_the_plans_price(app: Application) {
    let _http = flutterwave_api("unknown-yet", 5000);
    let reference = checkout(&app).await;
    let _http = flutterwave_api(&reference, 5000);
    deliver(&app, charge(9100, &reference, 5000, Some(PLAN))).await;

    let mut renewal = transaction(9200, "flw-renewal-1", "successful", json!(5000), "NGN");
    renewal["customer"]["email"] = json!("ada@example.com");
    let mut short = transaction(9201, "flw-renewal-2", "successful", json!(10), "NGN");
    short["customer"]["email"] = json!("ada@example.com");
    let _http = client::fake()
        .with("api.flutterwave.com/v3/transactions/9200/verify", ok(renewal))
        .with("api.flutterwave.com/v3/transactions/9201/verify", ok(short));

    deliver(&app, charge(9201, "flw-renewal-2", 10, Some(PLAN))).await;
    assert_eq!(
        ada()
            .billing()
            .subscription("default")
            .await
            .unwrap()
            .unwrap()
            .last_transaction_id,
        Some(9100)
    );

    deliver(&app, charge(9200, "flw-renewal-1", 5000, Some(PLAN))).await;
    assert_eq!(
        ada()
            .billing()
            .subscription("default")
            .await
            .unwrap()
            .unwrap()
            .last_transaction_id,
        Some(9200)
    );
}

#[laravel::test(app = common::create)]
async fn cancelling_finds_the_subscription_at_flutterwave(app: Application) {
    let _http = flutterwave_api("unknown-yet", 5000);
    let reference = checkout(&app).await;
    let _http = flutterwave_api(&reference, 5000);
    deliver(&app, charge(9100, &reference, 5000, Some(PLAN))).await;

    let http = client::fake()
        .with(
            "api.flutterwave.com/v3/subscriptions?*",
            ok(json!([subscription(4100, "cancelled"), subscription(4147, "active")])),
        )
        .with(
            "api.flutterwave.com/v3/subscriptions/4147/cancel",
            ok(subscription(4147, "cancelled")),
        );
    let flutterwave = app.resolve::<Flutterwave>().await;
    let mut stored = ada().billing().subscription("default").await.unwrap().unwrap();

    stored.cancel(&flutterwave).await.unwrap();

    assert!(stored.cancelled());
    assert_eq!(stored.subscription_id, Some(4147));
    assert!(!ada().billing().subscribed("default").await.unwrap());
    http.assert_sent(|request| request.url().ends_with("/v3/subscriptions/4147/cancel"));
}

#[laravel::test(app = common::create)]
async fn an_incomplete_subscription_cant_be_cancelled(app: Application) {
    let _http = flutterwave_api("unknown-yet", 5000);
    checkout(&app).await;
    let flutterwave = app.resolve::<Flutterwave>().await;
    let mut stored = ada().billing().subscription("default").await.unwrap().unwrap();

    assert!(matches!(
        stored.cancel(&flutterwave).await,
        Err(BillingError::Incomplete)
    ));
}

#[laravel::test(app = common::create)]
async fn a_confirmed_cancellation_webhook_updates_the_stored_subscription(app: Application) {
    let _http = flutterwave_api("unknown-yet", 5000);
    let reference = checkout(&app).await;
    let _http = flutterwave_api(&reference, 5000);
    deliver(&app, charge(9100, &reference, 5000, Some(PLAN))).await;

    let _http = client::fake().with(
        "api.flutterwave.com/v3/subscriptions?*",
        ok(json!([subscription(4147, "cancelled")])),
    );
    deliver(
        &app,
        json!({ "event": "subscription.cancelled", "data": subscription(4147, "cancelled") }),
    )
    .await;

    let stored: FlutterwaveSubscription = ada().billing().subscription("default").await.unwrap().unwrap();
    assert!(stored.cancelled());
    assert_eq!(stored.subscription_id, Some(4147));
}

#[laravel::test(app = common::create)]
async fn another_users_payment_never_activates_a_subscription(app: Application) {
    let _http = flutterwave_api("unknown-yet", 5000);
    checkout(&app).await;

    // A renewal-looking charge from someone else, for the same plan and price.
    let mut other = transaction(9300, "flw-other", "successful", json!(5000), "NGN");
    other["customer"]["email"] = json!("mallory@example.com");
    let _http = client::fake().with("api.flutterwave.com/v3/transactions/9300/verify", ok(other));
    deliver(&app, charge(9300, "flw-other", 5000, Some(PLAN))).await;

    let stored = ada().billing().subscription("default").await.unwrap().unwrap();
    assert_eq!(stored.status, INCOMPLETE);
    assert_eq!(stored.last_transaction_id, None);
}
