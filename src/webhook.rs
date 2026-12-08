//! The webhook route, and the events it dispatches.
//!
//! Flutterwave's v3 webhooks aren't signed. They carry the dashboard's secret hash, as is, in the
//! `verif-hash` header, with no timestamp and no event id. Anyone who learns the hash can send a
//! webhook that passes the check, and a captured webhook can be sent again. So this route treats
//! a webhook as a hint, never as proof of payment: [`ChargeSucceeded`] is dispatched only from the
//! transaction as Flutterwave's API reports it.

use std::net::IpAddr;

use laravel::cache;
use laravel::config::Section;
use laravel::event::Event;
use laravel::prelude::*;
use laravel::queue::Queueable;
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::{
    Flutterwave, FlutterwaveConfig, FlutterwaveError, Money, Subscription, Transaction, TransactionStatus, Transfer,
};

/// The header Flutterwave puts the dashboard's secret hash in.
pub const HASH_HEADER: &str = "verif-hash";

/// A webhook from Flutterwave that passed the `verif-hash` check, dispatched once per event.
///
/// The check only shows the sender knew the secret hash, so treat `data` as unconfirmed. Listen
/// for it to handle events this crate doesn't type yet, such as `transfer.completed`.
#[derive(Debug, Clone, Event, Queueable)]
pub struct WebhookReceived {
    /// The event name, such as `charge.completed`. For accounts on Flutterwave's legacy webhook
    /// format, it's the `event.type` field instead, such as `CARD_TRANSACTION`. Some webhooks,
    /// such as refund updates, have none.
    pub event: Option<String>,
    /// The event's `data` object, or the whole body when the webhook has no `data`.
    pub data: Value,
}

/// A payment succeeded, as confirmed with Flutterwave's API.
///
/// Dispatched for a `charge.completed` webhook (or a legacy-format `…_TRANSACTION` one) after the transaction was fetched from
/// Flutterwave's verify endpoint, reported as `successful`, and matched the webhook's reference,
/// amount and currency.
///
/// It doesn't know what your order should cost, so a listener must still compare the amount
/// with the order's own price before fulfilling it, with [`Transaction::ensure_paid`]:
///
/// ```ignore
/// #[listener(queued)]
/// pub async fn fulfil_order(event: Event<ChargeSucceeded>) -> laravel::Result<()> {
///     let order = Order::find_by_reference(&event.transaction.reference).await?;
///     event.transaction.ensure_paid(order.total())?;
///     order.mark_paid().await
/// }
/// ```
#[derive(Debug, Clone, Event, Queueable)]
pub struct ChargeSucceeded {
    /// The paid transaction, as Flutterwave's API reports it.
    pub transaction: Transaction,
}

/// A payment failed, as confirmed with Flutterwave's API.
///
/// Dispatched for a charge webhook with status `failed` once the verify endpoint reports the
/// same transaction as failed. Use it to tell the customer, or to retry a renewal.
#[derive(Debug, Clone, Event, Queueable)]
pub struct ChargeFailed {
    /// The failed transaction, as Flutterwave's API reports it.
    pub transaction: Transaction,
}

/// A transfer finished, successfully or not, as confirmed with Flutterwave's API.
///
/// Dispatched for a `transfer.completed` webhook (or a legacy `Transfer` one) once the transfer,
/// fetched from Flutterwave, has finished with the status the webhook reports.
#[derive(Debug, Clone, Event, Queueable)]
pub struct TransferSettled {
    /// The transfer, as Flutterwave's API reports it.
    pub transfer: Transfer,
}

/// A subscription changed, such as being cancelled, as confirmed with Flutterwave's API.
///
/// Dispatched for a `subscription.*` webhook once the customer's subscriptions, fetched from
/// Flutterwave, include it with the status the webhook reports. With the `billable` feature,
/// the stored subscription is updated before this is dispatched.
#[derive(Debug, Clone, Event, Queueable)]
pub struct SubscriptionChanged {
    /// The webhook, such as `subscription.cancelled`.
    pub event: String,
    /// The subscription, as Flutterwave's API reports it.
    pub subscription: Subscription,
}

/// `POST /api/flutterwave/webhook`: receive a webhook from Flutterwave.
///
/// Registered only when `FLUTTERWAVE_WEBHOOK_HASH` is set. The route:
///
/// 1. Rejects bodies over `FLUTTERWAVE_WEBHOOK_MAX_BYTES`, and sources outside
///    `FLUTTERWAVE_WEBHOOK_ALLOWED_IPS` when it's set.
/// 2. Compares the `verif-hash` header with the secret hash in constant time, and answers `401`
///    if it's missing or wrong.
/// 3. Remembers each event so a retried or replayed webhook is acknowledged but not processed
///    twice.
/// 4. Dispatches [`WebhookReceived`], then, for `charge.completed`, [`ChargeSucceeded`] once the
///    payment is confirmed with the API.
///
/// If a listener fails or Flutterwave can't be reached, the event is forgotten and the route
/// answers `500`, so Flutterwave retries it (when retries are on in the dashboard).
pub async fn webhook(
    config: Section<FlutterwaveConfig>,
    flutterwave: Inject<Flutterwave>,
    request: Request,
) -> laravel::Result<Response> {
    if !source_allowed(&config.webhook_allowed_ips, request.ip()) {
        tracing::warn!(ip = %request.ip(), "Rejected a Flutterwave webhook from an address that isn't allowed");
        return Ok(StatusCode::FORBIDDEN.into_response());
    }

    let Some(body) = request.content() else {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    };
    if body.len() > config.webhook_max_bytes {
        return Ok(StatusCode::PAYLOAD_TOO_LARGE.into_response());
    }

    if !hash_matches(&config, request.header(HASH_HEADER)) {
        // Never log the body or the header: only that it failed.
        tracing::warn!("Rejected a Flutterwave webhook with a missing or wrong verif-hash");
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }

    let Ok(Value::Object(mut payload)) = serde_json::from_slice::<Value>(body) else {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    };
    // v3 webhooks name the event in `event`; the legacy format, still the default for many
    // accounts, names it in `event.type` and has no `data` wrapper.
    let event = payload
        .get("event")
        .or_else(|| payload.get("event.type"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let data = match payload.remove("data") {
        Some(data) => data,
        None => Value::Object(payload),
    };

    let key = replay_key(event.as_deref(), &data, body);
    if !cache::add(&key, true, config.webhook_replay_ttl).await? {
        tracing::info!(event = ?event, "Ignored a Flutterwave webhook that was already processed");
        return Ok(StatusCode::OK.into_response());
    }

    match handle(&flutterwave, event, data).await {
        Ok(Handled::Done) => {}
        // A charge the API didn't confirm isn't remembered, so a forged webhook can't use up the
        // replay key of the genuine one that follows.
        Ok(Handled::Unconfirmed) => {
            cache::forget(&key).await?;
        }
        Err(error) => {
            // Let Flutterwave's retry try again.
            cache::forget(&key).await?;
            return Err(error);
        }
    }

    Ok(StatusCode::OK.into_response())
}

fn hash_matches(config: &FlutterwaveConfig, header: Option<&str>) -> bool {
    match (&config.webhook_hash, header) {
        (Some(expected), Some(given)) if !expected.is_empty() => {
            bool::from(expected.expose().as_bytes().ct_eq(given.trim().as_bytes()))
        }
        _ => false,
    }
}

/// What became of a webhook with the right hash.
enum Handled {
    /// Processed, and remembered so a replay is ignored.
    Done,
    /// A successful charge that Flutterwave's API didn't confirm, so it was ignored.
    Unconfirmed,
}

async fn handle(flutterwave: &Flutterwave, event: Option<String>, data: Value) -> laravel::Result<Handled> {
    WebhookReceived {
        event: event.clone(),
        data: data.clone(),
    }
    .dispatch()
    .await?;

    let status = data.get("status").and_then(Value::as_str).unwrap_or_default();
    let name = event.as_deref().unwrap_or_default();
    let confirmed = if is_charge(event.as_deref()) && status == "successful" {
        match confirm_charge(flutterwave, &data, &TransactionStatus::Successful).await? {
            Some(transaction) => {
                #[cfg(feature = "billable")]
                crate::billable::charge_succeeded(&transaction, claimed_plan(&data)).await?;
                ChargeSucceeded { transaction }.dispatch().await?;
                true
            }
            None => false,
        }
    } else if is_charge(event.as_deref()) && status == "failed" {
        match confirm_charge(flutterwave, &data, &TransactionStatus::Failed).await? {
            Some(transaction) => {
                ChargeFailed { transaction }.dispatch().await?;
                true
            }
            None => false,
        }
    } else if name == "transfer.completed" || name == "Transfer" {
        match confirm_transfer(flutterwave, &data).await? {
            Some(transfer) => {
                TransferSettled { transfer }.dispatch().await?;
                true
            }
            None => false,
        }
    } else if name.starts_with("subscription.") {
        match confirm_subscription(flutterwave, &data).await? {
            Some(subscription) => {
                #[cfg(feature = "billable")]
                crate::billable::subscription_changed(&subscription).await?;
                SubscriptionChanged {
                    event: name.to_owned(),
                    subscription,
                }
                .dispatch()
                .await?;
                true
            }
            None => false,
        }
    } else {
        true
    };

    Ok(if confirmed { Handled::Done } else { Handled::Unconfirmed })
}

/// Whether an event reports a payment: `charge.completed`, or a legacy `…_TRANSACTION` type such
/// as `CARD_TRANSACTION` or `BANK_TRANSFER_TRANSACTION`.
fn is_charge(event: Option<&str>) -> bool {
    event.is_some_and(|event| event == "charge.completed" || event.ends_with("_TRANSACTION"))
}

/// Decide what an API error means for a webhook: Flutterwave being down or failing is retried
/// later (`Err`); anything else, such as an unknown id, means the webhook is ignored (`Ok`).
fn retry_or_ignore(error: FlutterwaveError, what: &str) -> laravel::Result<()> {
    match error {
        FlutterwaveError::Unavailable | FlutterwaveError::Api { status: 500.., .. } => Err(error.into()),
        error => {
            tracing::warn!(%error, "Couldn't confirm a Flutterwave {what} webhook, so it was ignored");
            Ok(())
        }
    }
}

/// The transaction a charge webhook is about, if Flutterwave's API confirms it has `expected`
/// status, the same reference and, for a successful one, the same amount and currency.
///
/// Returns `None`, after reporting why, when it doesn't.
async fn confirm_charge(
    flutterwave: &Flutterwave,
    data: &Value,
    expected: &TransactionStatus,
) -> laravel::Result<Option<Transaction>> {
    let (Some(id), Some(reference)) = (
        data.get("id").and_then(Value::as_u64),
        data.get("tx_ref").or_else(|| data.get("txRef")).and_then(Value::as_str),
    ) else {
        tracing::warn!("A charge webhook didn't have an id and tx_ref");
        return Ok(None);
    };

    let confirmed = match flutterwave.verify(id).await {
        Ok(transaction) => transaction,
        Err(error) => return retry_or_ignore(error, "charge").map(|()| None),
    };

    let amount_matches = *expected != TransactionStatus::Successful || claimed_amount(data) == Some(confirmed.amount);
    if &confirmed.status != expected || confirmed.reference != reference || !amount_matches {
        tracing::warn!(
            reference = %confirmed.reference,
            confirmed_amount = %confirmed.amount,
            confirmed_status = %confirmed.status,
            "A charge webhook doesn't match the transaction at Flutterwave, so it was ignored"
        );
        return Ok(None);
    }

    Ok(Some(confirmed))
}

/// The payment plan a charge webhook says it's for, if any. Unconfirmed: billing only uses it
/// together with a confirmed transaction from the same customer, for the plan's amount.
#[cfg_attr(not(feature = "billable"), allow(dead_code))]
fn claimed_plan(data: &Value) -> Option<u64> {
    let plan = data.get("payment_plan").or_else(|| data.get("paymentPlan"))?;
    plan.as_u64()
        .or_else(|| plan.as_str().and_then(|text| text.trim().parse().ok()))
        .filter(|plan| *plan > 0)
}

/// The transfer a webhook is about, if Flutterwave's API reports it finished with the status the
/// webhook claims.
async fn confirm_transfer(flutterwave: &Flutterwave, data: &Value) -> laravel::Result<Option<Transfer>> {
    // v3 sends the transfer as `data`; the legacy format nests it under `transfer`.
    let data = data
        .get("transfer")
        .filter(|transfer| transfer.is_object())
        .unwrap_or(data);
    let Some(id) = data.get("id").and_then(Value::as_u64) else {
        tracing::warn!("A transfer webhook didn't have an id");
        return Ok(None);
    };
    let claimed = data.get("status").and_then(Value::as_str).unwrap_or_default();

    let confirmed = match flutterwave.verify_transfer(id).await {
        Ok(transfer) => transfer,
        Err(error) => return retry_or_ignore(error, "transfer").map(|()| None),
    };

    if !confirmed.status.is_final() || !confirmed.status.to_string().eq_ignore_ascii_case(claimed) {
        tracing::warn!(
            reference = %confirmed.reference,
            confirmed_status = %confirmed.status,
            "A transfer webhook doesn't match the transfer at Flutterwave, so it was ignored"
        );
        return Ok(None);
    }

    Ok(Some(confirmed))
}

/// The subscription a webhook is about, if the customer's subscriptions at Flutterwave include
/// it with the status the webhook claims.
async fn confirm_subscription(flutterwave: &Flutterwave, data: &Value) -> laravel::Result<Option<Subscription>> {
    let id = data.get("id").and_then(Value::as_u64);
    let email = data
        .get("customer")
        .and_then(|customer| customer.get("customer_email").or_else(|| customer.get("email")))
        .or_else(|| data.get("customer_email"))
        .and_then(Value::as_str);
    let (Some(id), Some(email)) = (id, email) else {
        tracing::warn!("A subscription webhook didn't have an id and customer email");
        return Ok(None);
    };
    let claimed = data.get("status").and_then(Value::as_str).unwrap_or_default();

    let subscriptions = match flutterwave.subscriptions(email, None).await {
        Ok(subscriptions) => subscriptions,
        Err(error) => return retry_or_ignore(error, "subscription").map(|()| None),
    };
    let Some(confirmed) = subscriptions.into_iter().find(|subscription| subscription.id == id) else {
        tracing::warn!("A subscription webhook is for a subscription Flutterwave doesn't list, so it was ignored");
        return Ok(None);
    };
    if !confirmed.status.as_str().eq_ignore_ascii_case(claimed) {
        tracing::warn!(
            confirmed_status = confirmed.status.as_str(),
            "A subscription webhook doesn't match the subscription at Flutterwave, so it was ignored"
        );
        return Ok(None);
    }

    Ok(Some(confirmed))
}

/// The amount and currency a webhook claims, if it has both.
fn claimed_amount(data: &Value) -> Option<Money> {
    let currency = data.get("currency")?.as_str()?.parse().ok()?;
    match data.get("amount")? {
        Value::Number(number) => Money::from_api(number, currency).ok(),
        _ => None,
    }
}

/// The cache key that identifies an event, so the same event is processed once.
///
/// Flutterwave doesn't send an event id, so the event name is combined with the id and status of
/// the object it's about: a pending payment that later succeeds is processed both times. When
/// there's no id, the whole body is used.
fn replay_key(event: Option<&str>, data: &Value, body: &[u8]) -> String {
    let id = match data.get("id") {
        Some(Value::Number(id)) => Some(id.to_string()),
        Some(Value::String(id)) if !id.is_empty() => Some(id.clone()),
        _ => None,
    };

    let mut hasher = Sha256::new();
    match id {
        Some(id) => {
            hasher.update(event.unwrap_or_default().as_bytes());
            hasher.update(b"\n");
            hasher.update(id.as_bytes());
            hasher.update(b"\n");
            hasher.update(
                data.get("status")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .as_bytes(),
            );
        }
        None => hasher.update(body),
    }

    format!("flutterwave:webhook:{}", hex::encode(hasher.finalize()))
}

fn source_allowed(allowed: &[String], ip: IpAddr) -> bool {
    allowed.is_empty() || allowed.iter().any(|entry| entry.trim().parse::<IpAddr>() == Ok(ip))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn charge_events_in_both_formats_are_recognised() {
        assert!(is_charge(Some("charge.completed")));
        assert!(is_charge(Some("CARD_TRANSACTION")));
        assert!(is_charge(Some("BANK_TRANSFER_TRANSACTION")));
        assert!(!is_charge(Some("transfer.completed")));
        assert!(!is_charge(Some("Transfer")));
        assert!(!is_charge(None));
    }

    #[test]
    fn the_replay_key_uses_the_event_id_and_status() {
        let key = |event: &str, data: Value| replay_key(Some(event), &data, b"");

        let first = key("charge.completed", json!({"id": 7, "status": "successful"}));
        let retried = key("charge.completed", json!({"id": 7, "status": "successful", "extra": 1}));
        let pending = key("charge.completed", json!({"id": 7, "status": "pending"}));
        let other_id = key("charge.completed", json!({"id": 8, "status": "successful"}));
        let other_event = key("transfer.completed", json!({"id": 7, "status": "successful"}));

        assert_eq!(first, retried);
        assert_ne!(first, pending);
        assert_ne!(first, other_id);
        assert_ne!(first, other_event);
    }

    #[test]
    fn without_an_id_the_body_is_the_key() {
        let a = replay_key(None, &json!({}), b"{\"a\":1}");
        let b = replay_key(None, &json!({}), b"{\"a\":2}");

        assert_ne!(a, b);
        assert!(a.starts_with("flutterwave:webhook:"));
    }

    #[test]
    fn an_empty_allow_list_accepts_every_source() {
        let ip: IpAddr = "203.0.113.7".parse().unwrap();

        assert!(source_allowed(&[], ip));
        assert!(source_allowed(&[" 203.0.113.7 ".into()], ip));
        assert!(!source_allowed(&["198.51.100.1".into()], ip));
        assert!(!source_allowed(&["not an ip".into()], ip));
    }
}
