//! Charging a saved card again, without checkout.
//!
//! A card payment gives Flutterwave a reusable token for the card. Fetch it with
//! [`Flutterwave::saved_card`] after a verified payment, store it, and charge the card later with
//! [`Flutterwave::charge_saved_card`], such as for "pay with your saved card" or your own
//! renewals.
//!
//! The token charges the customer's card, so treat it like a password: store it encrypted, never
//! log it, and only charge it as the customer agreed. It's a [`Secret`], which keeps it out of
//! logs and debug output, and it's never put on events, which may be queued.

use serde::Serialize;
use serde_json::Number;

use crate::client::{RawTransaction, is_flutterwave_url, validate_email, validate_reference};
use crate::{Card, Currency, Flutterwave, FlutterwaveError, Money, MoneyError, Secret, Transaction};

/// A card that can be charged again, from a verified card payment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedCard {
    /// The reusable token. Store it encrypted.
    pub token: Secret,
    /// The card's details, without the token.
    pub card: Card,
    /// The email address the card was paid with. Flutterwave charges the token only with it.
    pub email: String,
}

/// A request to charge a saved card.
#[derive(Debug, Clone)]
pub struct ChargeSavedCard {
    token: Secret,
    email: String,
    amount: Money,
    reference: String,
    redirect_url: String,
    narration: Option<String>,
}

impl ChargeSavedCard {
    /// Charge `amount` to the saved card, with your own unique `reference`.
    ///
    /// `email` must be the one the card was saved with. Flutterwave requires a `redirect_url`: if
    /// the bank asks the customer to authenticate, the charge comes back pending and they finish
    /// on a page that returns them there.
    #[must_use]
    pub fn new(
        token: Secret,
        email: impl Into<String>,
        amount: Money,
        reference: impl Into<String>,
        redirect_url: impl Into<String>,
    ) -> Self {
        Self {
            token,
            email: email.into(),
            amount,
            reference: reference.into(),
            redirect_url: redirect_url.into(),
            narration: None,
        }
    }

    /// The narration shown on the customer's statement.
    #[must_use]
    pub fn narration(mut self, narration: impl Into<String>) -> Self {
        self.narration = Some(narration.into());
        self
    }
}

/// The result of charging a saved card.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedCardCharge {
    /// The charge, as Flutterwave's API reports it.
    pub transaction: Transaction,
    /// When the bank wants the customer to authenticate the charge (such as 3-D Secure), the
    /// Flutterwave page to send them to. The charge stays pending until they do.
    pub authorization_url: Option<String>,
}

#[derive(Serialize)]
struct ChargeBody<'a> {
    token: &'a str,
    email: &'a str,
    currency: Currency,
    amount: Number,
    tx_ref: &'a str,
    redirect_url: &'a str,
    narration: &'a str,
}

impl Flutterwave {
    /// The reusable card from a paid card transaction.
    ///
    /// Fails with [`FlutterwaveError::NotPaid`] for an unpaid transaction, and with
    /// [`FlutterwaveError::InvalidField`] when it wasn't paid by a card Flutterwave can charge
    /// again.
    pub async fn saved_card(&self, transaction_id: u64) -> Result<SavedCard, FlutterwaveError> {
        let raw: RawTransaction = Self::send(
            self.get("/v3/transactions/{id}/verify")
                .url_parameters([("id", transaction_id.to_string())]),
        )
        .await?;
        if raw.id != transaction_id {
            return Err(FlutterwaveError::InvalidResponse);
        }
        let token = raw
            .card
            .as_ref()
            .and_then(|card| card.token.clone())
            .filter(|token| !token.is_empty());
        let card = raw.card.as_ref().map(crate::client::RawCard::card);
        let transaction: Transaction = raw.try_into()?;
        if !transaction.is_paid() {
            return Err(FlutterwaveError::NotPaid {
                reference: transaction.reference,
                status: transaction.status,
            });
        }

        match (token, card, transaction.customer_email) {
            (Some(token), Some(card), Some(email)) => Ok(SavedCard {
                token: Secret::new(token),
                card,
                email,
            }),
            _ => Err(FlutterwaveError::InvalidField("saved card")),
        }
    }

    /// Charge a saved card, without checkout.
    ///
    /// The answer comes straight from Flutterwave's API, so it can be trusted, but it may still
    /// be pending: fulfil the order only once [`Transaction::ensure_paid`] passes, or when the
    /// [`ChargeSucceeded`](crate::ChargeSucceeded) event arrives for its reference.
    ///
    /// When the bank wants the customer to authenticate, the charge is pending and
    /// [`SavedCardCharge::authorization_url`] is the page to send them to.
    pub async fn charge_saved_card(&self, charge: ChargeSavedCard) -> Result<SavedCardCharge, FlutterwaveError> {
        validate_reference(&charge.reference)?;
        validate_email(&charge.email)?;
        if charge.amount.is_zero() {
            return Err(FlutterwaveError::InvalidAmount(MoneyError::InvalidAmount));
        }
        let token = charge.token.expose().trim();
        if token.is_empty() || token.len() > 200 || token.chars().any(char::is_whitespace) {
            return Err(FlutterwaveError::InvalidField("card token"));
        }
        let redirect_url = charge.redirect_url.trim();
        if !redirect_url.starts_with("https://") && !redirect_url.starts_with("http://")
            || redirect_url.chars().any(char::is_whitespace)
        {
            return Err(FlutterwaveError::InvalidRedirectUrl);
        }
        let narration = charge.narration.as_deref().unwrap_or("Card payment");
        if narration.len() > 100 {
            return Err(FlutterwaveError::InvalidField("narration"));
        }

        let body = ChargeBody {
            token,
            email: charge.email.trim(),
            currency: charge.amount.currency(),
            amount: charge.amount.to_api(),
            tx_ref: &charge.reference,
            redirect_url,
            narration,
        };
        let raw: RawTransaction = Self::send(self.post("/v3/tokenized-charges").json(&body)).await?;
        if raw.tx_ref != charge.reference {
            return Err(FlutterwaveError::InvalidResponse);
        }
        let transaction: Transaction = raw.try_into()?;

        let authorization = &transaction.meta["authorization"];
        let authorization_url = match (authorization["mode"].as_str(), authorization["redirect"].as_str()) {
            (Some("redirect"), Some(url)) if is_flutterwave_url(url, self.is_test_mode()) => Some(url.to_owned()),
            (Some("redirect"), Some(_)) => return Err(FlutterwaveError::InvalidResponse),
            _ => None,
        };

        Ok(SavedCardCharge {
            transaction,
            authorization_url,
        })
    }
}
