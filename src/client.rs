//! Calling Flutterwave's v3 API: payments and verification.

use laravel::errors::Status;
use laravel::http::client::{self, PendingRequest};
use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use crate::{Currency, FlutterwaveConfig, Money, MoneyError, PaymentSplit, Secret};

/// Flutterwave's API host. It isn't configurable, so the secret key can only ever be sent here.
pub const API_BASE_URL: &str = "https://api.flutterwave.com";

/// The longest transaction reference accepted.
const MAX_REFERENCE_LEN: usize = 100;

/// What went wrong talking to Flutterwave or checking a payment.
#[derive(Debug, thiserror::Error, Status)]
#[non_exhaustive]
pub enum FlutterwaveError {
    /// Flutterwave couldn't be reached, or took too long.
    #[error("Flutterwave couldn't be reached")]
    #[status(503)]
    Unavailable,

    /// Flutterwave answered with an error.
    #[error("Flutterwave returned {status}: {message}")]
    #[status(502)]
    Api {
        /// The HTTP status Flutterwave returned.
        status: u16,
        /// Flutterwave's message, which never contains your keys.
        message: String,
    },

    /// Flutterwave's answer didn't have the expected shape.
    #[error("Flutterwave's response couldn't be read")]
    #[status(502)]
    InvalidResponse,

    /// The transaction reference is empty, too long, or has characters this crate doesn't allow.
    #[error("the transaction reference is invalid")]
    #[status(422)]
    InvalidReference,

    /// The email address is empty or obviously invalid.
    #[error("the customer's email address is invalid")]
    #[status(422)]
    InvalidEmail,

    /// The redirect URL isn't an absolute `http` or `https` URL.
    #[error("the redirect URL must be an absolute http or https URL")]
    #[status(422)]
    InvalidRedirectUrl,

    /// A refund asked for more than the customer paid.
    #[error("the refund of {requested} is more than the {paid} paid")]
    #[status(422)]
    RefundExceedsPayment {
        /// The refund asked for.
        requested: Money,
        /// What the customer paid.
        paid: Money,
    },

    /// A refund is below Flutterwave's minimum for the currency.
    #[error("the refund of {requested} is below Flutterwave's minimum of {minimum}")]
    #[status(422)]
    RefundBelowMinimum {
        /// The refund asked for.
        requested: Money,
        /// Flutterwave's minimum.
        minimum: Money,
    },

    /// The amount is zero, or uses a currency this crate doesn't support.
    #[error("the amount is invalid: {0}")]
    #[status(422)]
    InvalidAmount(#[from] MoneyError),

    /// The transaction exists but wasn't paid.
    #[error("the transaction {reference} isn't paid (status: {status})")]
    #[status(402)]
    NotPaid {
        /// The transaction reference.
        reference: String,
        /// Flutterwave's status for it.
        status: TransactionStatus,
    },

    /// Flutterwave has no transaction with this reference or id.
    #[error("Flutterwave has no transaction {0}")]
    #[status(404)]
    TransactionNotFound(String),

    /// Transfers are off: set `FLUTTERWAVE_TRANSFERS_ENABLED=true` to send money out.
    #[error("transfers are disabled")]
    #[status(403)]
    TransfersDisabled,

    /// A transfer is above `FLUTTERWAVE_TRANSFER_LIMITS`, or in a currency it doesn't list.
    #[error("the transfer of {amount} is above the limit of {limit}")]
    #[status(422)]
    TransferLimitExceeded {
        /// The transfer asked for.
        amount: Money,
        /// The configured limit for its currency, zero when the currency isn't listed.
        limit: Money,
    },

    /// A bank code, account number or other id is empty or has unexpected characters.
    #[error("the {0} is invalid")]
    #[status(422)]
    InvalidField(&'static str),

    /// Inline checkout needs `FLUTTERWAVE_PUBLIC_KEY`.
    #[error("FLUTTERWAVE_PUBLIC_KEY isn't set")]
    #[status(500)]
    MissingPublicKey,

    /// The transaction was paid, but not the expected amount or currency.
    #[error("the transaction {reference} paid {paid}, but {expected} was expected")]
    #[status(402)]
    AmountMismatch {
        /// The transaction reference.
        reference: String,
        /// What was expected.
        expected: Money,
        /// What Flutterwave says was paid.
        paid: Money,
    },
}

/// A request to start a payment on Flutterwave's hosted checkout.
///
/// ```
/// use laravel_flutterwave::{Currency, InitializePayment, Money};
///
/// let request = InitializePayment::new(
///     "order-1042",
///     "ada@example.com",
///     Money::major(5_000, Currency::Ngn).unwrap(),
///     "https://shop.example.com/flutterwave/callback",
/// )
/// .customer_name("Ada Lovelace");
/// ```
#[derive(Debug, Clone)]
pub struct InitializePayment {
    reference: String,
    email: String,
    amount: Money,
    redirect_url: String,
    customer_name: Option<String>,
    phone_number: Option<String>,
    payment_options: Vec<String>,
    title: Option<String>,
    description: Option<String>,
    logo: Option<String>,
    meta: Option<Value>,
    payment_plan: Option<u64>,
    splits: Vec<PaymentSplit>,
}

impl InitializePayment {
    /// Charge `amount` to the customer with this email address.
    ///
    /// Flutterwave requires your own reference (`tx_ref`), unique for every payment, and a URL to
    /// send the customer back to.
    #[must_use]
    pub fn new(
        reference: impl Into<String>,
        email: impl Into<String>,
        amount: Money,
        redirect_url: impl Into<String>,
    ) -> Self {
        Self {
            reference: reference.into(),
            email: email.into(),
            amount,
            redirect_url: redirect_url.into(),
            customer_name: None,
            phone_number: None,
            payment_options: Vec::new(),
            title: None,
            description: None,
            logo: None,
            meta: None,
            payment_plan: None,
            splits: Vec::new(),
        }
    }

    /// The customer's name, shown on checkout.
    #[must_use]
    pub fn customer_name(mut self, name: impl Into<String>) -> Self {
        self.customer_name = Some(name.into());
        self
    }

    /// The customer's phone number.
    #[must_use]
    pub fn phone_number(mut self, phone: impl Into<String>) -> Self {
        self.phone_number = Some(phone.into());
        self
    }

    /// Limit checkout to these payment options, such as `card`, `banktransfer` or `ussd`.
    #[must_use]
    pub fn payment_options<I, S>(mut self, options: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.payment_options = options.into_iter().map(Into::into).collect();
        self
    }

    /// The title shown on the checkout page.
    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// The description shown on the checkout page.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// The URL of a logo shown on the checkout page.
    #[must_use]
    pub fn logo(mut self, url: impl Into<String>) -> Self {
        self.logo = Some(url.into());
        self
    }

    /// Extra data stored with the transaction and returned by verification.
    #[must_use]
    pub fn meta(mut self, meta: Value) -> Self {
        self.meta = Some(meta);
        self
    }

    /// Subscribe the customer to this payment plan: the payment is its first charge, and
    /// Flutterwave charges the card again each period. Create plans with
    /// [`Flutterwave::create_plan`].
    #[must_use]
    pub fn payment_plan(mut self, plan_id: u64) -> Self {
        self.payment_plan = Some(plan_id);
        self
    }

    /// Share the payment with a subaccount. Call it once per subaccount.
    #[must_use]
    pub fn split(mut self, split: PaymentSplit) -> Self {
        self.splits.push(split);
        self
    }

    /// Your reference for the payment.
    #[must_use]
    pub fn reference(&self) -> &str {
        &self.reference
    }

    /// The amount to charge.
    #[must_use]
    pub fn amount(&self) -> Money {
        self.amount
    }

    fn validate(&self) -> Result<(), FlutterwaveError> {
        validate_reference(&self.reference)?;
        for split in &self.splits {
            split.validate(self.amount)?;
        }
        if self.payment_plan == Some(0) {
            return Err(FlutterwaveError::InvalidField("payment plan"));
        }
        validate_email(&self.email)?;
        if self.amount.is_zero() {
            return Err(FlutterwaveError::InvalidAmount(MoneyError::InvalidAmount));
        }
        let url = self.redirect_url.trim();
        if !(url.starts_with("https://") || url.starts_with("http://")) || url.chars().any(char::is_whitespace) {
            return Err(FlutterwaveError::InvalidRedirectUrl);
        }

        Ok(())
    }
}

#[derive(Serialize)]
struct PaymentBody<'a> {
    tx_ref: &'a str,
    amount: Number,
    currency: Currency,
    redirect_url: &'a str,
    customer: CustomerBody<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    payment_options: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    customizations: Option<Customizations<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    meta: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    payment_plan: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    subaccounts: Vec<Value>,
}

/// The body of `POST /v3/payments`, also used for inline checkout.
fn payment_body(payment: &InitializePayment) -> Result<Value, FlutterwaveError> {
    payment.validate()?;

    let customizations = (payment.title.is_some() || payment.description.is_some() || payment.logo.is_some())
        .then_some(Customizations {
            title: payment.title.as_deref(),
            description: payment.description.as_deref(),
            logo: payment.logo.as_deref(),
        });
    let body = PaymentBody {
        tx_ref: &payment.reference,
        amount: payment.amount.to_api(),
        currency: payment.amount.currency(),
        redirect_url: payment.redirect_url.trim(),
        customer: CustomerBody {
            email: payment.email.trim(),
            name: payment.customer_name.as_deref(),
            phonenumber: payment.phone_number.as_deref(),
        },
        payment_options: (!payment.payment_options.is_empty()).then(|| payment.payment_options.join(",")),
        customizations,
        meta: payment.meta.as_ref(),
        payment_plan: payment.payment_plan,
        subaccounts: payment.splits.iter().map(PaymentSplit::to_api).collect(),
    };
    serde_json::to_value(body).map_err(|_| FlutterwaveError::InvalidResponse)
}

#[derive(Serialize)]
struct CustomerBody<'a> {
    email: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phonenumber: Option<&'a str>,
}

#[derive(Serialize)]
struct Customizations<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    logo: Option<&'a str>,
}

/// A started payment: send the customer to `link`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentLink {
    /// The hosted checkout page to redirect the customer to.
    pub link: String,
    /// Your reference for the payment.
    pub reference: String,
}

#[derive(Deserialize)]
struct RawLink {
    link: String,
}

/// A transaction's state at Flutterwave.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransactionStatus {
    /// Paid.
    Successful,
    /// The charge failed.
    Failed,
    /// Waiting on the customer or bank.
    Pending,
    /// The customer cancelled checkout.
    Cancelled,
    /// A status this crate doesn't know yet.
    #[serde(untagged)]
    Other(String),
}

impl std::fmt::Display for TransactionStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::Successful => "successful",
            Self::Failed => "failed",
            Self::Pending => "pending",
            Self::Cancelled => "cancelled",
            Self::Other(other) => other,
        };
        f.write_str(text)
    }
}

/// A transaction as Flutterwave's verify endpoints report it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transaction {
    /// Flutterwave's id for the transaction, used for refunds.
    pub id: u64,
    /// Your reference (`tx_ref`).
    pub reference: String,
    /// Flutterwave's own reference (`flw_ref`).
    pub flw_ref: Option<String>,
    /// The transaction's state.
    pub status: TransactionStatus,
    /// The amount of the transaction, excluding any fee the customer paid.
    pub amount: Money,
    /// What the customer was charged, including any fee they bore.
    pub charged_amount: Option<Money>,
    /// How it was paid, such as `card` or `bank_transfer`.
    pub payment_type: Option<String>,
    /// When it was created, as Flutterwave's ISO 8601 text.
    pub created_at: Option<String>,
    /// The customer's email address.
    pub customer_email: Option<String>,
    /// The `meta` given when the payment started.
    pub meta: Value,
    /// The card, for card payments. Its reusable token is left out: get it with
    /// [`Flutterwave::saved_card`] when you mean to charge the card again.
    pub card: Option<Card>,
}

/// The card a payment was made with, without its reusable token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    /// The card's brand, such as `MASTERCARD` or `VISA`.
    pub brand: Option<String>,
    /// The first six digits, which identify the issuer.
    pub first_six: Option<String>,
    /// The last four digits.
    pub last_four: Option<String>,
    /// The expiry, as `MM/YY`.
    pub expiry: Option<String>,
    /// The issuing bank's description of the card.
    pub issuer: Option<String>,
    /// The issuing country, such as `NG`.
    pub country: Option<String>,
}

impl Transaction {
    /// Whether Flutterwave reports the transaction as paid.
    #[must_use]
    pub fn is_paid(&self) -> bool {
        self.status == TransactionStatus::Successful
    }

    /// Succeed only if the transaction was paid, in full, in the expected currency.
    ///
    /// Call this with the amount your order expects, taken from your own database, never from
    /// the request.
    pub fn ensure_paid(&self, expected: Money) -> Result<(), FlutterwaveError> {
        if !self.is_paid() {
            return Err(FlutterwaveError::NotPaid {
                reference: self.reference.clone(),
                status: self.status.clone(),
            });
        }
        if self.amount != expected {
            return Err(FlutterwaveError::AmountMismatch {
                reference: self.reference.clone(),
                expected,
                paid: self.amount,
            });
        }

        Ok(())
    }
}

/// The transaction fields Flutterwave sends, before they're checked and typed.
#[derive(Deserialize)]
pub(crate) struct RawTransaction {
    pub(crate) id: u64,
    pub(crate) tx_ref: String,
    #[serde(default)]
    flw_ref: Option<String>,
    pub(crate) status: TransactionStatus,
    pub(crate) amount: Number,
    pub(crate) currency: String,
    #[serde(default)]
    charged_amount: Option<Number>,
    #[serde(default)]
    payment_type: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    customer: Option<RawCustomer>,
    #[serde(default)]
    meta: Value,
    #[serde(default)]
    pub(crate) card: Option<RawCard>,
}

#[derive(Deserialize)]
struct RawCustomer {
    email: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct RawCard {
    #[serde(default, rename = "type")]
    brand: Option<String>,
    #[serde(default)]
    first_6digits: Option<String>,
    #[serde(default)]
    last_4digits: Option<String>,
    #[serde(default)]
    expiry: Option<String>,
    #[serde(default)]
    issuer: Option<String>,
    #[serde(default)]
    country: Option<String>,
    #[serde(default)]
    pub(crate) token: Option<String>,
}

impl RawCard {
    pub(crate) fn card(&self) -> Card {
        Card {
            brand: self.brand.clone(),
            first_six: self.first_6digits.clone(),
            last_four: self.last_4digits.clone(),
            expiry: self.expiry.clone(),
            issuer: self.issuer.clone(),
            country: self.country.clone(),
        }
    }
}

impl TryFrom<RawTransaction> for Transaction {
    type Error = FlutterwaveError;

    fn try_from(raw: RawTransaction) -> Result<Self, Self::Error> {
        let currency: Currency = raw.currency.parse()?;
        let money = |number: &Number| Money::from_api(number, currency).map_err(|_| FlutterwaveError::InvalidResponse);

        Ok(Self {
            id: raw.id,
            reference: raw.tx_ref,
            flw_ref: raw.flw_ref,
            status: raw.status,
            amount: money(&raw.amount)?,
            charged_amount: raw.charged_amount.as_ref().map(money).transpose()?,
            payment_type: raw.payment_type,
            created_at: raw.created_at,
            customer_email: raw.customer.and_then(|customer| customer.email),
            meta: raw.meta,
            card: raw.card.as_ref().map(RawCard::card),
        })
    }
}

#[derive(Deserialize)]
struct Envelope<T> {
    status: String,
    #[serde(default)]
    message: String,
    data: Option<T>,
}

/// A client for Flutterwave's API. Resolve it with `Inject<Flutterwave>`.
#[derive(Clone)]
pub struct Flutterwave {
    secret_key: Secret,
    public_key: Option<String>,
    timeout: laravel::time::ExactDuration,
    test_mode: bool,
    pub(crate) transfers_enabled: bool,
    pub(crate) transfer_limits: Vec<String>,
}

impl std::fmt::Debug for Flutterwave {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Flutterwave")
            .field("secret_key", &self.secret_key)
            .finish_non_exhaustive()
    }
}

impl Flutterwave {
    /// A client using the given configuration.
    #[must_use]
    pub fn new(config: &FlutterwaveConfig) -> Self {
        Self {
            secret_key: config.secret_key.clone(),
            public_key: config.public_key.clone().filter(|key| !key.is_empty()),
            timeout: config.timeout,
            test_mode: config.is_test(),
            transfers_enabled: config.transfers_enabled,
            transfer_limits: config.transfer_limits.clone(),
        }
    }

    fn request(&self) -> PendingRequest {
        client::base_url(API_BASE_URL)
            .token(self.secret_key.expose())
            .accept_json()
            .timeout(self.timeout)
    }

    /// A `GET` request to a path on Flutterwave's API.
    pub(crate) fn get(&self, path: &str) -> PendingRequest {
        self.request().get(path)
    }

    /// A `POST` request to a path on Flutterwave's API.
    pub(crate) fn post(&self, path: &str) -> PendingRequest {
        self.request().post(path)
    }

    /// A `PUT` request to a path on Flutterwave's API.
    pub(crate) fn put(&self, path: &str) -> PendingRequest {
        self.request().put(path)
    }

    /// Whether the client uses a test-mode key.
    #[must_use]
    pub fn is_test_mode(&self) -> bool {
        self.test_mode
    }

    /// Send a request and return its `data`.
    pub(crate) async fn send<T: serde::de::DeserializeOwned>(request: PendingRequest) -> Result<T, FlutterwaveError> {
        let response = match request.await {
            Ok(response) => response,
            Err(client::Error::Connection(_)) => return Err(FlutterwaveError::Unavailable),
            Err(_) => return Err(FlutterwaveError::InvalidResponse),
        };
        let status = response.status().as_u16();

        let Ok(envelope) = response.json::<Envelope<Value>>() else {
            return Err(if response.successful() {
                FlutterwaveError::InvalidResponse
            } else {
                FlutterwaveError::Api {
                    status,
                    message: String::new(),
                }
            });
        };

        match envelope.data {
            Some(data) if envelope.status == "success" && response.successful() => {
                let shape = shape(&data);
                serde_json::from_value(data).map_err(|error| {
                    // The field names and types, never the values: enough to see what changed.
                    tracing::warn!(
                        expected = std::any::type_name::<T>(),
                        problem = ?error.classify(),
                        line = error.line(),
                        %shape,
                        "Couldn't read a response from Flutterwave"
                    );
                    FlutterwaveError::InvalidResponse
                })
            }
            // Flutterwave often puts the reason in `data`, such as "Insufficient Wallet Balance".
            Some(Value::String(detail)) if !detail.is_empty() && detail != envelope.message => {
                Err(FlutterwaveError::Api {
                    status,
                    message: truncate(&format!("{}: {detail}", envelope.message)),
                })
            }
            _ => Err(FlutterwaveError::Api {
                status,
                message: truncate(&envelope.message),
            }),
        }
    }

    /// Start a payment and get the hosted checkout link for the customer.
    pub async fn initialize(&self, payment: InitializePayment) -> Result<PaymentLink, FlutterwaveError> {
        let body = payment_body(&payment)?;

        let raw: RawLink = Self::send(self.post("/v3/payments").json(&body)).await?;
        // Customers are redirected here, so it must be Flutterwave's own checkout.
        if !is_flutterwave_url(&raw.link, self.test_mode) {
            return Err(FlutterwaveError::InvalidResponse);
        }

        Ok(PaymentLink {
            link: raw.link,
            reference: payment.reference,
        })
    }

    /// The settings for Flutterwave's inline checkout (`FlutterwaveCheckout(...)` in the
    /// browser), for paying without leaving your page.
    ///
    /// Render the returned JSON into your page and pass it to `FlutterwaveCheckout`. It holds
    /// your public key, never the secret one. As with hosted checkout, verify the payment on your
    /// server with [`Flutterwave::verify_payment`] afterwards: the browser can't be trusted.
    pub fn inline_checkout(&self, payment: &InitializePayment) -> Result<Value, FlutterwaveError> {
        let public_key = self.public_key.as_deref().ok_or(FlutterwaveError::MissingPublicKey)?;
        let mut body = payment_body(payment)?;
        body["public_key"] = public_key.into();
        Ok(body)
    }

    /// Look a transaction up by Flutterwave's id, such as the `transaction_id` in the redirect.
    ///
    /// This only reports what Flutterwave knows. To check that an order was paid, use
    /// [`Flutterwave::verify_payment`] with the order's own reference and amount.
    pub async fn verify(&self, id: u64) -> Result<Transaction, FlutterwaveError> {
        let raw: RawTransaction = Self::send(
            self.get("/v3/transactions/{id}/verify")
                .url_parameters([("id", id.to_string())]),
        )
        .await
        .map_err(|error| not_found(error, &id.to_string()))?;
        if raw.id != id {
            return Err(FlutterwaveError::InvalidResponse);
        }

        raw.try_into()
    }

    /// Look a transaction up by your reference (`tx_ref`).
    pub async fn verify_by_reference(&self, reference: &str) -> Result<Transaction, FlutterwaveError> {
        validate_reference(reference)?;

        let raw: RawTransaction = Self::send(
            self.get("/v3/transactions/verify_by_reference")
                .query([("tx_ref", reference)]),
        )
        .await
        .map_err(|error| not_found(error, reference))?;
        if raw.tx_ref != reference {
            return Err(FlutterwaveError::InvalidResponse);
        }

        raw.try_into()
    }

    /// Verify that the payment with your reference was paid in full, in the expected currency.
    ///
    /// Run this on your server before fulfilling an order, with the reference and amount from your
    /// own database. The redirect back from checkout, including its `status` and
    /// `transaction_id`, can be forged.
    pub async fn verify_payment(&self, reference: &str, expected: Money) -> Result<Transaction, FlutterwaveError> {
        let transaction = self.verify_by_reference(reference).await?;
        transaction.ensure_paid(expected)?;

        Ok(transaction)
    }
}

/// A JSON value's structure, with every value replaced by its type, such as
/// `{id: number, status: string}`.
fn shape(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(_) => "bool".into(),
        Value::Number(_) => "number".into(),
        Value::String(_) => "string".into(),
        Value::Array(items) => format!("[{}]", items.first().map_or_else(String::new, shape)),
        Value::Object(object) => {
            let fields: Vec<String> = object
                .iter()
                .map(|(key, value)| format!("{key}: {}", shape(value)))
                .collect();
            format!("{{{}}}", fields.join(", "))
        }
    }
}

fn truncate(message: &str) -> String {
    message.chars().take(200).collect()
}

/// Flutterwave's domains for live checkout.
const LIVE_DOMAINS: &[&str] = &["flutterwave.com"];

/// Flutterwave's domains for test-mode checkout, such as `checkout-v2.dev-flutterwave.com`. A live
/// key never accepts them, so a real customer is never sent to a test page.
const TEST_DOMAINS: &[&str] = &["flutterwave.com", "dev-flutterwave.com", "f4b-flutterwave.com"];

/// Whether a URL is an `https` page on Flutterwave's own domains for this mode.
pub(crate) fn is_flutterwave_url(url: &str, test_mode: bool) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.contains(['@', ':']) {
        return false;
    }

    let domains = if test_mode { TEST_DOMAINS } else { LIVE_DOMAINS };
    domains
        .iter()
        .any(|domain| host == *domain || host.strip_suffix(domain).is_some_and(|sub| sub.ends_with('.')))
}

/// Flutterwave answers an unknown transaction with a `400` and "No transaction was found".
fn not_found(error: FlutterwaveError, what: &str) -> FlutterwaveError {
    match error {
        FlutterwaveError::Api {
            status: 400 | 404,
            message,
        } if message.contains("No transaction was found") => FlutterwaveError::TransactionNotFound(what.to_owned()),
        other => other,
    }
}

/// Check a bank code and account number: letters and digits only, of sensible lengths.
pub(crate) fn validate_account(bank_code: &str, account_number: &str) -> Result<(), FlutterwaveError> {
    let valid = |text: &str, max: usize| {
        let text = text.trim();
        !text.is_empty() && text.len() <= max && text.bytes().all(|byte| byte.is_ascii_alphanumeric())
    };
    if !valid(bank_code, 20) {
        return Err(FlutterwaveError::InvalidField("bank code"));
    }
    if !valid(account_number, 34) {
        return Err(FlutterwaveError::InvalidField("account number"));
    }
    Ok(())
}

/// Reject empty or obviously invalid email addresses before they reach Flutterwave.
pub(crate) fn validate_email(email: &str) -> Result<(), FlutterwaveError> {
    let email = email.trim();
    let valid = email.len() <= 254
        && !email.chars().any(char::is_whitespace)
        && email
            .split_once('@')
            .is_some_and(|(user, domain)| !user.is_empty() && domain.contains('.') && !domain.starts_with('.'));

    if valid {
        Ok(())
    } else {
        Err(FlutterwaveError::InvalidEmail)
    }
}

/// Allow references made of letters, digits, `-`, `_`, `.` and `=`.
pub(crate) fn validate_reference(reference: &str) -> Result<(), FlutterwaveError> {
    let valid = !reference.is_empty()
        && reference.len() <= MAX_REFERENCE_LEN
        && reference
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'=' | b'_'));

    if valid {
        Ok(())
    } else {
        Err(FlutterwaveError::InvalidReference)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shape_has_no_values() {
        let data = serde_json::json!({"id": 7, "email": "ada@example.com", "meta": {"tags": ["a"]}, "x": null});
        let shape = shape(&data);
        assert!(!shape.contains("ada@example.com") && !shape.contains('7'));
        assert!(shape.contains("email: string") && shape.contains("tags: [string]") && shape.contains("x: null"));
    }

    #[test]
    fn only_flutterwave_hosts_are_accepted() {
        for test_mode in [false, true] {
            assert!(is_flutterwave_url(
                "https://checkout.flutterwave.com/v3/hosted/pay/flwlnk-01abc",
                test_mode
            ));
        }
        // Seen from the real test-mode API.
        assert!(is_flutterwave_url(
            "https://checkout-v2.dev-flutterwave.com/v3/hosted/pay/x",
            true
        ));
        assert!(!is_flutterwave_url(
            "https://checkout-v2.dev-flutterwave.com/v3/hosted/pay/x",
            false
        ));
        assert!(!is_flutterwave_url("https://evil-dev-flutterwave.com/x", true));
        assert!(!is_flutterwave_url("http://checkout.flutterwave.com/x", true));
        assert!(!is_flutterwave_url("https://flutterwave.com.evil.example/x", true));
        assert!(!is_flutterwave_url("https://evilflutterwave.com/x", true));
        assert!(!is_flutterwave_url(
            "https://checkout.flutterwave.com@evil.example/x",
            true
        ));
        assert!(!is_flutterwave_url("https://checkout.flutterwave.com:8443/x", true));
    }
}
