# laravel-flutterwave

Flutterwave payments, refunds and webhooks for [Laravel Rust](https://github.com/laravel/rust-framework), on Flutterwave's v3 API.

- **Payments:** start a payment on Flutterwave's hosted checkout, send the customer there, and verify it on your server.
- **Refunds:** in full or in part, checked against the verified payment first.
- **Webhooks:** a ready-made route that checks the `verif-hash` header, ignores replays, and confirms every payment with Flutterwave's API before telling your app.
- **Money:** a typed `Money` amount, so kobo and naira can't be mixed up and no floating point touches a price.
- **Secrets:** keys never appear in logs, errors or debug output.

> Status: 0.1, in development and not yet on crates.io. Built against Flutterwave's v3 API; v4 support will follow once Flutterwave documents its checkout and refund endpoints.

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

`verify_payment` fails unless Flutterwave reports the payment as `successful`, for exactly the expected amount and currency. Keep the transaction's `id`: refunds use it.

## Amounts

Flutterwave's v3 API works in the main unit: `1000` is ₦1,000, and decimals such as `1250.50` are allowed. `Money` stores the amount in the subunit with its currency, and converts at the API through exact decimal text, so a float never decides a price:

```rust
let price = Money::major(1_000, Currency::Ngn)?;          // ₦1,000.00
let price = Money::parse_major("1250.50", Currency::Ngn)?; // ₦1,250.50
let price: Money = "NGN 1250.50".parse()?;
```

Supported currencies: NGN, GHS, KES, ZAR, USD, EUR and GBP.

## Refunds

```rust
use laravel_flutterwave::CreateRefund;

flutterwave.refund(CreateRefund::full(order.transaction_id)).await?;
flutterwave
    .refund(CreateRefund::partial(order.transaction_id, Money::major(500, Currency::Ngn)?).comments("One item out of stock"))
    .await?;
```

After a partial refund, refund the rest with `partial`: Flutterwave refuses a full refund then. The transaction is verified first. Refunds of unpaid payments, of more than was paid, in another currency, or below Flutterwave's minimum (₦100, KES 10) are refused before they reach Flutterwave.

## Webhooks

Flutterwave's v3 webhooks aren't signed: they carry your dashboard's secret hash, as is, in the `verif-hash` header. So the route treats a webhook as a hint, and confirms every payment with Flutterwave's API before your app hears about it.

The route is registered at `/api/flutterwave/webhook` when `FLUTTERWAVE_WEBHOOK_HASH` is set. It dispatches:

- `WebhookReceived` for every webhook with the right hash, once per event. Its data is unconfirmed.
- `ChargeSucceeded` for a `charge.completed` webhook (or a `…_TRANSACTION` one, in Flutterwave's legacy format), only after Flutterwave's verify endpoint reports the payment as `successful` with the same reference, amount and currency.

Both of Flutterwave's webhook formats are understood: v3 (`event` and `data`) and the legacy one many accounts still get (`event.type`, such as `CARD_TRANSACTION`, with the fields at the top level). A forged charge that Flutterwave's API doesn't confirm isn't remembered, so it can't stop the genuine webhook from being processed.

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
| `FLUTTERWAVE_PUBLIC_KEY` | none | Your `FLWPUBK-…` key, for inline checkout |
| `FLUTTERWAVE_WEBHOOK_HASH` | none | The secret hash from your dashboard, at least 16 characters. The webhook route is only registered when it's set |
| `FLUTTERWAVE_WEBHOOK_PATH` | `/flutterwave/webhook` | The webhook route, inside the `api` group |
| `FLUTTERWAVE_WEBHOOK_MAX_BYTES` | 262144 | The largest webhook body accepted |
| `FLUTTERWAVE_WEBHOOK_REPLAY_TTL` | 1440 minutes | How long processed events are remembered (at least 120) |
| `FLUTTERWAVE_WEBHOOK_ALLOWED_IPS` | none | Comma-separated source IPs to accept, if set |
| `FLUTTERWAVE_TIMEOUT` | 15 seconds | How long to wait for Flutterwave's API |

The application refuses to start, naming the variable but never its value, when the secret key isn't a Flutterwave secret key, the webhook hash is too short, or a setting is malformed.

## Testing

[TESTING.md](TESTING.md) walks through testing against Flutterwave's test mode: test keys and cards, the runnable programs in `examples/` (`charge`, `refund`, `send_webhook`), and the demo app in `demo/`, which receives real webhooks once it has a public address.

## Security

See [SECURITY.md](SECURITY.md) for what this crate defends against and what it leaves to your app.

## License

MIT
