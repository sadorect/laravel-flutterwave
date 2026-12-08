//! Split payments: subaccounts, and how a payment is shared with them.
//!
//! A subaccount is a partner, such as a vendor on a marketplace, whose share of payments is
//! settled to their own bank account. Create one with [`Flutterwave::create_subaccount`], then
//! attach it to a payment with [`InitializePayment::split`](crate::InitializePayment::split).

use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use crate::client::{validate_account, validate_email};
use crate::{Flutterwave, FlutterwaveError, Money, MoneyError};

/// A percentage with two decimal places, such as 12.5%, held as hundredths of a percent.
///
/// ```
/// use laravel_flutterwave::Percentage;
///
/// assert_eq!(Percentage::from_basis_points(1250).unwrap().to_string(), "12.50%");
/// assert!(Percentage::from_basis_points(10_001).is_err());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Percentage(u16);

impl Percentage {
    /// A percentage in basis points: 1250 is 12.5%. At most 10,000 (100%).
    pub fn from_basis_points(points: u16) -> Result<Self, MoneyError> {
        if points <= 10_000 {
            Ok(Self(points))
        } else {
            Err(MoneyError::InvalidAmount)
        }
    }

    /// A whole percentage: 20 is 20%.
    pub fn whole(percent: u8) -> Result<Self, MoneyError> {
        Self::from_basis_points(u16::from(percent) * 100)
    }

    /// The percentage in basis points.
    #[must_use]
    pub const fn basis_points(self) -> u16 {
        self.0
    }

    /// The percentage as the fraction Flutterwave expects, such as `0.125` for 12.5%, written
    /// from exact decimal text.
    pub(crate) fn to_fraction(self) -> Number {
        if self.0 == 10_000 {
            return Number::from(1);
        }
        let digits = format!("{:04}", self.0);
        let digits = digits.trim_end_matches('0');
        if digits.is_empty() {
            return Number::from(0);
        }
        format!("0.{digits}").parse().unwrap_or_else(|_| Number::from(0))
    }
}

impl std::fmt::Display for Percentage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{:02}%", self.0 / 100, self.0 % 100)
    }
}

/// What your platform keeps from each payment shared with a subaccount, by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Commission {
    /// A percentage of each payment, such as 10%.
    Percentage(Percentage),
    /// A flat amount from each payment, in the payment's currency.
    Flat(Money),
}

/// A request to create a subaccount.
#[derive(Debug, Clone)]
pub struct CreateSubaccount {
    business_name: String,
    bank_code: String,
    account_number: String,
    business_mobile: String,
    country: String,
    commission: Commission,
    business_email: String,
    contact_name: Option<String>,
}

impl CreateSubaccount {
    /// A subaccount for `business_name`, settled to the account at the bank with `bank_code`, in
    /// `country` (such as `NG`), with `commission` kept by your platform from each payment.
    #[must_use]
    pub fn new(
        business_name: impl Into<String>,
        business_email: impl Into<String>,
        bank_code: impl Into<String>,
        account_number: impl Into<String>,
        business_mobile: impl Into<String>,
        country: impl Into<String>,
        commission: Commission,
    ) -> Self {
        Self {
            business_name: business_name.into(),
            bank_code: bank_code.into(),
            account_number: account_number.into(),
            business_mobile: business_mobile.into(),
            country: country.into(),
            commission,
            business_email: business_email.into(),
            contact_name: None,
        }
    }

    /// The name of the business's contact person.
    #[must_use]
    pub fn contact_name(mut self, name: impl Into<String>) -> Self {
        self.contact_name = Some(name.into());
        self
    }
}

/// A subaccount at Flutterwave.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subaccount {
    /// Flutterwave's numeric id, used to fetch it.
    pub id: u64,
    /// The `RS_…` code, used to split payments with it.
    pub code: String,
    /// The account holder's name, as the bank has it.
    pub account_name: Option<String>,
    /// The bank's name.
    pub bank_name: Option<String>,
    /// The account number payments are settled to.
    pub account_number: Option<String>,
}

#[derive(Deserialize)]
struct RawSubaccount {
    id: u64,
    subaccount_id: String,
    #[serde(default)]
    full_name: Option<String>,
    #[serde(default)]
    bank_name: Option<String>,
    #[serde(default)]
    account_number: Option<String>,
}

impl TryFrom<RawSubaccount> for Subaccount {
    type Error = FlutterwaveError;

    fn try_from(raw: RawSubaccount) -> Result<Self, Self::Error> {
        validate_subaccount_code(&raw.subaccount_id).map_err(|_| FlutterwaveError::InvalidResponse)?;
        Ok(Self {
            id: raw.id,
            code: raw.subaccount_id,
            account_name: raw.full_name,
            bank_name: raw.bank_name,
            account_number: raw.account_number,
        })
    }
}

/// How one payment is shared with a subaccount.
///
/// ```
/// use laravel_flutterwave::{Currency, Money, PaymentSplit, Percentage};
///
/// // Use the commission saved on the subaccount:
/// let vendor = PaymentSplit::new("RS_235E8F4E92A4048B57EA29B0E1B8F78B");
/// // Or, for this payment only, keep 15%:
/// let vendor = PaymentSplit::new("RS_235E8F4E92A4048B57EA29B0E1B8F78B")
///     .commission(Percentage::whole(15).unwrap());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentSplit {
    pub(crate) code: String,
    pub(crate) share: Option<SplitShare>,
    pub(crate) ratio: Option<u32>,
}

/// One payment's split with a subaccount, overriding the subaccount's saved commission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitShare {
    /// Your platform keeps this percentage.
    PlatformPercentage(Percentage),
    /// Your platform keeps this flat amount.
    PlatformFlat(Money),
    /// The subaccount gets this flat amount, and your platform the rest.
    SubaccountFlat(Money),
}

impl PaymentSplit {
    /// Share the payment with the subaccount (`RS_…`), on its saved commission.
    #[must_use]
    pub fn new(subaccount_code: impl Into<String>) -> Self {
        Self {
            code: subaccount_code.into(),
            share: None,
            ratio: None,
        }
    }

    /// For this payment, keep `percentage` for your platform.
    #[must_use]
    pub fn commission(mut self, percentage: Percentage) -> Self {
        self.share = Some(SplitShare::PlatformPercentage(percentage));
        self
    }

    /// For this payment, keep a flat `amount` for your platform.
    #[must_use]
    pub fn flat_commission(mut self, amount: Money) -> Self {
        self.share = Some(SplitShare::PlatformFlat(amount));
        self
    }

    /// For this payment, give the subaccount exactly `amount`, and keep the rest.
    #[must_use]
    pub fn subaccount_gets(mut self, amount: Money) -> Self {
        self.share = Some(SplitShare::SubaccountFlat(amount));
        self
    }

    /// With several subaccounts, their shares of what's left after your commission, in this
    /// ratio: subaccounts with ratios 2 and 3 get 40% and 60%.
    #[must_use]
    pub fn ratio(mut self, ratio: u32) -> Self {
        self.ratio = Some(ratio);
        self
    }

    /// Check the split against the payment it's part of.
    pub(crate) fn validate(&self, amount: Money) -> Result<(), FlutterwaveError> {
        validate_subaccount_code(&self.code)?;
        if self.ratio == Some(0) {
            return Err(FlutterwaveError::InvalidField("split ratio"));
        }
        match self.share {
            Some(SplitShare::PlatformFlat(flat) | SplitShare::SubaccountFlat(flat)) => {
                if flat.currency() != amount.currency() {
                    return Err(MoneyError::CurrencyMismatch(flat.currency(), amount.currency()).into());
                }
                if flat.subunits() > amount.subunits() {
                    return Err(FlutterwaveError::InvalidField("split amount"));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// The `subaccounts` entry Flutterwave expects.
    pub(crate) fn to_api(&self) -> Value {
        let mut entry = serde_json::json!({ "id": self.code });
        if let Some(ratio) = self.ratio {
            entry["transaction_split_ratio"] = ratio.into();
        }
        let (kind, charge) = match self.share {
            None => return entry,
            Some(SplitShare::PlatformPercentage(percentage)) => ("percentage", percentage.to_fraction()),
            Some(SplitShare::PlatformFlat(amount)) => ("flat", amount.to_api()),
            Some(SplitShare::SubaccountFlat(amount)) => ("flat_subaccount", amount.to_api()),
        };
        entry["transaction_charge_type"] = kind.into();
        entry["transaction_charge"] = Value::Number(charge);
        entry
    }
}

/// Check a subaccount code: `RS_` and letters or digits.
pub(crate) fn validate_subaccount_code(code: &str) -> Result<(), FlutterwaveError> {
    let valid = code.strip_prefix("RS_").is_some_and(|rest| {
        !rest.is_empty() && rest.len() <= 64 && rest.bytes().all(|byte| byte.is_ascii_alphanumeric())
    });
    if valid {
        Ok(())
    } else {
        Err(FlutterwaveError::InvalidField("subaccount code"))
    }
}

impl Flutterwave {
    /// Create a subaccount, to share payments with.
    pub async fn create_subaccount(&self, subaccount: CreateSubaccount) -> Result<Subaccount, FlutterwaveError> {
        validate_account(&subaccount.bank_code, &subaccount.account_number)?;
        if subaccount.business_name.trim().is_empty() || subaccount.business_name.len() > 100 {
            return Err(FlutterwaveError::InvalidField("business name"));
        }
        let mobile = subaccount.business_mobile.trim();
        if mobile.is_empty() || mobile.len() > 20 || !mobile.bytes().all(|byte| byte.is_ascii_digit() || byte == b'+') {
            return Err(FlutterwaveError::InvalidField("business mobile number"));
        }
        let country = subaccount.country.trim().to_ascii_uppercase();
        if country.len() != 2 || !country.bytes().all(|byte| byte.is_ascii_uppercase()) {
            return Err(FlutterwaveError::InvalidField("country"));
        }
        validate_email(&subaccount.business_email)?;

        let (split_type, split_value) = match subaccount.commission {
            Commission::Percentage(percentage) => ("percentage", percentage.to_fraction()),
            Commission::Flat(amount) => ("flat", amount.to_api()),
        };
        let mut body = serde_json::json!({
            "account_bank": subaccount.bank_code.trim(),
            "account_number": subaccount.account_number.trim(),
            "business_name": subaccount.business_name.trim(),
            "business_mobile": mobile,
            "country": country,
            "split_type": split_type,
            "split_value": split_value,
            "business_email": subaccount.business_email.trim(),
        });
        if let Some(name) = &subaccount.contact_name {
            body["business_contact"] = name.trim().into();
        }

        let raw: RawSubaccount = Self::send(self.post("/v3/subaccounts").json(&body)).await?;
        raw.try_into()
    }

    /// Fetch a subaccount by Flutterwave's numeric id.
    pub async fn subaccount(&self, id: u64) -> Result<Subaccount, FlutterwaveError> {
        let raw: RawSubaccount = Self::send(
            self.get("/v3/subaccounts/{id}")
                .url_parameters([("id", id.to_string())]),
        )
        .await?;
        if raw.id != id {
            return Err(FlutterwaveError::InvalidResponse);
        }
        raw.try_into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages_become_exact_fractions() {
        let fraction = |points| Percentage::from_basis_points(points).unwrap().to_fraction().to_string();
        assert_eq!(fraction(1000), "0.1");
        assert_eq!(fraction(1250), "0.125");
        assert_eq!(fraction(5), "0.0005");
        assert_eq!(fraction(0), "0");
        assert_eq!(fraction(10_000), "1");
    }

    #[test]
    fn subaccount_codes_are_checked() {
        assert!(validate_subaccount_code("RS_235E8F4E92A4048B57EA29B0E1B8F78B").is_ok());
        assert!(validate_subaccount_code("RS_").is_err());
        assert!(validate_subaccount_code("RS_abc/../x").is_err());
        assert!(validate_subaccount_code("235E8F4E").is_err());
    }
}
