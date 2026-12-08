# laravel-flutterwave

Flutterwave payments, subscriptions, transfers and webhooks for [Laravel Rust](https://github.com/laravel/rust-framework), on Flutterwave's v3 API.

- **Payments:** hosted or inline checkout, verified on your server.
- **Subscriptions:** payment plans and subscriptions, plus optional Cashier-style billing that stores subscriptions in your database.
- **Saved cards:** charge a returning customer's card again without checkout.
- **Transfers:** send money to bank accounts. Off by default, and capped per currency.
- **Split payments:** share payments with subaccounts, such as marketplace vendors.
- **Refunds:** in full or in part, checked against the verified payment first.
- **Webhooks:** a ready-made route that checks the `verif-hash` header, ignores replays, and confirms every payment, transfer and subscription change with Flutterwave's API before telling your app.
- **Money:** a typed `Money` amount, so kobo and naira can't be mixed up and no floating point touches a price.
- **Secrets:** keys and card tokens never appear in logs, errors or debug output.

> Built on Flutterwave's v3 API. v4 support will follow once Flutterwave documents its checkout and refund endpoints.

## Installation

```shell
cargo add laravel-flutterwave
```

Register the provider in `src/app.rs`:

```rust
use laravel::Application;

Application::configure()
    .with_providers(|providers| {
        providers.add(laravel_flutterwave::FlutterwaveServiceProvider);
    })
```

Add your keys to `.env`, from **Settings > API Keys** in the Flutterwave dashboard:

```dotenv
FLUTTERWAVE_SECRET_KEY=FLWSECK_TEST-...
FLUTTERWAVE_WEBHOOK_HASH=a-long-random-string
```

For webhooks, set the same secret hash and the URL `https://your-app.com/api/flutterwave/webhook` under **Settings > Webhooks**, and turn on webhook retries.

## Taking a payment

Start a payment with your own unique reference, and redirect the customer to Flutterwave's checkout:

```rust
use laravel::prelude::*;
use laravel_flutterwave::{Currency, Flutterwave, InitializePayment, Money};

pub async fn checkout(flutterwave: Inject<Flutterwave>, order: Order) -> laravel::Result<Redirect> {
    let started = flutterwave
        .initialize(
            InitializePayment::new(
                &order.reference,
                &order.email,
                Money::major(order.naira, Currency::Ngn)?,
                route!(payment_callback)?,
            )
            .title("My Shop"),
        )
        .await?;

    Ok(redirect(started.link))
}
```

When the customer comes back, verify the payment with **your** reference and **your** price. The redirect's `status` and `transaction_id` come from the browser and can be forged:

```rust
pub async fn payment_callback(flutterwave: Inject<Flutterwave>, Query(query): Query<Callback>) -> laravel::Result<Html> {
    let order = Order::find_by_reference(&query.tx_ref).await?;
    let paid = flutterwave.verify_payment(&order.reference, order.price()?).await?;
    order.mark_paid(paid.id).await?;
    // ...
}
```

`verify_payment` fails unless Flutterwave reports the payment as `successful`, for exactly the expected amount and currency. An unknown reference is `FlutterwaveError::TransactionNotFound`. Keep the transaction's `id`: refunds and saved cards use it.

### Inline checkout

To pay without leaving your page, set `FLUTTERWAVE_PUBLIC_KEY` and render the settings for Flutterwave's `FlutterwaveCheckout` script:

```rust
let settings = flutterwave.inline_checkout(&payment)?; // JSON with your public key, never the secret one
```

Verify the payment on your server afterwards, exactly as with hosted checkout.

## Subscriptions

### Plans and the API

```rust
use laravel_flutterwave::{CreatePlan, Interval};

let plan = flutterwave
    .create_plan(CreatePlan::new("Pro", Money::major(5_000, Currency::Ngn)?, Interval::Monthly))
    .await?;

// The first payment subscribes the customer; Flutterwave then charges the same card each month.
let started = flutterwave
    .initialize(InitializePayment::new(&reference, &email, plan.amount, &callback_url).payment_plan(plan.id))
    .await?;

let subscriptions = flutterwave.subscriptions(&email, Some(plan.id)).await?;
flutterwave.cancel_subscription(subscriptions[0].id).await?;
```

### Cashier-style billing

Turn on the `billable` feature to store subscriptions in your database:

```toml
laravel-flutterwave = { version = "0.1", features = ["billable"] }
```

`billable` uses your application's database, so your own `laravel-rust` dependency needs a driver feature such as `database-postgres`, `database-mysql` or `database-sqlite`. The provider registers one migration (`flutterwave_subscriptions`), so run `migrate`. Then implement `Billable` for your user model:

```rust
use laravel_flutterwave::Billable;

impl Billable for User {
    const BILLABLE_TYPE: &'static str = "users";

    fn billable_id(&self) -> i64 {
        self.id
    }

    fn billing_email(&self) -> String {
        self.email.clone()
    }
}
```

Send the user to checkout for a plan, and check their subscription anywhere:

```rust
let link = user.billing().subscribe("default", pro_plan_id).checkout(&flutterwave, &callback_url).await?;

if user.billing().subscribed("default").await? {
    // ...
}

let mut subscription = user.billing().subscription("default").await?.unwrap();
subscription.cancel(&flutterwave).await?;
```

The checkout stores an `incomplete` subscription. The webhook route activates it once Flutterwave's API confirms that the checkout's payment paid the plan's price, records each renewal for the plan's price from the same customer, and updates its status when a subscription webhook is confirmed. Flutterwave has no customer objects, so a subscription belongs to the email address that paid.

## Saved cards

A card payment gives Flutterwave a reusable token for the card. Fetch it after a verified payment, store it encrypted, and charge the card again later:

```rust
use laravel_flutterwave::ChargeSavedCard;

let saved = flutterwave.saved_card(paid.id).await?; // saved.token is a Secret
// ... store saved.token encrypted, with saved.email and saved.card for display ...

let charged = flutterwave
    .charge_saved_card(ChargeSavedCard::new(token, email, amount, &reference, &callback_url))
    .await?;
if let Some(url) = charged.authorization_url {
    // The bank wants the customer to authenticate (3-D Secure): send them here.
}
```

The token is never on `Transaction` or any event, since events may be queued and logged. A token only works with the email address it was saved with. A charge may come back pending: fulfil the order once `verify_payment` passes or `ChargeSucceeded` arrives for its reference.

## Transfers

Transfers send money out of your Flutterwave balance, so they're off until you turn them on and cap them:

```dotenv
FLUTTERWAVE_TRANSFERS_ENABLED=true
FLUTTERWAVE_TRANSFER_LIMITS="NGN 500000.00,KES 20000.00"
```

Flutterwave also only accepts transfers from IP addresses whitelisted in the dashboard (**Settings > Whitelisted IP addresses**).

```rust
use laravel_flutterwave::InitiateTransfer;

flutterwave.check_transfer(amount)?; // refused here if transfers are off or over the limit
let account = flutterwave.resolve_account("044", "0690000040").await?; // show account.account_name
let sent = flutterwave
    .transfer(InitiateTransfer::new("044", "0690000040", amount, "payout-1042").narration("Vendor payout"))
    .await?;
```

Use a unique reference per payout: Flutterwave refuses a second transfer with the same reference, so a retry can't pay twice. The outcome arrives as a `TransferSettled` event, or check it with `verify_transfer(sent.id)`. `banks("NG")` lists the bank codes.

## Split payments

Create a subaccount for each partner, then share payments with it:

```rust
use laravel_flutterwave::{Commission, CreateSubaccount, PaymentSplit, Percentage};

let vendor = flutterwave
    .create_subaccount(CreateSubaccount::new(
        "Vendor Ltd", "vendor@example.com", "044", "0690000037", "08000000000", "NG",
        Commission::Percentage(Percentage::whole(10)?), // your platform keeps 10%
    ))
    .await?;

flutterwave
    .initialize(InitializePayment::new(&reference, &email, amount, &callback_url).split(PaymentSplit::new(&vendor.code)))
    .await?;
```

Flutterwave allows one subaccount per bank account. A `PaymentSplit` can override the subaccount's commission for one payment (`commission`, `flat_commission` or `subaccount_gets`), and `ratio` shares a payment between several subaccounts.

## Refunds

```rust
use laravel_flutterwave::CreateRefund;

flutterwave.refund(CreateRefund::full(order.transaction_id)).await?;
flutterwave
    .refund(CreateRefund::partial(order.transaction_id, Money::major(500, Currency::Ngn)?).comments("One item out of stock"))
    .await?;
```

The transaction is verified first. Refunds of unpaid payments, of more than was paid, in another currency, or below Flutterwave's minimum (₦100, KES 10) are refused before they reach Flutterwave. After a partial refund, refund the rest with `partial`: Flutterwave refuses a full refund then.

## Currencies

NGN, GHS, KES, ZAR, USD, EUR, GBP, TZS, EGP, ZMW and MWK, with two decimal places, and UGX, RWF, XAF and XOF, which have no subunit, so their amounts are always whole.

## Money

Flutterwave's v3 API works in the main unit: `1000` is ₦1,000, and decimals such as `1250.50` are allowed. `Money` stores the amount in the subunit with its currency, and converts at the API through exact decimal text, so a float never decides a price:

```rust
let price = Money::major(1_000, Currency::Ngn)?;          // ₦1,000.00
let price = Money::parse_major("1250.50", Currency::Ngn)?; // ₦1,250.50
let price: Money = "NGN 1250.50".parse()?;
```

## Webhooks

Flutterwave's v3 webhooks aren't signed: they carry your dashboard's secret hash, as is, in the `verif-hash` header. So the route treats a webhook as a hint, and confirms it with Flutterwave's API before your app hears about it.

The route is registered at `/api/flutterwave/webhook` when `FLUTTERWAVE_WEBHOOK_HASH` is set. It dispatches:

| Event | When |
| --- | --- |
| `WebhookReceived` | Every webhook with the right hash, once per event. Its data is unconfirmed. |
| `ChargeSucceeded` | A charge the verify endpoint reports as `successful`, with the same reference, amount and currency |
| `ChargeFailed` | A charge the verify endpoint reports as `failed` |
| `TransferSettled` | A transfer whose final status Flutterwave's API confirms |
| `SubscriptionChanged` | A subscription change that the customer's subscriptions at Flutterwave confirm |

Both of Flutterwave's webhook formats are understood: v3 (`event` and `data`) and the legacy one many accounts still get (`event.type`, such as `CARD_TRANSACTION`, with the fields at the top level). A webhook the API doesn't confirm isn't remembered, so a forged one can't stop the genuine webhook from being processed.

A listener must still check the amount against the order's own price:

```rust
use laravel_flutterwave::ChargeSucceeded;

#[listener(queued)]
pub async fn fulfil_order(event: Event<ChargeSucceeded>) -> laravel::Result<()> {
    let order = Order::find_by_reference(&event.transaction.reference).await?;
    event.transaction.ensure_paid(order.price()?)?;
    order.mark_paid(event.transaction.id).await
}
```

Replays are remembered in your default cache store, so use a shared store such as Redis or the database when you run more than one server.

## Configuration

| Variable | Default | Meaning |
| --- | --- | --- |
| `FLUTTERWAVE_SECRET_KEY` | required | Your `FLWSECK-…` or `FLWSECK_TEST-…` key |
| `FLUTTERWAVE_PUBLIC_KEY` | none | Your `FLWPUBK-…` key, in the same mode, for inline checkout |
| `FLUTTERWAVE_WEBHOOK_HASH` | none | The secret hash from your dashboard, at least 16 characters. The webhook route is only registered when it's set |
| `FLUTTERWAVE_WEBHOOK_PATH` | `/flutterwave/webhook` | The webhook route, inside the `api` group |
| `FLUTTERWAVE_WEBHOOK_MAX_BYTES` | 262144 | The largest webhook body accepted |
| `FLUTTERWAVE_WEBHOOK_REPLAY_TTL` | 1440 minutes | How long processed events are remembered (at least 120) |
| `FLUTTERWAVE_WEBHOOK_ALLOWED_IPS` | none | Comma-separated source IPs to accept, if set |
| `FLUTTERWAVE_TIMEOUT` | 15 seconds | How long to wait for Flutterwave's API |
| `FLUTTERWAVE_TRANSFERS_ENABLED` | `false` | Whether this application may send transfers |
| `FLUTTERWAVE_TRANSFER_LIMITS` | none | The largest transfer per currency, such as `NGN 500000.00`. When set, unlisted currencies are refused |

The application refuses to start, naming the variable but never its value, when the secret key isn't a Flutterwave secret key, the public key is in the other mode, the webhook hash is too short, or a setting is malformed.

## Testing

[TESTING.md](TESTING.md) walks through testing against Flutterwave's test mode: test keys and cards, the runnable programs in `examples/` (`charge`, `refund`, `split`, `subscription`, `saved_card`, `transfer` and `send_webhook`), and the demo app in `demo/`, which receives real webhooks once it has a public address.

## Security

See [SECURITY.md](SECURITY.md) for what this crate defends against and what it leaves to your app.

## License

MIT
