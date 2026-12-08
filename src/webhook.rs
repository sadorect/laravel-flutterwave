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

use crate::{Flutterwave, FlutterwaveConfig, FlutterwaveError, Money, Transaction};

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

    let successful = data.get("status").and_then(Value::as_str) == Some("successful");
    if is_charge(event.as_deref()) && successful {
        match charge_succeeded(flutterwave, &data).await? {
            Some(charge) => charge.dispatch().await?,
            None => return Ok(Handled::Unconfirmed),
        }
    }

    Ok(Handled::Done)
}

/// Whether an event reports a payment: `charge.completed`, or a legacy `…_TRANSACTION` type such
/// as `CARD_TRANSACTION` or `BANK_TRANSFER_TRANSACTION`.
fn is_charge(event: Option<&str>) -> bool {
    event.is_some_and(|event| event == "charge.completed" || event.ends_with("_TRANSACTION"))
}

/// Build [`ChargeSucceeded`] from a `charge.completed` payload, confirming it with the API.
///
/// Returns `None`, after reporting why, when the payload isn't a successful payment or doesn't
/// match the transaction at Flutterwave.
async fn charge_succeeded(flutterwave: &Flutterwave, data: &Value) -> laravel::Result<Option<ChargeSucceeded>> {
    if data.get("status").and_then(Value::as_str) != Some("successful") {
        return Ok(None);
    }
    let (Some(id), Some(reference)) = (
        data.get("id").and_then(Value::as_u64),
        data.get("tx_ref").or_else(|| data.get("txRef")).and_then(Value::as_str),
    ) else {
        tracing::warn!("A charge.completed webhook didn't have an id and tx_ref");
        return Ok(None);
    };
    let claimed = claimed_amount(data);

    let confirmed = match flutterwave.verify(id).await {
        Ok(transaction) => transaction,
        // Flutterwave is down or failing: fail so the webhook is retried later.
        Err(error @ (FlutterwaveError::Unavailable | FlutterwaveError::Api { status: 500.., .. })) => {
            return Err(error.into());
        }
        // Flutterwave doesn't know the transaction: a forged or mistaken webhook. Don't retry it.
        Err(error) => {
            tracing::warn!(%error, "Couldn't confirm a charge.completed webhook, so it was ignored");
            return Ok(None);
        }
    };

    if !confirmed.is_paid() || confirmed.reference != reference || claimed != Some(confirmed.amount) {
        tracing::warn!(
            reference = %confirmed.reference,
            confirmed_amount = %confirmed.amount,
            confirmed_status = %confirmed.status,
            "A charge.completed webhook doesn't match the transaction at Flutterwave, so it was ignored"
        );
        return Ok(None);
    }

    Ok(Some(ChargeSucceeded { transaction: confirmed }))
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
