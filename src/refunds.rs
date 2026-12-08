//! Refunds.

use serde::{Deserialize, Serialize};
use serde_json::Number;

use crate::{Currency, Flutterwave, FlutterwaveError, Money};

/// A refund's state at Flutterwave, grouped from its detailed status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum RefundStatus {
    /// Sent back to the customer, such as `completed` or `completed-momo`.
    Completed,
    /// Waiting to be processed, such as `pending-bank-transfer`.
    Pending,
    /// Being processed.
    Processing,
    /// A status this crate doesn't group yet.
    Other(String),
}

impl RefundStatus {
    fn from_detail(detail: &str) -> Self {
        let detail = detail.trim().to_ascii_lowercase();
        if detail == "completed" || detail.starts_with("completed-") {
            Self::Completed
        } else if detail == "pending" || detail.starts_with("pending-") {
            Self::Pending
        } else if detail == "processing" {
            Self::Processing
        } else {
            Self::Other(detail)
        }
    }
}

/// A refund.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refund {
    /// Flutterwave's id for the refund.
    pub id: u64,
    /// The id of the refunded transaction.
    pub transaction_id: u64,
    /// The amount refunded.
    pub amount: Money,
    /// Its state.
    pub status: RefundStatus,
    /// Flutterwave's detailed status, such as `completed-momo`.
    pub status_detail: String,
    /// Where the money goes, such as `payment_source`.
    pub destination: Option<String>,
    /// When it was created, as Flutterwave's ISO 8601 text.
    pub created_at: Option<String>,
}

#[derive(Deserialize)]
struct RawRefund {
    id: u64,
    amount_refunded: Number,
    status: String,
    #[serde(default)]
    destination: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
}

impl RawRefund {
    fn into_refund(self, transaction_id: u64, currency: Currency) -> Result<Refund, FlutterwaveError> {
        Ok(Refund {
            id: self.id,
            transaction_id,
            amount: Money::from_api(&self.amount_refunded, currency).map_err(|_| FlutterwaveError::InvalidResponse)?,
            status: RefundStatus::from_detail(&self.status),
            status_detail: self.status,
            destination: self.destination,
            created_at: self.created_at,
        })
    }
}

/// A request to refund a payment, in full or in part.
///
/// ```
/// use laravel_flutterwave::{CreateRefund, Currency, Money};
///
/// let full = CreateRefund::full(4_975_363);
/// let part = CreateRefund::partial(4_975_363, Money::major(500, Currency::Ngn).unwrap())
///     .comments("One item was out of stock");
/// ```
#[derive(Debug, Clone)]
pub struct CreateRefund {
    transaction_id: u64,
    amount: Option<Money>,
    comments: Option<String>,
}

impl CreateRefund {
    /// Refund the whole payment.
    ///
    /// Flutterwave refuses this after a partial refund ("Sum of total refunds cannot be greater
    /// than the charged amount"): refund the rest with [`CreateRefund::partial`].
    #[must_use]
    pub fn full(transaction_id: u64) -> Self {
        Self {
            transaction_id,
            amount: None,
            comments: None,
        }
    }

    /// Refund part of the payment.
    #[must_use]
    pub fn partial(transaction_id: u64, amount: Money) -> Self {
        Self {
            transaction_id,
            amount: Some(amount),
            comments: None,
        }
    }

    /// A note stored with the refund.
    #[must_use]
    pub fn comments(mut self, comments: impl Into<String>) -> Self {
        self.comments = Some(comments.into());
        self
    }
}

#[derive(Serialize)]
struct RefundBody<'a> {
    amount: Number,
    #[serde(skip_serializing_if = "Option::is_none")]
    comments: Option<&'a str>,
}

/// Flutterwave's smallest refund in a currency, where it documents one.
fn minimum_refund(currency: Currency) -> Option<Money> {
    match currency {
        Currency::Ngn => Some(Money::subunit(100 * 100, Currency::Ngn)),
        Currency::Kes => Some(Money::subunit(10 * 100, Currency::Kes)),
        _ => None,
    }
}

impl Flutterwave {
    /// Refund a payment, in full or in part.
    ///
    /// The transaction is verified first. A refund of an unpaid transaction, of more than was
    /// paid, in another currency, or below Flutterwave's minimum (₦100, KES 10) is refused before
    /// it reaches Flutterwave.
    pub async fn refund(&self, refund: CreateRefund) -> Result<Refund, FlutterwaveError> {
        let paid = self.verify(refund.transaction_id).await?;
        if !paid.is_paid() {
            return Err(FlutterwaveError::NotPaid {
                reference: paid.reference,
                status: paid.status,
            });
        }

        let amount = refund.amount.unwrap_or(paid.amount);
        if amount.is_zero() {
            return Err(FlutterwaveError::InvalidAmount(crate::MoneyError::InvalidAmount));
        }
        if amount.currency() != paid.amount.currency() {
            return Err(crate::MoneyError::CurrencyMismatch(amount.currency(), paid.amount.currency()).into());
        }
        if amount.subunits() > paid.amount.subunits() {
            return Err(FlutterwaveError::RefundExceedsPayment {
                requested: amount,
                paid: paid.amount,
            });
        }
        if let Some(minimum) = minimum_refund(amount.currency())
            && amount.subunits() < minimum.subunits()
        {
            return Err(FlutterwaveError::RefundBelowMinimum {
                requested: amount,
                minimum,
            });
        }

        let body = RefundBody {
            amount: amount.to_api(),
            comments: refund.comments.as_deref(),
        };
        let raw: RawRefund = Self::send(
            self.post("/v3/transactions/{id}/refund")
                .url_parameters([("id", refund.transaction_id.to_string())])
                .json(&body),
        )
        .await?;
        // The response's `tx_id` is an internal id, not the transaction id: test mode returned
        // 9905664 for transaction 10662113. So the refund is tied to the id it was asked for.
        let (refund_id, returned_amount) = (raw.id, raw.amount_refunded.to_string());
        raw.into_refund(refund.transaction_id, amount.currency())
            .inspect_err(|_| {
                tracing::warn!(refund_id, %returned_amount, "Couldn't read the amount of Flutterwave's refund");
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detailed_statuses_are_grouped() {
        assert_eq!(RefundStatus::from_detail("completed"), RefundStatus::Completed);
        assert_eq!(RefundStatus::from_detail("completed-momo"), RefundStatus::Completed);
        assert_eq!(
            RefundStatus::from_detail("pending-bank-transfer"),
            RefundStatus::Pending
        );
        assert_eq!(RefundStatus::from_detail("processing"), RefundStatus::Processing);
        assert_eq!(
            RefundStatus::from_detail("Reversed"),
            RefundStatus::Other("reversed".into())
        );
    }
}
