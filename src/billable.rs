//! Cashier-style billing, with subscriptions stored in your database.
//!
//! Enable the `billable` feature, run the package's migration, and implement [`Billable`] for
//! your user model:
//!
//! ```ignore
//! impl Billable for User {
//!     const BILLABLE_TYPE: &'static str = "users";
//!
//!     fn billable_id(&self) -> i64 {
//!         self.id
//!     }
//!
//!     fn billing_email(&self) -> String {
//!         self.email.clone()
//!     }
//! }
//!
//! // Send the user to checkout for the "pro" plan:
//! let checkout = user.billing().subscribe("default", pro_plan_id).checkout(&flutterwave, redirect_url).await?;
//!
//! // Later, anywhere:
//! if user.billing().subscribed("default").await? { /* … */ }
//! ```
//!
//! Flutterwave subscribes the customer once the first payment succeeds. The webhook route then
//! activates the stored subscription, records each renewal, and keeps its status up to date.
//!
//! Flutterwave has no customer objects: a subscription belongs to the email address that paid,
//! so the stored subscription keeps the email it was started with.

use laravel::errors::Status;
use laravel::model::{create, model, update};
use laravel::time::Timestamp;

use crate::{
    Currency, Flutterwave, FlutterwaveError, InitializePayment, Money, PaymentLink, Subscription, SubscriptionStatus,
    Transaction,
};

laravel::db::migrations!(pub(crate) fn migrations = "database/migrations");

/// The status of a stored subscription whose first payment hasn't been confirmed yet.
pub const INCOMPLETE: &str = "incomplete";

/// What went wrong with billing.
#[derive(Debug, thiserror::Error, Status)]
#[non_exhaustive]
pub enum BillingError {
    /// Flutterwave refused or failed the request.
    #[error(transparent)]
    Flutterwave(#[from] FlutterwaveError),

    /// The database query failed.
    #[error("the billing records couldn't be read or saved")]
    #[status(500)]
    Database(laravel::Error),

    /// The billable already has a valid subscription with this name.
    #[error("there's already an active subscription named {0}")]
    #[status(409)]
    AlreadySubscribed(String),

    /// The plan can't be subscribed to, such as a cancelled plan.
    #[error("the payment plan isn't active")]
    #[status(422)]
    InactivePlan,

    /// The subscription's first payment hasn't been confirmed, or Flutterwave doesn't list it.
    #[error("the subscription isn't active at Flutterwave yet")]
    #[status(409)]
    Incomplete,
}

impl From<laravel::Error> for BillingError {
    fn from(error: laravel::Error) -> Self {
        Self::Database(error)
    }
}

/// A subscription that belongs to one of your billable models.
#[model(table = "flutterwave_subscriptions")]
pub struct FlutterwaveSubscription {
    /// The row's id.
    pub id: i64,
    /// The billable model's [`Billable::BILLABLE_TYPE`].
    pub billable_type: String,
    /// The billable model's id.
    pub billable_id: i64,
    /// Your name for it, such as `default`.
    pub name: String,
    /// The payment plan's id.
    pub plan_id: i64,
    /// Flutterwave's id for the subscription, once it's known.
    pub subscription_id: Option<i64>,
    /// The email address that subscribed, in lowercase.
    pub email: String,
    /// Flutterwave's status, such as `active` or `cancelled`, or [`INCOMPLETE`] before the first
    /// payment is confirmed.
    pub status: String,
    /// The amount charged each period, in subunits.
    pub amount: i64,
    /// The currency code.
    pub currency: String,
    /// The reference of the checkout that started it.
    pub checkout_reference: Option<String>,
    /// The id of the last confirmed payment, first or renewal.
    pub last_transaction_id: Option<i64>,
    /// When it was stored.
    pub created_at: Timestamp,
    /// When it last changed.
    pub updated_at: Timestamp,
}

impl FlutterwaveSubscription {
    /// Whether the subscription is active.
    #[must_use]
    pub fn valid(&self) -> bool {
        self.status == SubscriptionStatus::Active.as_str()
    }

    /// Whether the subscription was cancelled.
    #[must_use]
    pub fn cancelled(&self) -> bool {
        self.status == SubscriptionStatus::Cancelled.as_str()
    }

    /// The amount charged each period.
    pub fn price(&self) -> Result<Money, FlutterwaveError> {
        let currency: Currency = self.currency.parse()?;
        let subunits = u64::try_from(self.amount).map_err(|_| FlutterwaveError::InvalidResponse)?;

        Ok(Money::subunit(subunits, currency))
    }

    /// The subscription at Flutterwave, found by its id or, before that's known, by the email
    /// address and plan.
    async fn at_flutterwave(&self, flutterwave: &Flutterwave) -> Result<Subscription, BillingError> {
        if self.status == INCOMPLETE {
            return Err(BillingError::Incomplete);
        }
        let plan = u64::try_from(self.plan_id).map_err(|_| BillingError::Incomplete)?;
        let known = self.subscription_id.and_then(|id| u64::try_from(id).ok());

        let mut listed = flutterwave.subscriptions(&self.email, Some(plan)).await?;
        // Newest first, so an older, cancelled subscription to the same plan isn't picked.
        listed.sort_by_key(|subscription| std::cmp::Reverse(subscription.id));
        listed
            .into_iter()
            .find(|subscription| known.is_none_or(|id| subscription.id == id))
            .ok_or(BillingError::Incomplete)
    }

    /// Cancel the subscription: Flutterwave stops charging the card.
    pub async fn cancel(&mut self, flutterwave: &Flutterwave) -> Result<(), BillingError> {
        let subscription = self.at_flutterwave(flutterwave).await?;
        let cancelled = flutterwave.cancel_subscription(subscription.id).await?;
        apply(self, &cancelled).await
    }

    /// Reactivate a cancelled subscription.
    pub async fn resume(&mut self, flutterwave: &Flutterwave) -> Result<(), BillingError> {
        let subscription = self.at_flutterwave(flutterwave).await?;
        let resumed = flutterwave.activate_subscription(subscription.id).await?;
        apply(self, &resumed).await
    }

    /// Reload the subscription's status from Flutterwave.
    pub async fn sync_from_flutterwave(&mut self, flutterwave: &Flutterwave) -> Result<(), BillingError> {
        let subscription = self.at_flutterwave(flutterwave).await?;
        apply(self, &subscription).await
    }
}

/// A model that can have Flutterwave subscriptions, such as your `User`.
pub trait Billable {
    /// A short, stable name for the model's table, such as `users`. It's stored with each
    /// subscription, so don't change it once you have subscribers.
    const BILLABLE_TYPE: &'static str;

    /// The model's id.
    fn billable_id(&self) -> i64;

    /// The email address Flutterwave bills.
    fn billing_email(&self) -> String;

    /// Billing for this model.
    fn billing(&self) -> Billing {
        Billing {
            billable_type: Self::BILLABLE_TYPE,
            billable_id: self.billable_id(),
            email: self.billing_email(),
        }
    }
}

/// Billing for one billable model. Get it with [`Billable::billing`].
#[derive(Debug, Clone)]
pub struct Billing {
    billable_type: &'static str,
    billable_id: i64,
    email: String,
}

impl Billing {
    /// Start subscribing to the payment plan `plan_id` under `name`, such as `default`.
    #[must_use]
    pub fn subscribe(&self, name: impl Into<String>, plan_id: u64) -> NewSubscription {
        NewSubscription {
            billing: self.clone(),
            name: name.into(),
            plan_id,
        }
    }

    /// The most recent subscription with this name.
    pub async fn subscription(&self, name: &str) -> Result<Option<FlutterwaveSubscription>, BillingError> {
        Ok(FlutterwaveSubscription::query()
            .filter(
                FlutterwaveSubscription::billable_type.eq(self.billable_type)
                    & FlutterwaveSubscription::billable_id.eq(self.billable_id)
                    & FlutterwaveSubscription::name.eq(name),
            )
            .order_by(FlutterwaveSubscription::id.desc())
            .first()
            .await?)
    }

    /// Every stored subscription, newest first.
    pub async fn subscriptions(&self) -> Result<Vec<FlutterwaveSubscription>, BillingError> {
        Ok(FlutterwaveSubscription::query()
            .filter(
                FlutterwaveSubscription::billable_type.eq(self.billable_type)
                    & FlutterwaveSubscription::billable_id.eq(self.billable_id),
            )
            .order_by(FlutterwaveSubscription::id.desc())
            .get()
            .await?)
    }

    /// Whether the model has a valid subscription with this name.
    pub async fn subscribed(&self, name: &str) -> Result<bool, BillingError> {
        Ok(self
            .subscription(name)
            .await?
            .is_some_and(|subscription| subscription.valid()))
    }

    /// Whether the model has a valid subscription with this name, to this plan.
    pub async fn subscribed_to_plan(&self, name: &str, plan_id: u64) -> Result<bool, BillingError> {
        Ok(self.subscription(name).await?.is_some_and(|subscription| {
            subscription.valid() && u64::try_from(subscription.plan_id).is_ok_and(|plan| plan == plan_id)
        }))
    }
}

/// A subscription being started. Finish it with [`NewSubscription::checkout`].
#[derive(Debug, Clone)]
pub struct NewSubscription {
    billing: Billing,
    name: String,
    plan_id: u64,
}

impl NewSubscription {
    /// Send the customer to Flutterwave's checkout for the plan's first payment. Flutterwave
    /// subscribes them once they pay, and the webhook route activates the stored subscription.
    pub async fn checkout(self, flutterwave: &Flutterwave, redirect_url: &str) -> Result<PaymentLink, BillingError> {
        if self.billing.subscribed(&self.name).await? {
            return Err(BillingError::AlreadySubscribed(self.name));
        }

        let plan = flutterwave.plan(self.plan_id).await?;
        if plan.status != "active" {
            return Err(BillingError::InactivePlan);
        }
        let plan_id = i64::try_from(plan.id).map_err(|_| FlutterwaveError::InvalidResponse)?;
        let amount = i64::try_from(plan.amount.subunits()).map_err(|_| FlutterwaveError::InvalidResponse)?;
        let reference = format!("sub-{}", laravel::str::random(24).to_lowercase());
        let email = self.billing.email.trim().to_lowercase();

        let started = flutterwave
            .initialize(InitializePayment::new(&reference, &email, plan.amount, redirect_url).payment_plan(plan.id))
            .await?;

        create!(FlutterwaveSubscription {
            billable_type: self.billing.billable_type,
            billable_id: self.billing.billable_id,
            name: self.name,
            plan_id,
            email,
            status: INCOMPLETE,
            amount,
            currency: plan.amount.currency().code(),
            checkout_reference: started.reference.clone(),
            ..
        })
        .await?;

        Ok(started)
    }
}

/// Copy Flutterwave's state onto a stored subscription.
async fn apply(stored: &mut FlutterwaveSubscription, subscription: &Subscription) -> Result<(), BillingError> {
    let id = i64::try_from(subscription.id).map_err(|_| FlutterwaveError::InvalidResponse)?;
    update!(stored {
        subscription_id: Some(id),
        status: subscription.status.as_str(),
    })
    .await?;
    Ok(())
}

fn transaction_id(transaction: &Transaction) -> laravel::Result<i64> {
    i64::try_from(transaction.id).map_err(|_| laravel::abort(500))
}

/// Record a payment confirmed with Flutterwave's API, called by the webhook route.
///
/// The first payment of a checkout is matched by its reference, and activates the subscription
/// when it paid the plan's price. A renewal is matched by the customer's email and the plan the
/// webhook names, and only counts for exactly the plan's price.
pub(crate) async fn charge_succeeded(transaction: &Transaction, claimed_plan: Option<u64>) -> laravel::Result<()> {
    if let Some(mut stored) =
        FlutterwaveSubscription::first_where(FlutterwaveSubscription::checkout_reference.eq(&transaction.reference))
            .await?
    {
        if stored.price().is_ok_and(|price| transaction.ensure_paid(price).is_ok()) {
            let status = if stored.status == INCOMPLETE {
                "active"
            } else {
                stored.status.as_str()
            }
            .to_owned();
            update!(stored {
                status,
                last_transaction_id: Some(transaction_id(transaction)?),
            })
            .await?;
        } else {
            tracing::warn!(
                reference = %transaction.reference,
                "A subscription's first payment didn't pay the plan's price, so it wasn't activated"
            );
        }
        return Ok(());
    }

    let (Some(plan), Some(email)) = (claimed_plan, transaction.customer_email.as_deref()) else {
        return Ok(());
    };
    let Ok(plan) = i64::try_from(plan) else {
        return Ok(());
    };
    let stored = FlutterwaveSubscription::query()
        .filter(
            FlutterwaveSubscription::email.eq(email.trim().to_lowercase())
                & FlutterwaveSubscription::plan_id.eq(plan)
                & FlutterwaveSubscription::status.ne(INCOMPLETE),
        )
        .order_by(FlutterwaveSubscription::id.desc())
        .first()
        .await?;
    if let Some(mut stored) = stored
        && stored.price().is_ok_and(|price| transaction.amount == price)
    {
        update!(stored {
            last_transaction_id: Some(transaction_id(transaction)?),
        })
        .await?;
    }

    Ok(())
}

/// Store a subscription's state confirmed with Flutterwave's API, called by the webhook route.
///
/// The stored row is found by Flutterwave's id, then by the newest one for the same email and
/// plan whose id isn't known yet. A subscription this application didn't start is ignored.
pub(crate) async fn subscription_changed(subscription: &Subscription) -> laravel::Result<()> {
    let id = i64::try_from(subscription.id).map_err(|_| laravel::abort(500))?;
    let by_id = FlutterwaveSubscription::first_where(FlutterwaveSubscription::subscription_id.eq(id)).await?;
    let stored = match (
        by_id,
        subscription.customer_email.as_deref(),
        i64::try_from(subscription.plan_id),
    ) {
        (Some(stored), ..) => Some(stored),
        (None, Some(email), Ok(plan)) => {
            FlutterwaveSubscription::query()
                .filter(
                    FlutterwaveSubscription::email.eq(email.trim().to_lowercase())
                        & FlutterwaveSubscription::plan_id.eq(plan)
                        & FlutterwaveSubscription::subscription_id.is_null()
                        & FlutterwaveSubscription::status.ne(INCOMPLETE),
                )
                .order_by(FlutterwaveSubscription::id.desc())
                .first()
                .await?
        }
        _ => None,
    };

    let Some(mut stored) = stored else {
        tracing::info!("Ignored a Flutterwave subscription this application didn't start");
        return Ok(());
    };
    apply(&mut stored, subscription).await.map_err(|error| match error {
        BillingError::Database(error) => error,
        other => laravel::abort_with(500, other.to_string()),
    })
}
