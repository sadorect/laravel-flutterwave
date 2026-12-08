//! Payment plans and the subscriptions to them.
//!
//! A payment plan charges a customer's card each period. Create one with
//! [`Flutterwave::create_plan`], then start a payment with
//! [`InitializePayment::payment_plan`](crate::InitializePayment::payment_plan): once it's paid,
//! Flutterwave subscribes the customer and charges the same card each period.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Number, Value};

use crate::client::validate_email;
use crate::{Currency, Flutterwave, FlutterwaveError, Money, MoneyError};

/// How often a plan charges.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Interval {
    /// Every day.
    Daily,
    /// Every week.
    Weekly,
    /// Every month.
    Monthly,
    /// Every three months.
    Quarterly,
    /// Every year.
    Yearly,
    /// An interval this crate doesn't know yet.
    #[serde(untagged)]
    Other(String),
}

/// A request to create a payment plan.
#[derive(Debug, Clone)]
pub struct CreatePlan {
    name: String,
    amount: Money,
    interval: Interval,
    duration: Option<u32>,
}

impl CreatePlan {
    /// A plan charging `amount` every `interval`, until the subscription is cancelled.
    #[must_use]
    pub fn new(name: impl Into<String>, amount: Money, interval: Interval) -> Self {
        Self {
            name: name.into(),
            amount,
            interval,
            duration: None,
        }
    }

    /// Stop after this many charges.
    #[must_use]
    pub fn charges(mut self, count: u32) -> Self {
        self.duration = Some(count);
        self
    }
}

/// A payment plan at Flutterwave.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Flutterwave's id for the plan, passed to
    /// [`InitializePayment::payment_plan`](crate::InitializePayment::payment_plan).
    pub id: u64,
    /// The plan's name.
    pub name: String,
    /// The amount charged each period.
    pub amount: Money,
    /// How often it charges.
    pub interval: Interval,
    /// How many charges before it stops, or `None` until cancelled.
    pub charges: Option<u32>,
    /// `active` or `cancelled`.
    pub status: String,
}

#[derive(Deserialize)]
struct RawPlan {
    id: u64,
    name: String,
    #[serde(deserialize_with = "number_or_text")]
    amount: Number,
    currency: String,
    interval: Interval,
    #[serde(default)]
    duration: Option<Number>,
    status: String,
}

impl TryFrom<RawPlan> for Plan {
    type Error = FlutterwaveError;

    fn try_from(raw: RawPlan) -> Result<Self, Self::Error> {
        let currency: Currency = raw.currency.parse()?;
        Ok(Self {
            id: raw.id,
            name: raw.name,
            amount: Money::from_api(&raw.amount, currency).map_err(|_| FlutterwaveError::InvalidResponse)?,
            interval: raw.interval,
            charges: raw
                .duration
                .and_then(|duration| duration.as_u64())
                .filter(|duration| *duration > 0)
                .and_then(|duration| u32::try_from(duration).ok()),
            status: raw.status,
        })
    }
}

/// Flutterwave sends some amounts as numbers and others as text, such as `"100"`.
fn number_or_text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Number, D::Error> {
    match Value::deserialize(deserializer)? {
        Value::Number(number) => Ok(number),
        Value::String(text) => text.trim().parse().map_err(serde::de::Error::custom),
        _ => Err(serde::de::Error::custom("expected an amount")),
    }
}

/// A subscription's state at Flutterwave.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubscriptionStatus {
    /// Charging each period.
    Active,
    /// Cancelled: no more charges.
    Cancelled,
    /// A status this crate doesn't know yet.
    #[serde(untagged)]
    Other(String),
}

impl SubscriptionStatus {
    /// The status as Flutterwave writes it, such as `active`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Active => "active",
            Self::Cancelled => "cancelled",
            Self::Other(other) => other,
        }
    }
}

/// A customer's subscription to a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscription {
    /// Flutterwave's id for the subscription.
    pub id: u64,
    /// The plan's id.
    pub plan_id: u64,
    /// Its state.
    pub status: SubscriptionStatus,
    /// The subscribed customer's email address.
    pub customer_email: Option<String>,
    /// When it started, as Flutterwave's ISO 8601 text.
    pub created_at: Option<String>,
}

#[derive(Deserialize)]
struct RawSubscription {
    id: u64,
    plan: u64,
    status: SubscriptionStatus,
    #[serde(default)]
    customer: Option<RawSubscriber>,
    #[serde(default)]
    created_at: Option<String>,
}

#[derive(Deserialize)]
struct RawSubscriber {
    #[serde(default)]
    customer_email: Option<String>,
}

impl From<RawSubscription> for Subscription {
    fn from(raw: RawSubscription) -> Self {
        Self {
            id: raw.id,
            plan_id: raw.plan,
            status: raw.status,
            customer_email: raw.customer.and_then(|customer| customer.customer_email),
            created_at: raw.created_at,
        }
    }
}

impl Flutterwave {
    /// Create a payment plan.
    pub async fn create_plan(&self, plan: CreatePlan) -> Result<Plan, FlutterwaveError> {
        let name = plan.name.trim();
        if name.is_empty() || name.len() > 150 {
            return Err(FlutterwaveError::InvalidField("plan name"));
        }
        if plan.amount.is_zero() {
            return Err(FlutterwaveError::InvalidAmount(MoneyError::InvalidAmount));
        }
        if let Interval::Other(_) = plan.interval {
            return Err(FlutterwaveError::InvalidField("plan interval"));
        }
        if plan.duration == Some(0) {
            return Err(FlutterwaveError::InvalidField("number of charges"));
        }

        let mut body = serde_json::json!({
            "name": name,
            "amount": plan.amount.to_api(),
            "currency": plan.amount.currency(),
            "interval": plan.interval,
        });
        if let Some(duration) = plan.duration {
            body["duration"] = duration.into();
        }

        let raw: RawPlan = Self::send(self.post("/v3/payment-plans").json(&body)).await?;
        let created: Plan = raw.try_into()?;
        if created.amount != plan.amount {
            return Err(FlutterwaveError::InvalidResponse);
        }
        Ok(created)
    }

    /// Fetch a payment plan.
    pub async fn plan(&self, id: u64) -> Result<Plan, FlutterwaveError> {
        let raw: RawPlan = Self::send(
            self.get("/v3/payment-plans/{id}")
                .url_parameters([("id", id.to_string())]),
        )
        .await?;
        if raw.id != id {
            return Err(FlutterwaveError::InvalidResponse);
        }
        raw.try_into()
    }

    /// Cancel a payment plan: its subscriptions stop being charged.
    pub async fn cancel_plan(&self, id: u64) -> Result<Plan, FlutterwaveError> {
        let raw: RawPlan = Self::send(
            self.put("/v3/payment-plans/{id}/cancel")
                .url_parameters([("id", id.to_string())]),
        )
        .await?;
        if raw.id != id {
            return Err(FlutterwaveError::InvalidResponse);
        }
        raw.try_into()
    }

    /// A customer's subscriptions, optionally only those to one plan.
    pub async fn subscriptions(
        &self,
        email: &str,
        plan_id: Option<u64>,
    ) -> Result<Vec<Subscription>, FlutterwaveError> {
        validate_email(email)?;
        let mut query = vec![("email", email.trim().to_owned())];
        if let Some(plan) = plan_id {
            query.push(("plan", plan.to_string()));
        }
        let raw: Vec<RawSubscription> = Self::send(self.get("/v3/subscriptions").query(query)).await?;
        // Only what was asked for, whatever the filters did.
        Ok(raw
            .into_iter()
            .map(Subscription::from)
            .filter(|subscription| {
                subscription
                    .customer_email
                    .as_deref()
                    .is_some_and(|found| found.eq_ignore_ascii_case(email.trim()))
                    && plan_id.is_none_or(|plan| subscription.plan_id == plan)
            })
            .collect())
    }

    /// Cancel a subscription: the customer isn't charged again.
    pub async fn cancel_subscription(&self, id: u64) -> Result<Subscription, FlutterwaveError> {
        self.change_subscription(id, "cancel").await
    }

    /// Reactivate a cancelled subscription.
    pub async fn activate_subscription(&self, id: u64) -> Result<Subscription, FlutterwaveError> {
        self.change_subscription(id, "activate").await
    }

    async fn change_subscription(&self, id: u64, action: &str) -> Result<Subscription, FlutterwaveError> {
        let raw: RawSubscription = Self::send(
            self.put("/v3/subscriptions/{id}/{action}")
                .url_parameters([("id", id.to_string()), ("action", action.to_owned())]),
        )
        .await?;
        if raw.id != id {
            return Err(FlutterwaveError::InvalidResponse);
        }
        Ok(raw.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_amounts_may_be_text() {
        let raw: RawPlan = serde_json::from_value(serde_json::json!({
            "id": 52045, "name": "Pro", "amount": "100", "interval": "monthly", "duration": 0,
            "status": "active", "currency": "NGN", "plan_token": "rpp_x",
        }))
        .unwrap();
        let plan = Plan::try_from(raw).unwrap();
        assert_eq!(plan.amount, Money::major(100, Currency::Ngn).unwrap());
        assert_eq!(plan.charges, None);
        assert_eq!(plan.interval, Interval::Monthly);
    }
}
