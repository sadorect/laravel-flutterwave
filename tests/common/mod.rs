#![allow(dead_code, clippy::needless_pass_by_value)]

use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use laravel_flutterwave::FlutterwaveServiceProvider;
use serde_json::{Value, json};

pub const SECRET_KEY: &str = "FLWSECK_TEST-0123456789abcdef-X";
pub const WEBHOOK_HASH: &str = "a-long-random-webhook-hash-for-tests";
pub const WEBHOOK: &str = "/api/flutterwave/webhook";

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("FLUTTERWAVE_SECRET_KEY", SECRET_KEY),
            ("FLUTTERWAVE_WEBHOOK_HASH", WEBHOOK_HASH),
        ])
        .with_providers(|providers| {
            providers.add(FlutterwaveServiceProvider);
        })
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
