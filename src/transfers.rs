//! Sending money out: banks, account lookup and transfers.
//!
//! Transfers move money out of your Flutterwave balance, so they get extra guards:
//!
//! - They're off until `FLUTTERWAVE_TRANSFERS_ENABLED=true`.
//! - `FLUTTERWAVE_TRANSFER_LIMITS` caps each transfer per currency.
//! - Every transfer needs your own unique reference, so a retried request can't pay twice:
//!   Flutterwave refuses a second transfer with the same reference.
//! - Flutterwave itself only accepts transfers from IP addresses whitelisted in the dashboard
//!   (Settings > Whitelisted IP addresses), so a leaked secret key can't send money from
//!   anywhere else.

use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use crate::client::{validate_account, validate_reference};
use crate::{Currency, Flutterwave, FlutterwaveConfig, FlutterwaveError, Money, MoneyError};

/// A bank Flutterwave can pay into.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bank {
    /// Flutterwave's id for the bank.
    pub id: u64,
    /// The bank code to send transfers to, such as `044`.
    pub code: String,
    /// The bank's name.
    pub name: String,
}

/// An account number checked with the bank.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedAccount {
    /// The account number.
    pub account_number: String,
    /// The account holder's name, as the bank has it.
    pub account_name: String,
}

/// A request to send money to a bank account.
#[derive(Debug, Clone)]
pub struct InitiateTransfer {
    bank_code: String,
    account_number: String,
    amount: Money,
    reference: String,
    narration: Option<String>,
    beneficiary_name: Option<String>,
}

impl InitiateTransfer {
    /// Send `amount` to the account at the bank with `bank_code`.
    ///
    /// `reference` is your unique id for this payout, such as `payout-1042`. Flutterwave refuses
    /// a second transfer with the same reference, so a retry can never pay twice.
    #[must_use]
    pub fn new(
        bank_code: impl Into<String>,
        account_number: impl Into<String>,
        amount: Money,
        reference: impl Into<String>,
    ) -> Self {
        Self {
            bank_code: bank_code.into(),
            account_number: account_number.into(),
            amount,
            reference: reference.into(),
            narration: None,
            beneficiary_name: None,
        }
    }

    /// The narration shown on the recipient's statement.
    #[must_use]
    pub fn narration(mut self, narration: impl Into<String>) -> Self {
        self.narration = Some(narration.into());
        self
    }

    /// The account holder's name, which some banks and currencies require.
    #[must_use]
    pub fn beneficiary_name(mut self, name: impl Into<String>) -> Self {
        self.beneficiary_name = Some(name.into());
        self
    }
}

/// A transfer's state at Flutterwave.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TransferStatus {
    /// Accepted and queued.
    New,
    /// Being processed.
    Pending,
    /// Delivered.
    Successful,
    /// Failed. The money stays in your balance.
    Failed,
    /// A status this crate doesn't know yet.
    #[serde(untagged)]
    Other(String),
}

impl TransferStatus {
    /// Whether the transfer has finished, successfully or not.
    #[must_use]
    pub fn is_final(&self) -> bool {
        matches!(self, Self::Successful | Self::Failed)
    }
}

impl std::fmt::Display for TransferStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::New => "NEW",
            Self::Pending => "PENDING",
            Self::Successful => "SUCCESSFUL",
            Self::Failed => "FAILED",
            Self::Other(other) => other,
        };
        f.write_str(text)
    }
}

/// A transfer, as Flutterwave reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transfer {
    /// Flutterwave's id for the transfer.
    pub id: u64,
    /// Your reference.
    pub reference: String,
    /// The amount sent.
    pub amount: Money,
    /// Flutterwave's fee, when reported.
    pub fee: Option<Money>,
    /// Its state.
    pub status: TransferStatus,
    /// The bank code it was sent to.
    pub bank_code: Option<String>,
    /// The account number it was sent to.
    pub account_number: Option<String>,
    /// The account holder's name, as Flutterwave has it.
    pub account_name: Option<String>,
    /// Flutterwave's explanation, such as why it failed.
    pub message: Option<String>,
    /// Whether it waits for approval in your dashboard.
    pub requires_approval: bool,
}

#[derive(Deserialize)]
pub(crate) struct RawTransfer {
    pub(crate) id: u64,
    #[serde(default)]
    pub(crate) reference: Option<String>,
    pub(crate) amount: Number,
    pub(crate) currency: String,
    #[serde(default)]
    fee: Option<Number>,
    pub(crate) status: TransferStatus,
    #[serde(default)]
    bank_code: Option<String>,
    #[serde(default)]
    account_number: Option<String>,
    #[serde(default)]
    full_name: Option<String>,
    #[serde(default)]
    complete_message: Option<String>,
    #[serde(default)]
    requires_approval: Value,
}

impl TryFrom<RawTransfer> for Transfer {
    type Error = FlutterwaveError;

    fn try_from(raw: RawTransfer) -> Result<Self, Self::Error> {
        let currency: Currency = raw.currency.parse()?;
        let money = |number: &Number| Money::from_api(number, currency).map_err(|_| FlutterwaveError::InvalidResponse);
        Ok(Self {
            id: raw.id,
            reference: raw.reference.unwrap_or_default(),
            amount: money(&raw.amount)?,
            // A fee is sometimes reported with more precision than the currency has.
            fee: raw.fee.as_ref().and_then(|fee| money(fee).ok()),
            status: raw.status,
            bank_code: raw.bank_code,
            account_number: raw.account_number,
            account_name: raw.full_name.filter(|name| name != "N/A"),
            message: raw.complete_message.filter(|message| !message.is_empty()),
            requires_approval: matches!(raw.requires_approval, Value::Bool(true))
                || raw.requires_approval.as_u64().is_some_and(|flag| flag != 0),
        })
    }
}

#[derive(Serialize)]
struct TransferBody<'a> {
    account_bank: &'a str,
    account_number: &'a str,
    amount: Number,
    currency: Currency,
    debit_currency: Currency,
    reference: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    narration: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    beneficiary_name: Option<&'a str>,
}

impl FlutterwaveConfig {
    /// Check `amount` against `FLUTTERWAVE_TRANSFERS_ENABLED` and `FLUTTERWAVE_TRANSFER_LIMITS`.
    fn allows_transfer(enabled: bool, limits: &[String], amount: Money) -> Result<(), FlutterwaveError> {
        if amount.is_zero() {
            return Err(FlutterwaveError::InvalidAmount(MoneyError::InvalidAmount));
        }
        if !enabled {
            return Err(FlutterwaveError::TransfersDisabled);
        }
        let limits: Vec<Money> = limits
            .iter()
            .map(|limit| limit.trim().parse())
            .collect::<Result<_, _>>()?;
        if limits.is_empty() {
            return Ok(());
        }
        match limits.iter().find(|limit| limit.currency() == amount.currency()) {
            Some(limit) if amount.subunits() <= limit.subunits() => Ok(()),
            Some(limit) => Err(FlutterwaveError::TransferLimitExceeded { amount, limit: *limit }),
            None => Err(FlutterwaveError::TransferLimitExceeded {
                amount,
                limit: Money::subunit(0, amount.currency()),
            }),
        }
    }
}

impl Flutterwave {
    /// Check that a transfer of `amount` would be allowed, without calling Flutterwave.
    ///
    /// Fails with [`FlutterwaveError::TransfersDisabled`] unless
    /// `FLUTTERWAVE_TRANSFERS_ENABLED=true`, with [`FlutterwaveError::TransferLimitExceeded`]
    /// above `FLUTTERWAVE_TRANSFER_LIMITS`, and with [`FlutterwaveError::InvalidAmount`] for zero.
    ///
    /// [`Flutterwave::transfer`] runs the same check. Call it yourself first, before
    /// [`Flutterwave::resolve_account`], so a payout that would be refused never reaches
    /// Flutterwave.
    pub fn check_transfer(&self, amount: Money) -> Result<(), FlutterwaveError> {
        FlutterwaveConfig::allows_transfer(self.transfers_enabled, &self.transfer_limits, amount)
    }

    /// The banks Flutterwave can pay into in a country, such as `NG`, `GH` or `KE`.
    pub async fn banks(&self, country: &str) -> Result<Vec<Bank>, FlutterwaveError> {
        let country = country.trim().to_ascii_uppercase();
        if country.len() != 2 || !country.bytes().all(|byte| byte.is_ascii_uppercase()) {
            return Err(FlutterwaveError::InvalidField("country"));
        }
        Self::send(self.get("/v3/banks/{country}").url_parameters([("country", country)])).await
    }

    /// Look up the name on a bank account before paying it.
    ///
    /// Show the name to whoever is setting up the payout, so a mistyped account number is caught
    /// before any money moves. In test mode Flutterwave often answers this with an error.
    pub async fn resolve_account(
        &self,
        bank_code: &str,
        account_number: &str,
    ) -> Result<ResolvedAccount, FlutterwaveError> {
        validate_account(bank_code, account_number)?;
        let body = serde_json::json!({
            "account_bank": bank_code.trim(),
            "account_number": account_number.trim(),
        });
        let resolved: ResolvedAccount = Self::send(self.post("/v3/accounts/resolve").json(&body)).await?;
        if resolved.account_number != account_number.trim() {
            return Err(FlutterwaveError::InvalidResponse);
        }
        Ok(resolved)
    }

    /// Send money to a bank account.
    ///
    /// Fails as [`Flutterwave::check_transfer`] does before anything is sent. Flutterwave
    /// answers with the transfer queued (`NEW`); its outcome arrives as a
    /// [`TransferSettled`](crate::TransferSettled) event, or check it with
    /// [`Flutterwave::verify_transfer`].
    pub async fn transfer(&self, transfer: InitiateTransfer) -> Result<Transfer, FlutterwaveError> {
        validate_account(&transfer.bank_code, &transfer.account_number)?;
        validate_reference(&transfer.reference)?;
        self.check_transfer(transfer.amount)?;
        if transfer
            .narration
            .as_ref()
            .is_some_and(|narration| narration.len() > 100)
        {
            return Err(FlutterwaveError::InvalidField("narration"));
        }

        let body = TransferBody {
            account_bank: transfer.bank_code.trim(),
            account_number: transfer.account_number.trim(),
            amount: transfer.amount.to_api(),
            currency: transfer.amount.currency(),
            debit_currency: transfer.amount.currency(),
            reference: &transfer.reference,
            narration: transfer.narration.as_deref(),
            beneficiary_name: transfer.beneficiary_name.as_deref(),
        };
        let raw: RawTransfer = Self::send(self.post("/v3/transfers").json(&body)).await?;
        if raw.reference.as_deref() != Some(transfer.reference.as_str()) {
            return Err(FlutterwaveError::InvalidResponse);
        }
        let sent: Transfer = raw.try_into()?;
        if sent.amount != transfer.amount {
            return Err(FlutterwaveError::InvalidResponse);
        }
        Ok(sent)
    }

    /// Look a transfer up by Flutterwave's id.
    pub async fn verify_transfer(&self, id: u64) -> Result<Transfer, FlutterwaveError> {
        let raw: RawTransfer =
            Self::send(self.get("/v3/transfers/{id}").url_parameters([("id", id.to_string())])).await?;
        if raw.id != id {
            return Err(FlutterwaveError::InvalidResponse);
        }
        raw.try_into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn naira(amount: u64) -> Money {
        Money::major(amount, Currency::Ngn).unwrap()
    }

    #[test]
    fn transfers_are_off_until_enabled() {
        let check = FlutterwaveConfig::allows_transfer;
        assert!(matches!(
            check(false, &[], naira(100)),
            Err(FlutterwaveError::TransfersDisabled)
        ));
        assert!(check(true, &[], naira(100)).is_ok());
        assert!(matches!(
            check(true, &[], naira(0)),
            Err(FlutterwaveError::InvalidAmount(_))
        ));
    }

    #[test]
    fn limits_cap_each_currency_and_refuse_unlisted_ones() {
        let limits = ["NGN 5000.00".to_owned()];
        let check = |amount| FlutterwaveConfig::allows_transfer(true, &limits, amount);
        assert!(check(naira(5000)).is_ok());
        assert!(matches!(
            check(naira(5001)),
            Err(FlutterwaveError::TransferLimitExceeded { .. })
        ));
        assert!(matches!(
            check(Money::major(1, Currency::Kes).unwrap()),
            Err(FlutterwaveError::TransferLimitExceeded { .. })
        ));
    }

    #[test]
    fn statuses_read_as_flutterwave_writes_them() {
        let status: TransferStatus = serde_json::from_str("\"SUCCESSFUL\"").unwrap();
        assert_eq!(status, TransferStatus::Successful);
        let status: TransferStatus = serde_json::from_str("\"QUEUED\"").unwrap();
        assert_eq!(status, TransferStatus::Other("QUEUED".into()));
    }
}
