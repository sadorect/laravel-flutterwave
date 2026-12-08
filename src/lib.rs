//! Flutterwave payments, refunds and webhooks for
//! [Laravel Rust](https://github.com/laravel/rust-framework), on Flutterwave's v3 API.
//!
//! - **Payments:** start a payment on Flutterwave's hosted checkout with
//!   [`Flutterwave::initialize`], send the customer to the link, then confirm it on your server
//!   with [`Flutterwave::verify_payment`].
//! - **Refunds:** [`Flutterwave::refund`], in full or in part, checked against the verified
//!   payment first.
//! - **Webhooks:** a route at `/api/flutterwave/webhook` checks the `verif-hash` header, ignores
//!   replays, and dispatches [`WebhookReceived`] and, once the payment is confirmed with the API,
//!   [`ChargeSucceeded`].
//! - **Money:** amounts are [`Money`], held in kobo or cents and converted to Flutterwave's main
//!   units only at the API, so no floating point is involved.
//! - **Secrets:** keys are [`Secret`]s, which never appear in logs or debug output.
//!
//! Register the provider in `src/app.rs`:
//!
//! ```ignore
//! Application::configure()
//!     .with_providers(|providers| {
//!         providers.add(laravel_flutterwave::FlutterwaveServiceProvider);
//!     })
//! ```

#[cfg(feature = "billable")]
pub mod billable;
mod cards;
mod client;
mod config;
mod money;
mod provider;
mod refunds;
mod secret;
mod splits;
mod subscriptions;
mod transfers;
mod webhook;

#[cfg(feature = "billable")]
pub use billable::{Billable, Billing, BillingError, FlutterwaveSubscription, NewSubscription};
pub use cards::{ChargeSavedCard, SavedCard, SavedCardCharge};
pub use client::{
    API_BASE_URL, Card, Flutterwave, FlutterwaveError, InitializePayment, PaymentLink, Transaction, TransactionStatus,
};
pub use config::FlutterwaveConfig;
pub use money::{Currency, Money, MoneyError};
pub use provider::FlutterwaveServiceProvider;
pub use refunds::{CreateRefund, Refund, RefundStatus};
pub use secret::Secret;
pub use splits::{Commission, CreateSubaccount, PaymentSplit, Percentage, SplitShare, Subaccount};
pub use subscriptions::{CreatePlan, Interval, Plan, Subscription, SubscriptionStatus};
pub use transfers::{Bank, InitiateTransfer, ResolvedAccount, Transfer, TransferStatus};
pub use webhook::{
    ChargeFailed, ChargeSucceeded, HASH_HEADER, SubscriptionChanged, TransferSettled, WebhookReceived, webhook,
};
