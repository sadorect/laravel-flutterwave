//! Tests for subaccounts, split payments, plans, subscriptions and inline checkout.

mod common;

use common::{PUBLIC_KEY, ok};
use laravel::http::client;
use laravel::testing::prelude::*;
use laravel_flutterwave::{
    Commission, CreatePlan, CreateSubaccount, Currency, Flutterwave, FlutterwaveError, InitializePayment, Interval,
    Money, PaymentSplit, Percentage, SubscriptionStatus,
};
use serde_json::{Value, json};

const VENDOR: &str = "RS_235E8F4E92A4048B57EA29B0E1B8F78B";

fn naira(amount: u64) -> Money {
    Money::major(amount, Currency::Ngn).unwrap()
}

fn link() -> Value {
    ok(json!({ "link": "https://checkout.flutterwave.com/v3/hosted/pay/x" }))
}

fn payment() -> InitializePayment {
    InitializePayment::new(
        "order-1",
        "ada@example.com",
        naira(10_000),
        "https://shop.example.com/callback",
    )
}

#[laravel::test(app = common::create)]
async fn a_subaccount_is_created_with_a_fractional_commission(app: Application) {
    let http = client::fake().with(
        "api.flutterwave.com/v3/subaccounts",
        ok(json!({
            "id": 2181, "account_number": "0690000037", "account_bank": "044", "full_name": "Eternal Blue",
            "created_at": "2020-05-31T00:40:15.000Z", "split_type": "percentage", "split_value": 0.1,
            "subaccount_id": VENDOR, "bank_name": "ACCESS BANK NIGERIA",
        })),
    );
    let flutterwave = app.resolve::<Flutterwave>().await;

    let vendor = flutterwave
        .create_subaccount(CreateSubaccount::new(
            "Eternal Blue",
            "vendor@example.com",
            "044",
            "0690000037",
            "08000000000",
            "ng",
            Commission::Percentage(Percentage::whole(10).unwrap()),
        ))
        .await
        .unwrap();

    assert_eq!(vendor.code, VENDOR);
    assert_eq!(vendor.id, 2181);
    http.assert_sent(|request| {
        request.data()["split_type"] == "percentage"
            && request.data()["split_value"] == json!(0.1)
            && request.data()["country"] == "NG"
            && request.data()["business_email"] == "vendor@example.com"
    });
}

#[laravel::test(app = common::create)]
async fn a_payment_is_split_with_subaccounts(app: Application) {
    let http = client::fake().with("api.flutterwave.com/v3/payments", link());
    let flutterwave = app.resolve::<Flutterwave>().await;

    flutterwave
        .initialize(
            payment()
                .split(PaymentSplit::new(VENDOR).commission(Percentage::from_basis_points(1250).unwrap()))
                .split(PaymentSplit::new("RS_OTHER1").subaccount_gets(naira(3_000)).ratio(2)),
        )
        .await
        .unwrap();

    http.assert_sent(|request| {
        request.data()["subaccounts"]
            == json!([
                { "id": VENDOR, "transaction_charge_type": "percentage", "transaction_charge": 0.125 },
                { "id": "RS_OTHER1", "transaction_split_ratio": 2, "transaction_charge_type": "flat_subaccount", "transaction_charge": 3000 },
            ])
    });
}

#[laravel::test(app = common::create)]
async fn a_bad_split_never_reaches_flutterwave(app: Application) {
    let http = client::fake().prevent_stray_requests();
    let flutterwave = app.resolve::<Flutterwave>().await;

    for split in [
        PaymentSplit::new("not-a-code"),
        PaymentSplit::new(VENDOR).subaccount_gets(naira(20_000)),
        PaymentSplit::new(VENDOR).flat_commission(Money::major(5, Currency::Kes).unwrap()),
        PaymentSplit::new(VENDOR).ratio(0),
    ] {
        assert!(flutterwave.initialize(payment().split(split)).await.is_err());
    }
    http.assert_nothing_sent();
}

#[laravel::test(app = common::create)]
async fn a_plan_is_created_and_used_for_checkout(app: Application) {
    let http = client::fake()
        .with(
            "api.flutterwave.com/v3/payment-plans",
            ok(json!({
                "id": 52045, "name": "Pro", "amount": 5000, "interval": "monthly", "duration": 12,
                "status": "active", "currency": "NGN", "plan_token": "rpp_x", "created_at": "2026-12-08T09:16:42.000Z",
            })),
        )
        .with("api.flutterwave.com/v3/payments", link());
    let flutterwave = app.resolve::<Flutterwave>().await;

    let plan = flutterwave
        .create_plan(CreatePlan::new("Pro", naira(5_000), Interval::Monthly).charges(12))
        .await
        .unwrap();
    flutterwave
        .initialize(
            InitializePayment::new(
                "sub-1",
                "ada@example.com",
                plan.amount,
                "https://shop.example.com/callback",
            )
            .payment_plan(plan.id),
        )
        .await
        .unwrap();

    assert_eq!(plan.charges, Some(12));
    http.assert_sent(|request| {
        request.url() == "https://api.flutterwave.com/v3/payment-plans"
            && request.data()["interval"] == "monthly"
            && request.data()["amount"] == json!(5000)
            && request.data()["duration"] == json!(12)
    });
    http.assert_sent(|request| {
        request.url() == "https://api.flutterwave.com/v3/payments" && request.data()["payment_plan"] == json!(52045)
    });
}

#[laravel::test(app = common::create)]
async fn subscriptions_are_listed_for_one_customer_and_cancelled(app: Application) {
    let subscription = |id: u64, email: &str, plan: u64, status: &str| {
        json!({ "id": id, "amount": 5000, "customer": { "id": 1, "customer_email": email }, "plan": plan,
                "status": status, "created_at": "2026-12-08T10:00:00.000Z" })
    };
    let http = client::fake()
        .with(
            "api.flutterwave.com/v3/subscriptions?*",
            ok(json!([
                subscription(4147, "ada@example.com", 52045, "active"),
                // Whatever the filters do, other customers' and plans' subscriptions are dropped.
                subscription(4148, "someone@example.com", 52045, "active"),
                subscription(4149, "ada@example.com", 1, "active"),
            ])),
        )
        .with(
            "api.flutterwave.com/v3/subscriptions/4147/cancel",
            ok(subscription(4147, "ada@example.com", 52045, "cancelled")),
        );
    let flutterwave = app.resolve::<Flutterwave>().await;

    let found = flutterwave.subscriptions("ada@example.com", Some(52045)).await.unwrap();
    let cancelled = flutterwave.cancel_subscription(found[0].id).await.unwrap();

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].status, SubscriptionStatus::Active);
    assert_eq!(cancelled.status, SubscriptionStatus::Cancelled);
    http.assert_sent(|request| {
        request.url().ends_with("/v3/subscriptions/4147/cancel") && request.method() == laravel::http::Method::PUT
    });
}

#[laravel::test(app = common::create)]
async fn inline_checkout_needs_a_public_key(app: Application) {
    let flutterwave = app.resolve::<Flutterwave>().await;

    assert!(matches!(
        flutterwave.inline_checkout(&payment()),
        Err(FlutterwaveError::MissingPublicKey)
    ));
}

#[laravel::test(app = common::with_public_key)]
async fn inline_checkout_carries_the_public_key_only(app: Application) {
    let flutterwave = app.resolve::<Flutterwave>().await;

    let settings = flutterwave.inline_checkout(&payment()).unwrap();

    assert_eq!(settings["public_key"], PUBLIC_KEY);
    assert_eq!(settings["tx_ref"], "order-1");
    assert_eq!(settings["amount"], json!(10000));
    assert!(!settings.to_string().contains("FLWSECK"));
}
