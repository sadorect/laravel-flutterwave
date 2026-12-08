#![allow(dead_code, clippy::needless_pass_by_value)]

use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use laravel_flutterwave::FlutterwaveServiceProvider;
use serde_json::{Value, json};

pub const SECRET_KEY: &str = "FLWSECK_TEST-0123456789abcdef-X";
pub const WEBHOOK_HASH: &str = "a-long-random-webhook-hash-for-tests";
pub const WEBHOOK: &str = "/api/flutterwave/webhook";

pub fn configure() -> ApplicationBuilder {
    let builder = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        // Every setting is pinned, so a developer's own `.env` can't change the tests.
        .with_envs([
            ("FLUTTERWAVE_SECRET_KEY", SECRET_KEY),
            ("FLUTTERWAVE_PUBLIC_KEY", ""),
            ("FLUTTERWAVE_WEBHOOK_HASH", WEBHOOK_HASH),
            ("FLUTTERWAVE_WEBHOOK_ALLOWED_IPS", ""),
            ("FLUTTERWAVE_TRANSFERS_ENABLED", "false"),
            ("FLUTTERWAVE_TRANSFER_LIMITS", ""),
        ])
        .with_providers(|providers| {
            providers.add(FlutterwaveServiceProvider);
        });

    // With billing on, charge and subscription webhooks write to the database.
    #[cfg(feature = "billable")]
    let builder = builder.with_env("DATABASE_URL", "sqlite::memory:").refresh_database();

    builder
}

pub fn create() -> Application {
    configure().create()
}

/// A transaction as the verify endpoints return it. Amounts are in the main unit.
pub fn transaction(id: u64, reference: &str, status: &str, amount: Value, currency: &str) -> Value {
    json!({
        "id": id,
        "tx_ref": reference,
        "flw_ref": "FLW-MOCK-123",
        "amount": amount,
        "currency": currency,
        "charged_amount": amount,
        "status": status,
        "payment_type": "card",
        "created_at": "2026-12-08T10:00:00.000Z",
        "customer": { "email": "ada@example.com" },
        "meta": null,
    })
}

pub fn ok(data: Value) -> Value {
    json!({ "status": "success", "message": "ok", "data": data })
}

pub fn charge_completed(id: u64, reference: &str, status: &str, amount: Value, currency: &str) -> String {
    json!({
        "event": "charge.completed",
        "data": transaction(id, reference, status, amount, currency),
    })
    .to_string()
}

/// A charge webhook in Flutterwave's legacy format, as sent to accounts without v3 webhooks.
pub fn legacy_charge(id: u64, reference: &str, status: &str, amount: Value, currency: &str) -> String {
    json!({
        "id": id,
        "txRef": reference,
        "flwRef": "FLW-MOCK-123",
        "amount": amount,
        "charged_amount": amount,
        "status": status,
        "currency": currency,
        "customer": { "email": "ada@example.com" },
        "event.type": "CARD_TRANSACTION",
    })
    .to_string()
}

pub const PUBLIC_KEY: &str = "FLWPUBK_TEST-0123456789abcdef-X";

/// An application with transfers switched on, up to ₦100,000 each.
pub fn with_transfers() -> Application {
    configure()
        .with_envs([
            ("FLUTTERWAVE_TRANSFERS_ENABLED", "true"),
            ("FLUTTERWAVE_TRANSFER_LIMITS", "NGN 100000.00"),
        ])
        .create()
}

/// An application with a public key, for inline checkout.
pub fn with_public_key() -> Application {
    configure().with_envs([("FLUTTERWAVE_PUBLIC_KEY", PUBLIC_KEY)]).create()
}

/// A transfer as Flutterwave returns it.
pub fn transfer(id: u64, reference: &str, status: &str, amount: Value) -> Value {
    json!({
        "id": id,
        "account_number": "0690000040",
        "bank_code": "044",
        "full_name": "Alexis Sanchez",
        "created_at": "2026-12-08T10:00:00.000Z",
        "currency": "NGN",
        "debit_currency": "NGN",
        "amount": amount,
        "fee": 10.75,
        "status": status,
        "reference": reference,
        "meta": null,
        "narration": "Payout",
        "complete_message": "",
        "requires_approval": 0,
        "is_approved": 1,
        "bank_name": "ACCESS BANK NIGERIA",
    })
}
