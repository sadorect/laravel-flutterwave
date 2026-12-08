//! A small Laravel Rust app for trying laravel-flutterwave end to end.
//!
//! See `TESTING.md` in the repository root. In short:
//!
//! ```shell
//! cp .env.example .env && cargo run -- key:generate
//! cargo run -- migrate
//! cargo run            # http://localhost:8000
//! ```
//!
//! Then expose it on a public https address (a tunnel), and set `APP_URL` and the webhook URL in
//! the Flutterwave dashboard to that address.

use std::process::ExitCode;

use laravel::Application;
use laravel::event::Event;
use laravel::model::{create, model, update};
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::view::Html;
use laravel_flutterwave::{
    Billable, ChargeFailed, ChargeSavedCard, ChargeSucceeded, CreateRefund, Currency, Flutterwave,
    FlutterwaveServiceProvider, FlutterwaveSubscription, InitializePayment, InitiateTransfer, Money, PaymentSplit,
    SubscriptionChanged, TransferSettled, WebhookReceived,
};
use subtle::ConstantTimeEq;

laravel::db::migrations!(fn migrations = "database/migrations");

fn main() -> ExitCode {
    Application::configure()
        .with_migrations(migrations())
        .with_providers(|providers| {
            providers.add(FlutterwaveServiceProvider);
        })
        .with_middleware(|middleware, _| {
            // A tunnel forwards from this machine, so trust it for the client's address and https.
            middleware.trust_proxies(["127.0.0.1", "::1"]);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/", home);
                route.post("/pay", pay);
                route.get("/flutterwave/callback", callback);
                route.post("/refund", refund);
                route.get("/inline", inline);
                route.post("/subscribe", subscribe);
                route.post("/subscription/cancel", cancel_subscription);
                route.post("/saved-card", charge_saved_card);
                route.post("/transfer", transfer);
            });
        })
        .with_events(|events, _| {
            events.listen(log_webhook);
            events.listen(fulfil_order);
            events.listen(log_failed_charge);
            events.listen(log_transfer);
            events.listen(log_subscription);
        })
        .run()
}

#[model]
pub struct Order {
    pub id: i64,
    pub reference: String,
    pub email: String,
    pub amount: i64,
    pub currency: String,
    pub status: String,
    pub transaction_id: Option<i64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Order {
    fn price(&self) -> laravel::Result<Money> {
        let currency: Currency = self.currency.parse().map_err(|_| laravel::abort(500))?;
        Ok(Money::subunit(
            u64::try_from(self.amount).map_err(|_| laravel::abort(500))?,
            currency,
        ))
    }
}

/// The demo has one customer, identified by the email typed into the form.
struct DemoCustomer {
    email: String,
}

impl Billable for DemoCustomer {
    const BILLABLE_TYPE: &'static str = "demo";

    fn billable_id(&self) -> i64 {
        1
    }

    fn billing_email(&self) -> String {
        self.email.clone()
    }
}

#[model]
pub struct WebhookLog {
    pub id: i64,
    pub event: String,
    pub summary: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

// Pages

/// `GET /`: the forms, and what has happened so far.
pub async fn home() -> laravel::Result<Html> {
    let orders = Order::query().order_by(Order::id.desc()).limit(10).get().await?;
    let logs = WebhookLog::query()
        .order_by(WebhookLog::id.desc())
        .limit(20)
        .get()
        .await?;
    let csrf = laravel::session::csrf_field()?;
    let subscription = DemoCustomer { email: String::new() }
        .billing()
        .subscription("default")
        .await?;
    let subscription_state = match &subscription {
        Some(subscription) => format!(
            "<p>Subscription to plan <code>{}</code>: <strong>{}</strong>{}.</p>
             <form method=\"POST\" action=\"/subscription/cancel\">{csrf}<button>Cancel subscription</button></form>",
            subscription.plan_id,
            escape(&subscription.status),
            subscription
                .last_transaction_id
                .map(|id| format!(", last payment {id}"))
                .unwrap_or_default(),
        ),
        None => "<p>No subscription yet.</p>".to_owned(),
    };
    let split_note = if env("DEMO_SUBACCOUNT").is_empty() {
        "Set <code>DEMO_SUBACCOUNT</code> to an <code>RS_…</code> code to try split payments.".to_owned()
    } else {
        format!(
            "<label class=\"check\"><input type=\"checkbox\" name=\"split\" value=\"on\"> Split with <code>{}</code></label>",
            escape(&env("DEMO_SUBACCOUNT"))
        )
    };

    let order_rows: String = orders
        .iter()
        .map(|order| {
            let price = order.price().map(|price| price.to_string()).unwrap_or_default();
            format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape(&order.reference),
                escape(&order.email),
                escape(&price),
                escape(&order.status),
                order.transaction_id.map(|id| id.to_string()).unwrap_or_default(),
            )
        })
        .collect();
    let log_rows: String = logs
        .iter()
        .map(|log| {
            format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape(&log.created_at.to_string()),
                escape(&log.event),
                escape(&log.summary)
            )
        })
        .collect();

    Ok(page(&format!(
        r#"<h1>laravel-flutterwave demo</h1>
<p class="note">Test mode only. Pay with card <code>5531 8866 5214 2950</code>, CVV <code>564</code>, expiry <code>09/32</code>, PIN <code>3310</code>, OTP <code>12345</code>.</p>

<section>
  <h2>1. Pay</h2>
  <form method="POST" action="/pay">{csrf}
    <label>Email <input name="email" type="email" required value="ada@example.com"></label>
    <label>Amount (₦) <input name="amount" required value="100.00" inputmode="decimal"></label>
    {split_note}
    <button>Pay with Flutterwave</button>
  </form>
  <p class="note">Or <a href="/inline">pay ₦100 with inline checkout</a>, without leaving the page (needs <code>FLUTTERWAVE_PUBLIC_KEY</code>).</p>
</section>

<section>
  <h2>Subscribe</h2>
  {subscription_state}
  <form method="POST" action="/subscribe">{csrf}
    <label>Email <input name="email" type="email" required value="ada@example.com"></label>
    <label>Plan id <input name="plan" required value="{plan}" inputmode="numeric"></label>
    <button>Subscribe</button>
  </form>
</section>

<section>
  <h2>2. Refund (admin)</h2>
  <p class="note">Needs your <code>DEMO_ADMIN_TOKEN</code>. Leave the amount empty for a full refund. Flutterwave's minimum is ₦100.</p>
  <form method="POST" action="/refund">{csrf}
    <label>Admin token <input name="token" type="password" required autocomplete="off"></label>
    <label>Order reference <input name="reference" required placeholder="demo-..."></label>
    <label>Amount (₦) <input name="amount" placeholder="full refund" inputmode="decimal"></label>
    <button>Refund</button>
  </form>
</section>

<section>
  <h2>Charge a saved card (admin)</h2>
  <p class="note">Charges the card of a paid card order again, without checkout. The bank may ask the customer to authenticate.</p>
  <form method="POST" action="/saved-card">{csrf}
    <label>Admin token <input name="token" type="password" required autocomplete="off"></label>
    <label>Paid card order reference <input name="reference" required placeholder="demo-..."></label>
    <label>Amount (₦) <input name="amount" required value="100.00" inputmode="decimal"></label>
    <button>Charge saved card</button>
  </form>
</section>

<section>
  <h2>Transfer (admin)</h2>
  <p class="note">Needs <code>FLUTTERWAVE_TRANSFERS_ENABLED=true</code> and this server's IP whitelisted in the dashboard. In test mode use bank <code>044</code>, account <code>0690000040</code>.</p>
  <form method="POST" action="/transfer">{csrf}
    <label>Admin token <input name="token" type="password" required autocomplete="off"></label>
    <label>Bank code <input name="bank_code" required value="044"></label>
    <label>Account number <input name="account_number" required value="0690000040"></label>
    <label>Amount (₦) <input name="amount" required value="100.00" inputmode="decimal"></label>
    <button>Send transfer</button>
  </form>
</section>

<section>
  <h2>Orders</h2>
  <table><tr><th>Reference</th><th>Email</th><th>Amount</th><th>Status</th><th>Transaction id</th></tr>{order_rows}</table>
</section>

<section>
  <h2>Webhooks received</h2>
  <p class="note">Refresh after paying. Webhook URL: <code>{webhook}</code></p>
  <table><tr><th>When</th><th>Event</th><th>Summary</th></tr>{log_rows}</table>
</section>"#,
        webhook = escape(&format!("{}/api/flutterwave/webhook", env("APP_URL"))),
        plan = escape(&env("DEMO_PLAN_ID")),
    )))
}

#[laravel::input]
pub struct PayForm {
    email: String,
    amount: String,
    split: Option<String>,
}

/// `POST /pay`: store an order and send the customer to Flutterwave.
pub async fn pay(flutterwave: Inject<Flutterwave>, request: Request) -> laravel::Result<Redirect> {
    let form: PayForm = request.parse()?;
    let price =
        Money::parse_major(&form.amount, Currency::Ngn).map_err(|error| laravel::abort_with(422, error.to_string()))?;
    let reference = format!("demo-{}", laravel::str::random(16).to_lowercase());

    // The order's price is stored before checkout. It's what the payment is checked against.
    create!(Order {
        reference: &reference,
        email: &form.email,
        amount: i64::try_from(price.subunits()).map_err(|_| laravel::abort(422))?,
        currency: price.currency().code(),
        status: "pending",
        transaction_id: None,
    })
    .await?;

    let mut payment = InitializePayment::new(
        &reference,
        &form.email,
        price,
        format!("{}/flutterwave/callback", env("APP_URL")),
    )
    .title("laravel-flutterwave demo");
    if form.split.as_deref() == Some("on") && !env("DEMO_SUBACCOUNT").is_empty() {
        payment = payment.split(PaymentSplit::new(env("DEMO_SUBACCOUNT")));
    }
    let started = flutterwave.initialize(payment).await?;

    Ok(Redirect::to(started.link))
}

#[laravel::query]
pub struct CallbackQuery {
    tx_ref: String,
    status: Option<String>,
}

/// `GET /flutterwave/callback`: the customer is back from checkout.
///
/// The `status` and `transaction_id` in the URL come from the browser, so they're only shown,
/// never trusted: the order is verified with its own reference and price.
pub async fn callback(flutterwave: Inject<Flutterwave>, Query(query): Query<CallbackQuery>) -> laravel::Result<Html> {
    let Some(mut order) = Order::first_where(Order::reference.eq(&query.tx_ref)).await? else {
        return subscription_callback(&flutterwave, &query.tx_ref).await;
    };
    let claimed = query.status.as_deref().unwrap_or("(none)");

    let message = match flutterwave.verify_payment(&order.reference, order.price()?).await {
        Ok(transaction) => {
            let id = i64::try_from(transaction.id).map_err(|_| laravel::abort(500))?;
            update!(order {
                status: "paid",
                transaction_id: Some(id),
            })
            .await?;
            format!(
                "<h1>Paid</h1><p>{} received for {} (transaction id {}).</p>",
                escape(&transaction.amount.to_string()),
                escape(&order.reference),
                transaction.id,
            )
        }
        Err(error) => format!("<h1>Not paid</h1><p>{}</p>", escape(&error.to_string())),
    };

    Ok(page(&format!(
        "{message}<p class=\"note\">The redirect said <code>{}</code>; this page only trusts Flutterwave's API.</p><p><a href=\"/\">Back</a></p>",
        escape(claimed)
    )))
}

#[laravel::input]
pub struct RefundForm {
    token: String,
    reference: String,
    amount: Option<String>,
}

/// `POST /refund`: refund an order, in full or in part. Admin only.
pub async fn refund(flutterwave: Inject<Flutterwave>, request: Request) -> laravel::Result<Html> {
    let form: RefundForm = request.parse()?;

    admin(&form.token)?;

    let Some(order) = Order::first_where(Order::reference.eq(&form.reference)).await? else {
        return Ok(page("<h1>Unknown order</h1><p><a href=\"/\">Back</a></p>"));
    };
    let Some(transaction_id) = order.transaction_id.and_then(|id| u64::try_from(id).ok()) else {
        return Ok(page(
            "<h1>Refund refused</h1><p>This order has no verified payment yet.</p><p><a href=\"/\">Back</a></p>",
        ));
    };

    let request = match form
        .amount
        .as_deref()
        .map(str::trim)
        .filter(|amount| !amount.is_empty())
    {
        Some(amount) => Money::parse_major(amount, Currency::Ngn)
            .map(|amount| CreateRefund::partial(transaction_id, amount))
            .map_err(|error| laravel::abort_with(422, error.to_string()))?,
        None => CreateRefund::full(transaction_id),
    };

    let body = match flutterwave.refund(request.comments("laravel-flutterwave demo")).await {
        Ok(refund) => {
            log(
                "Refund",
                format!("{} {} ({})", order.reference, refund.amount, refund.status_detail),
            )
            .await?;
            format!(
                "<h1>Refund started</h1><p>{} for {}: {}.</p>",
                escape(&refund.amount.to_string()),
                escape(&order.reference),
                escape(&refund.status_detail)
            )
        }
        Err(error) => format!("<h1>Refund refused</h1><p>{}</p>", escape(&error.to_string())),
    };

    Ok(page(&format!("{body}<p><a href=\"/\">Back</a></p>")))
}

/// The customer is back from a subscription's first payment. The webhook activates the stored
/// subscription; this page only shows whether the payment went through.
async fn subscription_callback(flutterwave: &Flutterwave, reference: &str) -> laravel::Result<Html> {
    let Some(stored) =
        FlutterwaveSubscription::first_where(FlutterwaveSubscription::checkout_reference.eq(reference)).await?
    else {
        return Ok(page("<h1>Unknown order</h1><p><a href=\"/\">Back</a></p>"));
    };
    let message = match flutterwave.verify_payment(reference, stored.price()?).await {
        Ok(paid) => format!(
            "<h1>Subscribed</h1><p>{} paid. The subscription is activated when Flutterwave's webhook arrives; refresh the home page.</p>",
            escape(&paid.amount.to_string())
        ),
        Err(error) => format!("<h1>Not paid</h1><p>{}</p>", escape(&error.to_string())),
    };
    Ok(page(&format!("{message}<p><a href=\"/\">Back</a></p>")))
}

/// `GET /inline`: pay ₦100 with Flutterwave's inline checkout, without leaving the page.
pub async fn inline(flutterwave: Inject<Flutterwave>) -> laravel::Result<Html> {
    let price = Money::major(100, Currency::Ngn)?;
    let reference = format!("demo-{}", laravel::str::random(16).to_lowercase());
    let payment = InitializePayment::new(
        &reference,
        "ada@example.com",
        price,
        format!("{}/flutterwave/callback", env("APP_URL")),
    )
    .title("laravel-flutterwave demo (inline)");
    // Fails before the order is stored when there's no public key.
    let settings = match flutterwave.inline_checkout(&payment) {
        Ok(settings) => settings,
        Err(error) => {
            return Ok(page(&format!(
                "<h1>Inline checkout unavailable</h1><p>{}</p><p><a href=\"/\">Back</a></p>",
                escape(&error.to_string())
            )));
        }
    };
    create!(Order {
        reference: &reference,
        email: "ada@example.com",
        amount: i64::try_from(price.subunits()).map_err(|_| laravel::abort(500))?,
        currency: price.currency().code(),
        status: "pending",
        transaction_id: None,
    })
    .await?;

    // `</` is escaped so the JSON can't close the script element.
    let settings = serde_json::to_string(&settings)
        .map_err(|_| laravel::abort(500))?
        .replace("</", "<\\/");
    Ok(page(&format!(
        r#"<h1>Inline checkout</h1>
<p>Order <code>{reference}</code>: ₦100.00. Flutterwave's checkout opens over this page; afterwards it sends you to the callback, which verifies the payment on the server.</p>
<button id="pay">Pay ₦100</button>
<script src="https://checkout.flutterwave.com/v3.js"></script>
<script>
  const settings = {settings};
  document.getElementById("pay").addEventListener("click", () => FlutterwaveCheckout(settings));
</script>
<p><a href="/">Back</a></p>"#,
        reference = escape(&reference),
    )))
}

#[laravel::input]
pub struct SubscribeForm {
    email: String,
    plan: String,
}

/// `POST /subscribe`: send the customer to checkout for a plan's first payment.
pub async fn subscribe(flutterwave: Inject<Flutterwave>, request: Request) -> laravel::Result<Response> {
    let form: SubscribeForm = request.parse()?;
    let plan: u64 = form
        .plan
        .trim()
        .parse()
        .map_err(|_| laravel::abort_with(422, "The plan id must be a number."))?;
    let customer = DemoCustomer { email: form.email };
    let started = customer
        .billing()
        .subscribe("default", plan)
        .checkout(&flutterwave, &format!("{}/flutterwave/callback", env("APP_URL")))
        .await;
    match started {
        Ok(link) => Ok(Redirect::to(link.link).into_response()),
        Err(error) => Ok(page(&format!(
            "<h1>Can't subscribe</h1><p>{}</p><p><a href=\"/\">Back</a></p>",
            escape(&error.to_string())
        ))
        .into_response()),
    }
}

/// `POST /subscription/cancel`: cancel the demo customer's subscription.
pub async fn cancel_subscription(flutterwave: Inject<Flutterwave>) -> laravel::Result<Html> {
    let customer = DemoCustomer { email: String::new() };
    let Some(mut subscription) = customer.billing().subscription("default").await? else {
        return Ok(page("<h1>No subscription</h1><p><a href=\"/\">Back</a></p>"));
    };
    let body = match subscription.cancel(&flutterwave).await {
        Ok(()) => format!("<h1>Cancelled</h1><p>Status: {}.</p>", escape(&subscription.status)),
        Err(error) => format!("<h1>Couldn't cancel</h1><p>{}</p>", escape(&error.to_string())),
    };
    Ok(page(&format!("{body}<p><a href=\"/\">Back</a></p>")))
}

fn admin(token: &str) -> laravel::Result<()> {
    let expected = env("DEMO_ADMIN_TOKEN");
    if expected.len() < 24 || !bool::from(expected.as_bytes().ct_eq(token.as_bytes())) {
        tracing::warn!("Rejected a demo admin action with a wrong token");
        return Err(laravel::abort(403));
    }
    Ok(())
}

#[laravel::input]
pub struct SavedCardForm {
    token: String,
    reference: String,
    amount: String,
}

/// `POST /saved-card`: charge the card of a paid order again. Admin only.
pub async fn charge_saved_card(flutterwave: Inject<Flutterwave>, request: Request) -> laravel::Result<Html> {
    let form: SavedCardForm = request.parse()?;
    admin(&form.token)?;
    let price =
        Money::parse_major(&form.amount, Currency::Ngn).map_err(|error| laravel::abort_with(422, error.to_string()))?;
    let Some(paid) = Order::first_where(Order::reference.eq(&form.reference)).await? else {
        return Ok(page("<h1>Unknown order</h1><p><a href=\"/\">Back</a></p>"));
    };
    let Some(transaction_id) = paid.transaction_id.and_then(|id| u64::try_from(id).ok()) else {
        return Ok(page(
            "<h1>Not paid</h1><p>That order has no verified payment.</p><p><a href=\"/\">Back</a></p>",
        ));
    };

    let result: laravel::Result<_> = async {
        let saved = flutterwave.saved_card(transaction_id).await?;
        let reference = format!("demo-{}", laravel::str::random(16).to_lowercase());
        create!(Order {
            reference: &reference,
            email: &saved.email,
            amount: i64::try_from(price.subunits()).map_err(|_| laravel::abort(422))?,
            currency: price.currency().code(),
            status: "pending",
            transaction_id: None,
        })
        .await?;
        let charged = flutterwave
            .charge_saved_card(ChargeSavedCard::new(
                saved.token,
                saved.email,
                price,
                &reference,
                format!("{}/flutterwave/callback", env("APP_URL")),
            ))
            .await?;
        Ok((reference, saved.card, charged))
    }
    .await;

    let body = match result {
        Ok((reference, card, charged)) => {
            let next = match &charged.authorization_url {
                Some(url) => format!(
                    "<p>The bank wants the customer to authenticate: <a href=\"{}\">authenticate the charge</a>. Flutterwave returns them to the callback.</p>",
                    escape(url)
                ),
                None => "<p>The webhook marks the order paid once Flutterwave confirms it.</p>".to_owned(),
            };
            format!(
                "<h1>Charge started</h1><p>{} to {} ending {}, order {}: <strong>{}</strong>.</p>{next}",
                escape(&charged.transaction.amount.to_string()),
                escape(card.brand.as_deref().unwrap_or("card")),
                escape(card.last_four.as_deref().unwrap_or("????")),
                escape(&reference),
                escape(&charged.transaction.status.to_string()),
            )
        }
        Err(error) => format!("<h1>Charge refused</h1><p>{}</p>", escape(&error.to_string())),
    };
    Ok(page(&format!("{body}<p><a href=\"/\">Back</a></p>")))
}

#[laravel::input]
pub struct TransferForm {
    token: String,
    bank_code: String,
    account_number: String,
    amount: String,
}

/// `POST /transfer`: send money to a bank account. Admin only.
pub async fn transfer(flutterwave: Inject<Flutterwave>, request: Request) -> laravel::Result<Html> {
    let form: TransferForm = request.parse()?;
    admin(&form.token)?;

    let result: laravel::Result<_> = async {
        let amount = Money::parse_major(&form.amount, Currency::Ngn)?;
        // Refused here, before any lookup, when transfers are off or the amount is over the limit.
        flutterwave.check_transfer(amount)?;
        let name = flutterwave
            .resolve_account(&form.bank_code, &form.account_number)
            .await
            .map(|account| account.account_name)
            .unwrap_or_else(|_| "(lookup unavailable)".to_owned());
        let reference = format!("demo-payout-{}", laravel::str::random(12).to_lowercase());
        let sent = flutterwave
            .transfer(
                InitiateTransfer::new(&form.bank_code, &form.account_number, amount, &reference)
                    .narration("laravel-flutterwave demo"),
            )
            .await?;
        Ok(format!(
            "{} to {name}: {} ({})",
            sent.amount, sent.status, sent.reference
        ))
    }
    .await;

    let body = match result {
        Ok(message) => format!("<h1>Transfer started</h1><p>{}</p>", escape(&message)),
        Err(error) => format!("<h1>Transfer refused</h1><p>{}</p>", escape(&error.to_string())),
    };
    Ok(page(&format!("{body}<p><a href=\"/\">Back</a></p>")))
}

// Listeners

async fn log(event: &str, summary: String) -> laravel::Result<()> {
    create!(WebhookLog { event, summary }).await?;
    Ok(())
}

/// Every webhook with the right hash. Only ids and statuses are logged, not customer details.
async fn log_webhook(event: Event<WebhookReceived>) -> laravel::Result<()> {
    let name = event.event.clone().unwrap_or_else(|| "(no event name)".into());
    let id = event.data.get("id").map(ToString::to_string).unwrap_or_default();
    let status = event
        .data
        .get("status")
        .and_then(|status| status.as_str())
        .unwrap_or_default()
        .to_owned();
    // Field names only, never values: shows which webhook format the dashboard sends.
    let fields = event
        .data
        .as_object()
        .map(|object| object.keys().cloned().collect::<Vec<_>>().join(","))
        .unwrap_or_default();
    log(&name, format!("unconfirmed: id {id}, status {status}; fields {fields}")).await
}

/// A payment confirmed with Flutterwave's API: mark the order paid, if the amount matches.
async fn fulfil_order(event: Event<ChargeSucceeded>) -> laravel::Result<()> {
    let transaction = &event.transaction;
    let Some(mut order) = Order::first_where(Order::reference.eq(&transaction.reference)).await? else {
        return log(
            "ChargeSucceeded",
            format!("{} for an order this demo doesn't know", transaction.amount),
        )
        .await;
    };

    match transaction.ensure_paid(order.price()?) {
        Ok(()) => {
            let id = i64::try_from(transaction.id).map_err(|_| laravel::abort(500))?;
            update!(order {
                status: "paid",
                transaction_id: Some(id),
            })
            .await?;
            log(
                "ChargeSucceeded",
                format!(
                    "{} paid {} (confirmed with the API)",
                    order.reference, transaction.amount
                ),
            )
            .await
        }
        Err(error) => log("ChargeSucceeded", format!("refused: {error}")).await,
    }
}

async fn log_failed_charge(event: Event<ChargeFailed>) -> laravel::Result<()> {
    log(
        "ChargeFailed",
        format!("{} failed (confirmed with the API)", event.transaction.reference),
    )
    .await
}

async fn log_transfer(event: Event<TransferSettled>) -> laravel::Result<()> {
    log(
        "TransferSettled",
        format!(
            "{} {}: {}",
            event.transfer.reference, event.transfer.amount, event.transfer.status
        ),
    )
    .await
}

async fn log_subscription(event: Event<SubscriptionChanged>) -> laravel::Result<()> {
    log(
        "SubscriptionChanged",
        format!(
            "subscription {} is {} ({})",
            event.subscription.id,
            event.subscription.status.as_str(),
            event.event
        ),
    )
    .await
}

// Helpers

fn env(key: &str) -> String {
    std::env::var(key).unwrap_or_default().trim_end_matches('/').to_owned()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn page(body: &str) -> Html {
    Html::raw(format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>laravel-flutterwave demo</title>
<style>
  body {{ font-family: system-ui, sans-serif; max-width: 52rem; margin: 2rem auto; padding: 0 1rem; color: #1b1b1b; line-height: 1.5; }}
  section {{ border: 1px solid #e3e3e3; border-radius: 10px; padding: 1rem 1.25rem; margin: 1rem 0; }}
  form {{ display: flex; flex-wrap: wrap; gap: .75rem; align-items: end; }}
  label {{ display: flex; flex-direction: column; font-size: .85rem; flex: 1 1 12rem; }}
  input {{ padding: .5rem; border: 1px solid #ccc; border-radius: 6px; font-size: 1rem; }}
  button {{ padding: .6rem 1rem; border: 0; border-radius: 6px; background: #f5a623; color: #1b1b1b; font-size: 1rem; cursor: pointer; }}
  table {{ width: 100%; border-collapse: collapse; font-size: .9rem; display: block; overflow-x: auto; }}
  th, td {{ text-align: left; padding: .4rem; border-bottom: 1px solid #eee; white-space: nowrap; }}
  .note {{ color: #555; font-size: .9rem; }}
  code {{ background: #f4f4f4; padding: 0 .25rem; border-radius: 4px; }}
</style>
</head>
<body>
{body}
</body>
</html>"#
    ))
}
