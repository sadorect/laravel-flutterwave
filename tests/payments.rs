//! Tests for starting and verifying payments.

mod common;

use common::{ok, transaction};
use laravel::http::Method;
use laravel::http::client;
use laravel::testing::prelude::*;
use laravel_flutterwave::{Currency, Flutterwave, FlutterwaveError, InitializePayment, Money, TransactionStatus};
use serde_json::json;

fn naira(amount: u64) -> Money {
    Money::major(amount, Currency::Ngn).unwrap()
}

fn link(url: &str) -> serde_json::Value {
    json!({ "status": "success", "message": "Hosted Link", "data": { "link": url } })
}

#[laravel::test(app = common::create)]
async fn initializing_sends_the_amount_in_the_main_unit(app: Application) {
    let http = client::fake()
        .with(
            "api.flutterwave.com/v3/payments",
            link("https://checkout.flutterwave.com/v3/hosted/pay/flwlnk-abc"),
        )
        .prevent_stray_requests();
    let flutterwave = app.resolve::<Flutterwave>().await;

    let started = flutterwave
        .initialize(
            InitializePayment::new(
                "order-1042",
                "ada@example.com",
                Money::parse_major("5000.50", Currency::Ngn).unwrap(),
                "https://shop.example.com/callback",
            )
            .customer_name("Ada Lovelace")
            .payment_options(["card", "banktransfer"])
            .title("Shop")
            .meta(json!({ "order_id": 1042 })),
        )
        .await
        .unwrap();

    assert_eq!(
        started.link,
        "https://checkout.flutterwave.com/v3/hosted/pay/flwlnk-abc"
    );
    assert_eq!(started.reference, "order-1042");
    http.assert_sent(|request| {
        request.method() == Method::POST
            && request.url() == "https://api.flutterwave.com/v3/payments"
            && request.has_header("authorization", &format!("Bearer {}", common::SECRET_KEY))
            && request.data()["tx_ref"] == "order-1042"
            && request.data()["amount"] == json!(5000.5)
            && request.data()["currency"] == "NGN"
            && request.data()["redirect_url"] == "https://shop.example.com/callback"
            && request.data()["customer"]["email"] == "ada@example.com"
            && request.data()["customer"]["name"] == "Ada Lovelace"
            && request.data()["payment_options"] == "card,banktransfer"
            && request.data()["customizations"]["title"] == "Shop"
            && request.data()["meta"]["order_id"] == 1042
    });
}

#[laravel::test(app = common::create)]
async fn whole_amounts_are_sent_as_integers(app: Application) {
    let http = client::fake().with(
        "api.flutterwave.com/v3/payments",
        link("https://checkout.flutterwave.com/v3/hosted/pay/x"),
    );
    let flutterwave = app.resolve::<Flutterwave>().await;

    flutterwave
        .initialize(InitializePayment::new(
            "order-1",
            "ada@example.com",
            naira(7_500),
            "https://shop.example.com/cb",
        ))
        .await
        .unwrap();

    http.assert_sent(|request| request.data()["amount"] == json!(7500) && request.data()["amount"].is_u64());
}

#[laravel::test(app = common::create)]
async fn a_checkout_link_off_flutterwave_is_refused(app: Application) {
    let _http = client::fake().with("api.flutterwave.com/v3/payments", link("https://evil.example/pay"));
    let flutterwave = app.resolve::<Flutterwave>().await;

    let error = flutterwave
        .initialize(InitializePayment::new(
            "order-1",
            "ada@example.com",
            naira(100),
            "https://shop.example.com/cb",
        ))
        .await
        .unwrap_err();

    assert!(matches!(error, FlutterwaveError::InvalidResponse));
}

#[laravel::test(app = common::create)]
async fn invalid_requests_never_reach_flutterwave(app: Application) {
    let http = client::fake();
    let flutterwave = app.resolve::<Flutterwave>().await;
    let cb = "https://shop.example.com/cb";

    let cases = [
        InitializePayment::new("order 1", "ada@example.com", naira(100), cb),
        InitializePayment::new("", "ada@example.com", naira(100), cb),
        InitializePayment::new("order-1", "not-an-email", naira(100), cb),
        InitializePayment::new("order-1", "ada@example.com", naira(0), cb),
        InitializePayment::new("order-1", "ada@example.com", naira(100), "javascript:alert(1)"),
    ];
    for case in cases {
        assert!(flutterwave.initialize(case).await.is_err());
    }

    http.assert_nothing_sent();
}

#[laravel::test(app = common::create)]
async fn verify_payment_checks_status_amount_and_currency(app: Application) {
    let _http = client::fake().with(
        "api.flutterwave.com/v3/transactions/verify_by_reference*",
        ok(transaction(4_975_363, "order-1042", "successful", json!(1000), "NGN")),
    );
    let flutterwave = app.resolve::<Flutterwave>().await;

    let paid = flutterwave.verify_payment("order-1042", naira(1_000)).await.unwrap();
    assert_eq!(paid.id, 4_975_363);
    assert_eq!(paid.amount, naira(1_000));
    assert_eq!(paid.status, TransactionStatus::Successful);

    let short = flutterwave
        .verify_payment("order-1042", naira(1_500))
        .await
        .unwrap_err();
    assert!(matches!(short, FlutterwaveError::AmountMismatch { .. }));

    let cedis = Money::major(1_000, Currency::Ghs).unwrap();
    let wrong_currency = flutterwave.verify_payment("order-1042", cedis).await.unwrap_err();
    assert!(matches!(wrong_currency, FlutterwaveError::AmountMismatch { .. }));
}

#[laravel::test(app = common::create)]
async fn an_unpaid_transaction_is_refused(app: Application) {
    let _http = client::fake().with(
        "api.flutterwave.com/v3/transactions/verify_by_reference*",
        ok(transaction(5, "order-7", "failed", json!(100), "NGN")),
    );
    let flutterwave = app.resolve::<Flutterwave>().await;

    let error = flutterwave.verify_payment("order-7", naira(100)).await.unwrap_err();

    assert!(matches!(
        error,
        FlutterwaveError::NotPaid {
            status: TransactionStatus::Failed,
            ..
        }
    ));
}

#[laravel::test(app = common::create)]
async fn a_response_for_another_reference_is_refused(app: Application) {
    let _http = client::fake().with(
        "api.flutterwave.com/v3/transactions/verify_by_reference*",
        ok(transaction(5, "someone-else", "successful", json!(100), "NGN")),
    );
    let flutterwave = app.resolve::<Flutterwave>().await;

    let error = flutterwave.verify_payment("order-7", naira(100)).await.unwrap_err();

    assert!(matches!(error, FlutterwaveError::InvalidResponse));
}

#[laravel::test(app = common::create)]
async fn verify_by_id_uses_the_transaction_id(app: Application) {
    let http = client::fake().with(
        "api.flutterwave.com/v3/transactions/77/verify",
        ok(transaction(77, "order-9", "successful", json!(250.75), "NGN")),
    );
    let flutterwave = app.resolve::<Flutterwave>().await;

    let found = flutterwave.verify(77).await.unwrap();

    assert_eq!(found.amount, Money::parse_major("250.75", Currency::Ngn).unwrap());
    http.assert_sent(|request| {
        request.method() == Method::GET && request.url() == "https://api.flutterwave.com/v3/transactions/77/verify"
    });
}

#[laravel::test(app = common::create)]
async fn an_unknown_reference_is_not_found(app: Application) {
    let _http = client::fake().with(
        "api.flutterwave.com/v3/transactions/verify_by_reference*",
        client::response()
            .status(400)
            .json(json!({ "status": "error", "message": "No transaction was found for this id", "data": null })),
    );
    let flutterwave = app.resolve::<Flutterwave>().await;

    let error = flutterwave
        .verify_payment("order-404", Money::major(5, Currency::Ngn).unwrap())
        .await
        .unwrap_err();

    assert!(matches!(error, FlutterwaveError::TransactionNotFound(ref reference) if reference == "order-404"));
}

#[laravel::test(app = common::create)]
async fn flutterwave_errors_carry_its_message(app: Application) {
    let _http = client::fake().with(
        "api.flutterwave.com/v3/transactions/verify_by_reference*",
        client::response()
            .status(401)
            .json(json!({ "status": "error", "message": "Invalid authorization key", "data": null })),
    );
    let flutterwave = app.resolve::<Flutterwave>().await;

    let error = flutterwave.verify_by_reference("order-1").await.unwrap_err();

    assert!(matches!(
        error,
        FlutterwaveError::Api { status: 401, ref message } if message == "Invalid authorization key"
    ));
}
