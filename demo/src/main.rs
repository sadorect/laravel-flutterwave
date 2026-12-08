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
    ChargeSucceeded, CreateRefund, Currency, Flutterwave, FlutterwaveServiceProvider, InitializePayment, Money,
    WebhookReceived,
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
            });
        })
        .with_events(|events, _| {
            events.listen(log_webhook);
            events.listen(fulfil_order);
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
    <button>Pay with Flutterwave</button>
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
  <h2>Orders</h2>
  <table><tr><th>Reference</th><th>Email</th><th>Amount</th><th>Status</th><th>Transaction id</th></tr>{order_rows}</table>
</section>

<section>
  <h2>Webhooks received</h2>
  <p class="note">Refresh after paying. Webhook URL: <code>{webhook}</code></p>
  <table><tr><th>When</th><th>Event</th><th>Summary</th></tr>{log_rows}</table>
</section>"#,
        webhook = escape(&format!("{}/api/flutterwave/webhook", env("APP_URL"))),
    )))
}

#[laravel::input]
pub struct PayForm {
    email: String,
    amount: String,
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

    let started = flutterwave
        .initialize(
            InitializePayment::new(
                &reference,
                &form.email,
                price,
                format!("{}/flutterwave/callback", env("APP_URL")),
            )
            .title("laravel-flutterwave demo"),
        )
        .await?;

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
        return Ok(page("<h1>Unknown order</h1><p><a href=\"/\">Back</a></p>"));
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

    let expected = env("DEMO_ADMIN_TOKEN");
    if expected.len() < 24 || !bool::from(expected.as_bytes().ct_eq(form.token.as_bytes())) {
        tracing::warn!(ip = %request.ip(), "Rejected a demo refund with a wrong admin token");
        return Err(laravel::abort(403));
    }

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
